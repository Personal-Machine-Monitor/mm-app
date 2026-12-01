//! The syslog listener (ADR 0009, docs/architecture.md §8a): RFC 5424 and RFC 3164 messages over
//! UDP and TCP, on 127.0.0.1 only, off by default (config `syslog`, `syslog_port`). Like `mm-core
//! send`, any program on this machine may send, so events are `Origin::Local`, their source the
//! app name the sender claimed, and they pass through the same rate limits.
//!
//! ponytail: the time an event is received is its time; the sender's timestamp is ignored (a local
//! sender's is the same moment, and a parser for both timestamp formats buys nothing).

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::{Event, Events, MESSAGE_MAX, Origin, Severity};

/// 514 needs root; this one doesn't.
pub const PORT: u16 = 5514;
/// TCP senders at once; more are turned away, so one program can't hold them all for long either:
/// a connection that sends nothing whole for `IDLE` is closed.
const CONNECTIONS: usize = 16;
const IDLE: Duration = Duration::from_secs(600);
/// A message plus room for its header; longer is cut (the event's own limits cut it further).
const FRAME_MAX: usize = MESSAGE_MAX + 2048;

/// Listens on 127.0.0.1:`port`, UDP and TCP, until `cancel`. A port that can't be had is logged,
/// and the other protocol still listens.
pub async fn listen(events: Arc<Events>, port: u16, cancel: CancellationToken) {
    let addr = (Ipv4Addr::LOCALHOST, port);
    let udp = async {
        match UdpSocket::bind(addr).await {
            Ok(sock) => udp(sock, &events, &cancel).await,
            Err(e) => tracing::warn!("syslog: can't listen on UDP 127.0.0.1:{port}: {e}"),
        }
    };
    let tcp = async {
        match TcpListener::bind(addr).await {
            Ok(listener) => tcp(listener, &events, &cancel).await,
            Err(e) => tracing::warn!("syslog: can't listen on TCP 127.0.0.1:{port}: {e}"),
        }
    };
    tracing::info!(port, "syslog listener on 127.0.0.1");
    tokio::join!(udp, tcp);
}

/// One datagram, one message (RFC 5426).
async fn udp(sock: UdpSocket, events: &Events, cancel: &CancellationToken) {
    let mut buf = vec![0u8; 65_536];
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            got = sock.recv_from(&mut buf) => if let Ok((n, _)) = got
                && let Some(event) = parse(&buf[..n.min(FRAME_MAX)])
            {
                events.emit(event);
            },
        }
    }
}

async fn tcp(listener: TcpListener, events: &Arc<Events>, cancel: &CancellationToken) {
    let slots = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let stream = tokio::select! {
            _ = cancel.cancelled() => return,
            got = listener.accept() => match got {
                Ok((stream, _)) => stream,
                // out of file handles, say: don't spin
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue; // too many: dropping it closes it
        };
        let (events, cancel) = (events.clone(), cancel.clone());
        tokio::spawn(async move {
            let _slot = slot;
            let mut reader = BufReader::new(stream);
            let mut frame = Vec::new();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    got = tokio::time::timeout(IDLE, next_frame(&mut reader, &mut frame)) => match got {
                        Ok(Ok(true)) => {
                            if let Some(event) = parse(&frame) {
                                events.emit(event);
                            }
                        }
                        _ => return, // closed, idle, or not syslog
                    },
                }
            }
        });
    }
}

/// Reads the next TCP message into `frame` (RFC 6587): "<length> <message>" when it starts with a
/// digit, otherwise up to a newline. False at the end of the stream; an error when the length
/// isn't a number. A message over `FRAME_MAX` keeps its start, and the rest is skipped.
async fn next_frame<R: AsyncBufRead + Unpin>(
    r: &mut R,
    frame: &mut Vec<u8>,
) -> std::io::Result<bool> {
    frame.clear();
    let Some(&first) = r.fill_buf().await?.first() else {
        return Ok(false);
    };
    if first.is_ascii_digit() {
        let mut len = Vec::new();
        (&mut *r).take(8).read_until(b' ', &mut len).await?;
        let n: u64 = std::str::from_utf8(&len)
            .ok()
            .and_then(|s| s.strip_suffix(' ')?.parse().ok())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad length"))?;
        let kept = n.min(FRAME_MAX as u64);
        (&mut *r).take(kept).read_to_end(frame).await?;
        tokio::io::copy(&mut (&mut *r).take(n - kept), &mut tokio::io::sink()).await?;
        return Ok(true);
    }
    (&mut *r)
        .take(FRAME_MAX as u64)
        .read_until(b'\n', frame)
        .await?;
    if frame.len() == FRAME_MAX && frame.last() != Some(&b'\n') {
        // too long: skip to the end of the line
        loop {
            let buf = r.fill_buf().await?;
            if buf.is_empty() {
                break;
            }
            if let Some(i) = buf.iter().position(|&b| b == b'\n') {
                r.consume(i + 1);
                break;
            }
            let n = buf.len();
            r.consume(n);
        }
    }
    Ok(true)
}

const FACILITIES: [&str; 24] = [
    "kern",
    "user",
    "mail",
    "daemon",
    "auth",
    "syslog",
    "lpr",
    "news",
    "uucp",
    "cron",
    "authpriv",
    "ftp",
    "ntp",
    "security",
    "console",
    "solaris-cron",
    "local0",
    "local1",
    "local2",
    "local3",
    "local4",
    "local5",
    "local6",
    "local7",
];

/// One syslog message as an event; None for an empty one. Without a valid `<PRI>` the whole text
/// is the message, at info.
pub fn parse(raw: &[u8]) -> Option<Event> {
    let text = String::from_utf8_lossy(raw);
    let text = text.trim_end_matches(['\r', '\n', '\0']);
    if text.trim().is_empty() {
        return None;
    }
    let mut fields = BTreeMap::from([("via".to_string(), "syslog".to_string())]);
    let (severity, rest) = match pri(text) {
        Some((p, rest)) => {
            fields.insert("facility".into(), FACILITIES[usize::from(p >> 3)].into());
            let severity = match p & 7 {
                0..=2 => Severity::Critical,
                3 => Severity::Error,
                4 => Severity::Warning,
                5 | 6 => Severity::Info, // notice, informational
                _ => Severity::Debug,
            };
            (severity, Some(rest))
        }
        None => (Severity::Info, None),
    };
    let (source, title, message) = match rest {
        Some(r) => match r.strip_prefix("1 ") {
            Some(r) => rfc5424(r, &mut fields),
            None => rfc3164(r, &mut fields),
        },
        None => (String::new(), String::new(), text.to_string()),
    };
    Some(Event {
        ts_ms: crate::collect::now_ms(),
        source: if source.is_empty() {
            "syslog".into()
        } else {
            source
        },
        severity,
        title,
        message,
        fields,
        origin: Origin::Local,
        suppressed: 0,
    })
}

/// `<PRI>` at the start: 0–191 (facility × 8 + severity), at most three digits.
fn pri(s: &str) -> Option<(u8, &str)> {
    let (digits, rest) = s.strip_prefix('<')?.split_once('>')?;
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let p: u8 = digits.parse().ok().filter(|&p| p <= 191)?;
    Some((p, rest))
}

/// After "<PRI>1 ": TIMESTAMP HOSTNAME APP-NAME PROCID MSGID STRUCTURED-DATA [MSG]; "-" is empty.
fn rfc5424(s: &str, fields: &mut BTreeMap<String, String>) -> (String, String, String) {
    let mut parts = s.splitn(6, ' ');
    let mut next = || parts.next().filter(|p| *p != "-").unwrap_or("").to_string();
    let (_time, host, app, pid, msgid) = (next(), next(), next(), next(), next());
    let rest = parts.next().unwrap_or("");
    for (k, v) in [("host", host), ("pid", pid)] {
        if !v.is_empty() {
            fields.insert(k.into(), v);
        }
    }
    let message = if let Some(m) = rest.strip_prefix('-') {
        m
    } else if rest.starts_with('[') {
        let end = structured_end(rest);
        fields.insert("structured_data".into(), rest[..end].into());
        &rest[end..]
    } else {
        rest
    };
    let message = message.strip_prefix(' ').unwrap_or(message);
    let message = message.strip_prefix('\u{feff}').unwrap_or(message); // UTF-8 marker
    (app, msgid, message.to_string())
}

/// Where the structured data ends: at a `]` outside quotes not followed by another `[`.
fn structured_end(s: &str) -> usize {
    let (mut quoted, mut escaped) = (false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            ']' if !quoted && !s[i + 1..].starts_with('[') => return i + 1,
            _ => {}
        }
    }
    s.len()
}

/// After "<PRI>": [Mmm dd hh:mm:ss HOSTNAME ]TAG[pid]: MSG. Senders vary: many local ones (Python's
/// SysLogHandler) send only "TAG: MSG", so a word ending in ':' is the tag wherever it comes.
fn rfc3164(s: &str, fields: &mut BTreeMap<String, String>) -> (String, String, String) {
    let timed = bsd_time(s);
    let s = if timed {
        s[15..].trim_start_matches(' ')
    } else {
        s
    };
    let (first, after) = s.split_once(' ').unwrap_or((s, ""));
    let (tag, message) = if first.ends_with(':') {
        (Some(first), after)
    } else if timed && !first.is_empty() {
        fields.insert("host".into(), first.into());
        match after.split_once(' ').unwrap_or((after, "")) {
            (t, m) if t.ends_with(':') => (Some(t), m),
            _ => (None, after),
        }
    } else {
        (None, s)
    };
    let source = tag.map_or(String::new(), |t| {
        let t = t.trim_end_matches(':');
        match t.split_once('[') {
            Some((name, pid)) => {
                let pid = pid.trim_end_matches(']');
                if !pid.is_empty() {
                    fields.insert("pid".into(), pid.into());
                }
                name.to_string()
            }
            None => t.to_string(),
        }
    });
    (source, String::new(), message.trim_start().to_string())
}

/// "Mmm dd hh:mm:ss" (RFC 3164's timestamp, 15 characters).
fn bsd_time(s: &str) -> bool {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let b = s.as_bytes();
    b.len() >= 15
        && b[..15].is_ascii()
        && MONTHS.contains(&&s[..3])
        && b[3] == b' '
        && (b[4] == b' ' || b[4].is_ascii_digit())
        && b[5].is_ascii_digit()
        && b[6] == b' '
        && b[9] == b':'
        && b[12] == b':'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(e: &'a Event, k: &str) -> Option<&'a str> {
        e.fields.get(k).map(String::as_str)
    }

    #[test]
    fn rfc5424_messages() {
        let e = parse(b"<165>1 2003-10-11T22:14:15.003Z web1 evntslog 812 ID47 [exampleSDID@32473 iut=\"3\" eventSource=\"App]lication\"][x@1 a=\"b\"] \xef\xbb\xbfAn application event").unwrap();
        assert_eq!((e.source.as_str(), e.title.as_str()), ("evntslog", "ID47"));
        assert_eq!(e.message, "An application event");
        assert_eq!(e.severity, Severity::Info); // 165 = local4.notice
        assert_eq!(field(&e, "facility"), Some("local4"));
        assert_eq!(
            (field(&e, "host"), field(&e, "pid")),
            (Some("web1"), Some("812"))
        );
        assert!(
            field(&e, "structured_data")
                .unwrap()
                .ends_with("[x@1 a=\"b\"]")
        );
        assert_eq!(e.origin, Origin::Local);

        let e = parse(b"<11>1 - - backup - - - Disk full\n").unwrap();
        assert_eq!(
            (e.source.as_str(), e.title.as_str(), e.message.as_str()),
            ("backup", "", "Disk full")
        );
        assert_eq!(e.severity, Severity::Error);
        assert_eq!(field(&e, "host"), None);
    }

    #[test]
    fn rfc3164_messages() {
        let e = parse(b"<34>Oct 11 22:14:15 web1 su[230]: 'su root' failed for lonvick").unwrap();
        assert_eq!(
            (e.source.as_str(), e.message.as_str()),
            ("su", "'su root' failed for lonvick")
        );
        assert_eq!(
            (field(&e, "host"), field(&e, "pid")),
            (Some("web1"), Some("230"))
        );
        assert_eq!(e.severity, Severity::Critical); // 34 = auth.crit
        assert_eq!(field(&e, "facility"), Some("auth"));

        // Python's SysLogHandler: no time, no host
        let e = parse(b"<12>myapp: low on memory\0").unwrap();
        assert_eq!(
            (e.source.as_str(), e.message.as_str()),
            ("myapp", "low on memory")
        );
        assert_eq!(e.severity, Severity::Warning);

        // a time and host but no tag
        let e = parse(b"<14>Nov  2 09:00:01 web1 just some text").unwrap();
        assert_eq!(
            (e.source.as_str(), e.message.as_str()),
            ("syslog", "just some text")
        );
    }

    #[test]
    fn odd_messages() {
        assert!(parse(b"").is_none());
        assert!(parse(b" \r\n").is_none());
        // no PRI, or one out of range: the whole text, at info
        for raw in [
            &b"hello there"[..],
            b"<192>hello there",
            b"<1234>hello there",
            b"<>hello there",
        ] {
            let e = parse(raw).unwrap();
            assert_eq!((e.severity, e.source.as_str()), (Severity::Info, "syslog"));
            assert_eq!(e.message, String::from_utf8_lossy(raw));
        }
        // not UTF-8, and a lone tag
        let e = parse(b"<13>app: caf\xff").unwrap();
        assert_eq!(e.message, "caf\u{fffd}");
        assert_eq!(parse(b"<13>app:").unwrap().source, "app");
    }

    #[tokio::test]
    async fn tcp_framing() {
        let big = format!("{}\n", "x".repeat(FRAME_MAX + 10));
        let stream = format!("<13>a: one\n<13>a: two\r\n12 <13>a: three8 <13>b: 4{big}<13>a: five");
        let mut r = BufReader::new(stream.as_bytes());
        let mut frame = Vec::new();
        let mut got = vec![];
        while next_frame(&mut r, &mut frame).await.unwrap() {
            got.push(parse(&frame).map(|e| e.message));
        }
        assert_eq!(got.len(), 6);
        assert_eq!(
            got[..4],
            [
                Some("one".into()),
                Some("two".into()),
                Some("three".into()),
                Some("4".into())
            ]
        );
        assert_eq!(got[4].as_ref().unwrap().len(), FRAME_MAX); // cut, the rest skipped
        assert_eq!(got[5], Some("five".into()));

        // a length that isn't a number ends the connection
        let mut r = BufReader::new(&b"12345678x <13>a: b"[..]);
        assert!(next_frame(&mut r, &mut frame).await.is_err());
    }

    #[tokio::test]
    async fn listens_on_loopback() {
        let events = Events::new();
        let cancel = CancellationToken::new();
        let port = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.local_addr().unwrap().port()
        };
        let task = tokio::spawn(listen(events.clone(), port, cancel.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        udp.send_to(b"<11>udptest: by udp", ("127.0.0.1", port))
            .await
            .unwrap();
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut tcp, b"<11>tcptest: by tcp\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut sources: Vec<String> = events.since(0).1.into_iter().map(|e| e.source).collect();
        sources.sort();
        assert_eq!(sources, ["tcptest", "udptest"]);
        cancel.cancel();
        task.await.unwrap();
    }
}
