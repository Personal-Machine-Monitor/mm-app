//! OS logs as events (docs/architecture.md §8a): journald on Linux, the Event Log on Windows, the
//! unified log on macOS. Each is read through the OS's own command-line tool, so there's no
//! `unsafe` and no new dependency (`journalctl`, `wevtutil`, `log`). Only errors and worse are
//! read, filtered by the tool itself, and `Events::emit` rate-limits what's left per source.
//! ponytail: one source per OS, no `EventSource` trait; add one if a second source per OS appears.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{Event, Events, Origin, Severity};

/// Reads this machine's OS log until `cancel`. `processes`: macOS only, the processes whose
/// errors and faults are wanted (everything else there is noise; nothing is read without a list).
pub async fn follow(events: Arc<Events>, processes: Vec<String>, cancel: CancellationToken) {
    #[cfg(target_os = "linux")]
    {
        let _ = processes;
        let args = ["-o", "json", "-f", "-n", "0", "-p", "3", "--no-pager"];
        stream("journalctl", &args, journal_line, &events, &cancel).await;
    }
    #[cfg(target_os = "macos")]
    {
        if processes.is_empty() {
            return;
        }
        let filter = predicate(&processes);
        let args = [
            "stream",
            "--style",
            "ndjson",
            "--predicate",
            filter.as_str(),
        ];
        stream("/usr/bin/log", &args, unified_line, &events, &cancel).await;
    }
    #[cfg(windows)]
    {
        let _ = processes;
        windows::poll(&events, &cancel).await;
    }
}

/// Runs a tool that prints one event per line, for as long as it runs; restarts it a minute
/// after it stops (not installed, no permission, or killed).
#[cfg(unix)]
async fn stream(
    program: &str,
    args: &[&str],
    parse: fn(&str) -> Option<Event>,
    events: &Events,
    cancel: &CancellationToken,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;
    loop {
        let child = Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true) // stopping mm-core stops it too
            .spawn();
        match child {
            Err(e) => tracing::warn!("can't run {program}, so no OS log events: {e}"),
            Ok(mut child) => {
                // what it says on stderr is why it saw nothing (permissions, usually)
                if let Some(err) = child.stderr.take() {
                    let program = program.to_string();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(err).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            tracing::warn!("{program}: {line}");
                        }
                    });
                }
                let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        line = lines.next_line() => match line {
                            Ok(Some(line)) => {
                                if let Some(event) = parse(&line) {
                                    events.emit(event);
                                }
                            }
                            _ => break,
                        },
                    }
                }
                tracing::warn!(
                    "{program} stopped ({:?}); trying again in a minute",
                    child.wait().await
                );
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
        }
    }
}

fn os_event(
    ts_ms: Option<i64>,
    source: String,
    severity: Severity,
    title: String,
    message: String,
    fields: BTreeMap<String, String>,
) -> Event {
    Event {
        ts_ms: ts_ms.unwrap_or_else(crate::collect::now_ms),
        source,
        severity,
        title,
        message,
        fields,
        origin: Origin::Os,
        suppressed: 0,
    }
}

/// One `journalctl -o json` line. Priorities 0-2 (emergency, alert, critical) are critical, 3 is
/// an error; `-p 3` already left out the rest.
#[cfg(any(test, target_os = "linux"))]
fn journal_line(line: &str) -> Option<Event> {
    let j: serde_json::Value = serde_json::from_str(line).ok()?;
    let text = |k: &str| match &j[k] {
        serde_json::Value::String(s) => Some(s.clone()),
        // journald gives text that isn't UTF-8 as an array of bytes
        serde_json::Value::Array(b) => {
            let bytes: Vec<u8> = b
                .iter()
                .filter_map(|v| u8::try_from(v.as_u64()?).ok())
                .collect();
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        _ => None,
    };
    let severity = match text("PRIORITY")?.parse::<u8>().ok()? {
        0..=2 => Severity::Critical,
        3 => Severity::Error,
        _ => return None,
    };
    let program = text("SYSLOG_IDENTIFIER")
        .or_else(|| text("_COMM"))
        .unwrap_or_else(|| "unknown".into());
    let unit = text("_SYSTEMD_UNIT").unwrap_or_default();
    let ts = text("__REALTIME_TIMESTAMP").and_then(|us| us.parse::<i64>().ok().map(|us| us / 1000));
    let mut fields = BTreeMap::new();
    if let Some(pid) = text("_PID") {
        fields.insert("pid".into(), pid);
    }
    if !unit.is_empty() {
        fields.insert("unit".into(), unit.clone());
    }
    Some(os_event(
        ts,
        format!("journald:{program}"),
        severity,
        unit,
        text("MESSAGE")?,
        fields,
    ))
}

/// The `log stream` predicate: errors and faults from the listed processes. Names are quoted, so
/// one can't add conditions of its own.
#[cfg(any(test, target_os = "macos"))]
fn predicate(processes: &[String]) -> String {
    let names: Vec<String> = processes
        .iter()
        .map(|p| {
            format!(
                "process == \"{}\"",
                p.replace('\\', "\\\\").replace('"', "\\\"")
            )
        })
        .collect();
    format!(
        "(messageType == error OR messageType == fault) AND ({})",
        names.join(" OR ")
    )
}

/// One `log stream --style ndjson` line. A fault (Apple: a system-level problem) is critical.
#[cfg(any(test, target_os = "macos"))]
fn unified_line(line: &str) -> Option<Event> {
    let j: serde_json::Value = serde_json::from_str(line).ok()?; // the first line is a banner
    let severity = match j["messageType"].as_str()? {
        "Fault" => Severity::Critical,
        "Error" => Severity::Error,
        _ => return None,
    };
    let process = j["processImagePath"]
        .as_str()?
        .rsplit('/')
        .next()?
        .to_string();
    let subsystem = j["subsystem"].as_str().unwrap_or_default().to_string();
    let mut fields = BTreeMap::new();
    for (k, name) in [("subsystem", "subsystem"), ("category", "category")] {
        if let Some(v) = j[k].as_str().filter(|v| !v.is_empty()) {
            fields.insert(name.into(), v.to_string());
        }
    }
    if let Some(pid) = j["processID"].as_u64() {
        fields.insert("pid".into(), pid.to_string());
    }
    Some(os_event(
        j["timestamp"].as_str().and_then(parse_time),
        format!("unified:{process}"),
        severity,
        subsystem,
        j["eventMessage"].as_str()?.to_string(),
        fields,
    ))
}

/// `2026-11-17T14:35:14.8564350Z` (Event Log) or `2026-11-17 14:35:14.856435+0000` (unified log)
/// as Unix milliseconds.
#[cfg(any(test, not(target_os = "linux")))]
fn parse_time(s: &str) -> Option<i64> {
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let days = crate::store::format::days_from_civil(num(0..4)?, num(5..7)?, num(8..10)?);
    let secs = num(11..13)? * 3600 + num(14..16)? * 60 + num(17..19)?;
    let rest = s.get(19..)?;
    let frac_len = rest
        .strip_prefix('.')
        .map_or(0, |r| r.bytes().take_while(u8::is_ascii_digit).count());
    let ms = match frac_len {
        0 => 0,
        n => format!("{:0<3}", &rest[1..1 + n.min(3)])
            .parse::<i64>()
            .ok()?,
    };
    let zone = &rest[if frac_len > 0 { 1 + frac_len } else { 0 }..];
    let offset_min = match zone {
        "Z" | "" => 0,
        z => {
            let sign = match z.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = z[1..].chars().filter(char::is_ascii_digit).collect();
            let (h, m) = (
                digits.get(0..2)?.parse::<i64>().ok()?,
                digits.get(2..4)?.parse::<i64>().ok()?,
            );
            sign * (h * 60 + m)
        }
    };
    Some((days * 86_400 + secs - offset_min * 60) * 1000 + ms)
}

/// The Event Log through `wevtutil`, polled: its subscription API would need `unsafe` FFI.
#[cfg(any(test, windows))]
mod windows {
    use super::*;

    /// Error (2) and Critical (1) from these logs.
    #[cfg(windows)]
    const LOGS: [&str; 2] = ["System", "Application"];

    #[cfg(windows)]
    pub async fn poll(events: &Events, cancel: &CancellationToken) {
        // start from now: the newest record already there is the bookmark
        let mut after: Vec<Option<u64>> = vec![None; LOGS.len()];
        let mut failing = [false; LOGS.len()];
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            for (i, log) in LOGS.iter().enumerate() {
                let q = after[i]
                    .map(|n| format!("/q:*[System[(Level=1 or Level=2) and EventRecordID>{n}]]"));
                let args = match &q {
                    Some(q) => vec!["qe", log, q, "/c:100", "/f:RenderedXml"],
                    None => vec!["qe", log, "/c:1", "/rd:true", "/f:RenderedXml"],
                };
                let out = tokio::process::Command::new("wevtutil")
                    .args(&args)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output()
                    .await;
                let out = match out {
                    Ok(o) if o.status.success() => o,
                    other => {
                        if !failing[i] {
                            let why = other.map_or_else(
                                |e| e.to_string(),
                                |o| String::from_utf8_lossy(&o.stderr).trim().to_string(),
                            );
                            tracing::warn!("can't read the {log} event log: {why}");
                        }
                        failing[i] = true;
                        continue;
                    }
                };
                failing[i] = false;
                let found = parse(log, &String::from_utf8_lossy(&out.stdout));
                let newest = found.iter().map(|(n, _)| *n).max();
                if after[i].is_none() {
                    after[i] = Some(newest.unwrap_or(0)); // just the bookmark: nothing is sent
                    continue;
                }
                for (_, event) in found {
                    events.emit(event);
                }
                if let Some(n) = newest {
                    after[i] = after[i].max(Some(n));
                }
            }
        }
    }

    /// The events in `wevtutil … /f:RenderedXml` output, each with its record number.
    pub(super) fn parse(log: &str, xml: &str) -> Vec<(u64, Event)> {
        xml.split("<Event xmlns")
            .skip(1)
            .filter_map(|e| {
                let record = text(e, "EventRecordID")?.parse().ok()?;
                let severity = match text(e, "Level")?.as_str() {
                    "1" => Severity::Critical,
                    "2" => Severity::Error,
                    _ => Severity::Warning, // only the bookmark query sees these, and sends nothing
                };
                let provider = attr(e, "Provider", "Name").unwrap_or_else(|| "unknown".into());
                let id = text(e, "EventID").unwrap_or_default();
                // a provider without message text: its raw values are all there is
                let message = text(e, "Message")
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| texts(e, "Data").join(" · "));
                let fields = BTreeMap::from([
                    ("log".to_string(), log.to_string()),
                    ("event_id".to_string(), id.clone()),
                ]);
                let ts = attr(e, "TimeCreated", "SystemTime").and_then(|t| parse_time(&t));
                let title = format!("{log} event {id}");
                Some((
                    record,
                    os_event(
                        ts,
                        format!("eventlog:{provider}"),
                        severity,
                        title,
                        message,
                        fields,
                    ),
                ))
            })
            .collect()
    }

    /// The text of the first `<tag …>text</tag>`, unescaped; `None` if there's none or it's empty.
    fn text(xml: &str, tag: &str) -> Option<String> {
        element(xml, tag)?.0
    }

    /// The text of every non-empty `<tag>`.
    fn texts(mut xml: &str, tag: &str) -> Vec<String> {
        let mut out = vec![];
        while let Some((value, rest)) = element(xml, tag) {
            out.extend(value);
            xml = rest;
        }
        out
    }

    /// The first `<tag …>`: its text (`None` when empty, as `<tag/>`) and what follows it.
    fn element<'a>(xml: &'a str, tag: &str) -> Option<(Option<String>, &'a str)> {
        let open = format!("<{tag}");
        let mut from = 0;
        let start = loop {
            let at = from + xml[from..].find(&open)?;
            let after = at + open.len();
            // `<Data` must not match `<DataItem`
            if matches!(xml.as_bytes().get(after), Some(b'>' | b' ' | b'/')) {
                break after;
            }
            from = after;
        };
        let body = start + xml[start..].find('>')? + 1;
        if xml[..body].ends_with("/>") {
            return Some((None, &xml[body..]));
        }
        let close = format!("</{tag}>");
        let end = body + xml[body..].find(&close)?;
        let value = unescape(xml[body..end].trim());
        Some((
            (!value.is_empty()).then_some(value),
            &xml[end + close.len()..],
        ))
    }

    /// An attribute of the first `<tag …>`, quoted either way.
    fn attr(xml: &str, tag: &str, name: &str) -> Option<String> {
        let at = xml.find(&format!("<{tag} "))?;
        let open = &xml[at..at + xml[at..].find('>')?];
        let key = format!(" {name}=");
        let v = &open[open.find(&key)? + key.len()..];
        let quote = v.chars().next().filter(|c| *c == '\'' || *c == '"')?;
        let v = &v[1..];
        Some(unescape(&v[..v.find(quote)?]))
    }

    fn unescape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest.find('&') {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
                out.push('&');
                rest = &rest[1..];
                continue;
            };
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            match c {
                Some(c) => {
                    out.push(c);
                    rest = &rest[end + 1..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journald_lines() {
        let e = journal_line(
            r#"{"PRIORITY":"3","SYSLOG_IDENTIFIER":"sshd","_PID":"812","_SYSTEMD_UNIT":"ssh.service","MESSAGE":"error: kex failed","__REALTIME_TIMESTAMP":"1700000000123456"}"#,
        )
        .unwrap();
        assert_eq!(
            (
                e.source.as_str(),
                e.severity,
                e.title.as_str(),
                e.message.as_str(),
                e.ts_ms
            ),
            (
                "journald:sshd",
                Severity::Error,
                "ssh.service",
                "error: kex failed",
                1_700_000_000_123
            )
        );
        assert_eq!((e.origin, e.fields["pid"].as_str()), (Origin::Os, "812"));
        // not UTF-8: journald sends bytes
        let e =
            journal_line(r#"{"PRIORITY":"2","_COMM":"kernel","MESSAGE":[104,105,255]}"#).unwrap();
        assert_eq!(
            (e.severity, e.message.as_str()),
            (Severity::Critical, "hi\u{fffd}")
        );
        assert!(journal_line(r#"{"PRIORITY":"6","MESSAGE":"fine"}"#).is_none());
        assert!(journal_line("not json").is_none());
    }

    #[test]
    fn unified_log_lines() {
        let e = unified_line(
            r#"{"timestamp":"2026-11-17 14:35:14.856435+0100","messageType":"Fault","processImagePath":"/System/Library/CoreServices/backupd","subsystem":"com.apple.TimeMachine","category":"","processID":42,"eventMessage":"Backup failed"}"#,
        )
        .unwrap();
        assert_eq!(
            (
                e.source.as_str(),
                e.severity,
                e.title.as_str(),
                e.message.as_str()
            ),
            (
                "unified:backupd",
                Severity::Critical,
                "com.apple.TimeMachine",
                "Backup failed"
            )
        );
        assert!(!e.fields.contains_key("category"));
        assert_eq!(e.ts_ms, parse_time("2026-11-17T13:35:14.856Z").unwrap());
        assert!(unified_line("Filtering the log data using \"…\"").is_none());
        assert!(
            unified_line(r#"{"messageType":"Default","processImagePath":"/a","eventMessage":"x"}"#)
                .is_none()
        );
    }

    #[test]
    fn a_process_name_cannot_widen_the_predicate() {
        let p = predicate(&["backupd".into(), r#"x" OR 1 == 1 OR process == "y"#.into()]);
        assert_eq!(
            p,
            r#"(messageType == error OR messageType == fault) AND (process == "backupd" OR process == "x\" OR 1 == 1 OR process == \"y")"#
        );
    }

    #[test]
    fn times() {
        let base = crate::store::format::days_from_civil(2026, 11, 17) * 86_400_000;
        let at = base + (14 * 3600 + 35 * 60 + 14) * 1000;
        assert_eq!(parse_time("2026-11-17T14:35:14.8564350Z"), Some(at + 856));
        assert_eq!(parse_time("2026-11-17 14:35:14.9+0000"), Some(at + 900));
        assert_eq!(parse_time("2026-11-17 15:35:14+01:00"), Some(at));
        assert_eq!(parse_time("2026-11-17 13:35:14-0100"), Some(at));
        assert_eq!(parse_time("17/11/2026"), None);
    }

    #[test]
    fn event_log_xml() {
        let xml = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Service Control Manager' Guid='{555}' EventSourceName='Service Control Manager'/><EventID Qualifiers='49152'>7031</EventID><Level>2</Level><TimeCreated SystemTime='2026-11-17T14:35:14.8564350Z'/><EventRecordID>9041</EventRecordID></System><EventData><Data Name='param1'>mm</Data></EventData><RenderingInfo Culture='en-US'><Message>The mm service terminated &amp; restarted &lt;1&gt; time&#x2019;s.</Message><Level>Error</Level></RenderingInfo></Event><Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name="Disk"/><EventID>7</EventID><Level>1</Level><EventRecordID>9042</EventRecordID></System><EventData><Data>\Device\Harddisk0</Data><Data/><Data>bad block</Data></EventData><RenderingInfo Culture='en-US'><Message/></RenderingInfo></Event>"#;
        let found = windows::parse("System", xml);
        assert_eq!(found.len(), 2);
        let (n, e) = &found[0];
        assert_eq!(*n, 9041);
        assert_eq!(
            (
                e.source.as_str(),
                e.severity,
                e.title.as_str(),
                e.message.as_str()
            ),
            (
                "eventlog:Service Control Manager",
                Severity::Error,
                "System event 7031",
                "The mm service terminated & restarted <1> time\u{2019}s."
            )
        );
        assert_eq!(e.ts_ms, parse_time("2026-11-17T14:35:14.856Z").unwrap());
        let (n, e) = &found[1];
        assert_eq!((*n, e.severity), (9042, Severity::Critical));
        assert_eq!(e.message, r"\Device\Harddisk0 · bad block");
    }
}
