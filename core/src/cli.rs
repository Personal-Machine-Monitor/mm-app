//! The command line: commands that call the local API (docs/architecture.md §8).

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::api::{TOKEN_FILE, sign};
use crate::config::{Config, Paths};

pub const COMMANDS: &str = "  role agent|host|both     set this node's role
  name <name>              rename this machine (what the fleet shows)
  pairing code             (host) open a 5-minute pairing window and print its code
  hosts                    (agent) hosts found on the LAN
  pair <host> <code>       (agent) pair with a host: a discovered name, or address[:port]
  peers                    list pairings
  revoke <peer>            remove a pairing (name, short ID or full ID)
  machines                 (host) the fleet: online state and headline numbers
  watch <machine>          (host) live values from one machine; Ctrl-C to stop
  dashboard on|off         let browsers open the dashboard, or not (the desktop app always can)
  set-password             set the remote access password and turn remote access on
  remote [on|off]          remote access (the dashboard over HTTPS from other computers): show, or turn on/off
  open                     open the dashboard in this machine's browser (headless: how to view it from elsewhere)
  fleet export             print this fleet as a fleet.toml
  fleet status <file>      compare fleet.toml with this machine's pairings
  fleet apply <file> [--prune]
                           make this machine match fleet.toml (--prune: revoke unlisted)
  os-events [on|off]       this machine's OS log errors as events: show, or turn on/off
  os-events add|remove <process>
                           (macOS) read this process's errors too, or stop (none are read by default)
  exec                     this machine's own scripts ([[exec]] in config.toml) and how each is doing
  exec test <command> [args...]
                           run a script once, as you, and show what it would report
  config                   print the config.toml mm-core reads (readable here even where the file
                           itself needs an administrator, as on Windows)
  syslog [on|off]          this machine's syslog listener (127.0.0.1, UDP and TCP): show, or turn on/off
  syslog port <number>     listen on this port instead (5514 by default)
  events delete [--machine M] [--source S] [--origin os|program] [--at-least SEV] [--at-most SEV]
         [--older-than DAYS] [--from YYYY-MM-DD] [--to YYYY-MM-DD] [--search WORDS] [--yes]
                           (host) delete every stored event that matches (dates are UTC, --to
                           included); asks first unless --yes
  alerts                   (host) the alert rules, numbered, and what's firing now
  alerts add <metric|offline> [--above N | --below N] [--for MINUTES] [--machine M]...
         [--severity warning|error|critical]
                           (host) add a rule, e.g. alerts add cpu.usage --above 90 --for 15
  alerts remove <number>   (host) remove a rule (numbers from `mm-core alerts`)
  send [--source S] [--severity info|warning|error|critical] [--title T] [message]
                           send a message to the fleet's hosts; with no message, each line
                           piped in is one (any user can send: no sudo needed)";

pub fn run(cmd: &str, args: &[String], paths: &Paths) -> Result<()> {
    if cmd == "send" {
        return send(args, paths); // needs no token (ADR 0009)
    }
    if let ("exec", [sub, command @ ..]) = (cmd, args)
        && sub == "test"
    {
        return exec_test(command, paths); // runs it as you, here; the service isn't involved
    }
    let api = Client::new(paths)?;
    match (cmd, args) {
        ("role", [role]) => {
            role.parse::<crate::config::Role>()?;
            api.send("PUT", "/api/v1/self/role", Some(json!({ "role": role })))?;
            println!("Role set to {role}; mm-core is restarting with it.");
        }
        ("name", [name]) => {
            api.send("PUT", "/api/v1/self/name", Some(json!({ "name": name })))?;
            println!("Renamed to {name}; mm-core is restarting with it.");
        }
        ("pairing", [sub]) if sub == "code" => {
            let me = api.get("/api/v1/self")?;
            let code = api.send("POST", "/api/v1/pairing/code", None)?;
            let (code, mins) = (
                str_of(&code["code"]),
                code["expires_in_s"].as_u64().unwrap_or(300) / 60,
            );
            println!("Pairing code: {code}   (valid for {mins} minutes, one agent)");
            let name = str_of(&me["name"]);
            // the host can't know the agent's OS, so show all three forms
            println!("\nOn the agent, run:");
            println!("  Linux:    sudo mm-core pair {name} {code}");
            println!("  macOS:    mm-core pair {name} {code}");
            println!(
                "  Windows:  .\\mm-core.exe pair {name} {code}    (in an Administrator PowerShell)"
            );
            println!("\nIf the agent can't find \"{name}\", use this host's IP address instead.");
        }
        ("fleet", [sub]) if sub == "export" => {
            let file: crate::fleetfile::FleetFile =
                serde_json::from_value(api.get("/api/v1/fleet")?)?;
            println!(
                "# fleet.toml: the machines in this fleet (ADR 0014). Copy it to every machine and run"
            );
            println!("#   mm-core fleet apply fleet.toml");
            println!("# IDs are public fingerprints of each machine's key, not secrets.\n");
            print!("{}", file.to_toml()?);
        }
        ("fleet", [sub, path]) if sub == "status" => {
            let s = api.send("POST", "/api/v1/fleet/status", Some(read_fleet(path)?))?;
            println!(
                "{:<22} {:<10} {:<6} {:<14} STATE",
                "NAME", "ID", "ROLE", "PAIRING"
            );
            for m in s["machines"].as_array().into_iter().flatten() {
                let pairing = if m["this_node"].as_bool() == Some(true) {
                    "this machine"
                } else if m["expected"].as_array().is_none_or(|e| e.is_empty()) {
                    "not needed"
                } else if m["paired"].as_bool() == Some(true) {
                    "paired"
                } else {
                    "MISSING"
                };
                let state = match m["online"].as_bool() {
                    Some(true) => "online",
                    Some(false) => "offline",
                    None => "-",
                };
                println!(
                    "{:<22} {:<10} {:<6} {:<14} {state}",
                    str_of(&m["name"]),
                    str_of(&m["short_id"]),
                    str_of(&m["role"]),
                    pairing
                );
            }
            let extra: Vec<String> = s["extra"]
                .as_array()
                .into_iter()
                .flatten()
                .map(str_of)
                .collect();
            if !extra.is_empty() {
                println!("\nPaired here but not in the file: {}", extra.join(", "));
            }
            if s["this_node_differs"].as_bool() == Some(true) {
                println!("\nThis machine's role or name differs from the file.");
            }
            if s["machines"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m["paired"].as_bool() == Some(false))
                || s["this_node_differs"].as_bool() == Some(true)
            {
                println!("Run `mm-core fleet apply {path}` to fix.");
            }
        }
        ("fleet", [sub, path, rest @ ..])
            if sub == "apply" && rest.iter().all(|r| r == "--prune") =>
        {
            let prune = !rest.is_empty();
            let r = api.send(
                "PUT",
                &format!("/api/v1/fleet?prune={prune}"),
                Some(read_fleet(path)?),
            )?;
            let list = |k: &str| {
                r[k].as_array()
                    .into_iter()
                    .flatten()
                    .map(str_of)
                    .collect::<Vec<_>>()
            };
            let (paired, extra, pruned) = (list("paired"), list("extra"), list("pruned"));
            if paired.is_empty() && pruned.is_empty() && r["restarting"].as_bool() != Some(true) {
                println!("This machine already matches the file.");
            }
            if !paired.is_empty() {
                println!("Paired: {}", paired.join(", "));
            }
            if !pruned.is_empty() {
                println!("Revoked (not in the file): {}", pruned.join(", "));
            }
            if !extra.is_empty() {
                println!(
                    "Not in the file, left alone (add --prune to revoke): {}",
                    extra.join(", ")
                );
            }
            if r["restarting"].as_bool() == Some(true) {
                println!("This machine's role or name changed; mm-core is restarting with it.");
            }
        }
        ("open", []) => {
            let link = api.send("POST", "/api/v1/session/link", None)?;
            let code = str_of(&link["code"]);
            // the reply could be from any program on this port, and on Windows the URL goes
            // through cmd, where `&` would start a second command: hex only
            ensure!(
                !code.is_empty() && code.chars().all(|c| c.is_ascii_hexdigit()),
                "unexpected login code from port {}; is that mm-core?",
                api.port
            );
            let url = format!("http://127.0.0.1:{}/#login={code}", api.port);
            if open_browser(&url) {
                println!(
                    "Opened the dashboard in your browser (the login link works once, for 60 s)."
                );
            } else {
                // headless (a server with no desktop): the dashboard has to be viewed from elsewhere
                let host = crate::collectors::machine_info().hostname;
                println!(
                    "There's no browser on this machine. To see its dashboard from another computer:"
                );
                println!(
                    "  1. On that computer:  ssh -L {port}:127.0.0.1:{port} {host}",
                    port = api.port
                );
                println!("  2. Then, within 60 s, open there:  {url}");
                println!(
                    "Or, simpler for every visit: turn on remote access with `mm-core set-password`."
                );
            }
        }
        ("dashboard", [state]) if state == "on" || state == "off" => {
            api.send(
                "PUT",
                "/api/v1/self/dashboard",
                Some(json!({ "enabled": state == "on" })),
            )?;
            if state == "on" {
                println!("The browser dashboard is on: `mm-core open` opens it.");
            } else {
                println!(
                    "The browser dashboard is off, and open browser tabs are logged out. The desktop app still works."
                );
            }
        }
        ("set-password", []) => {
            let password = read_new_password()?;
            api.send(
                "PUT",
                "/api/v1/remote",
                Some(json!({ "enabled": true, "password": password })),
            )?;
            println!("Password set; remote access is on (mm-core is restarting with it).");
            std::thread::sleep(Duration::from_secs(2));
            print_remote(&api.get("/api/v1/remote")?);
        }
        ("remote", []) => print_remote(&api.get("/api/v1/remote")?),
        ("remote", [state]) if state == "on" || state == "off" => {
            api.send(
                "PUT",
                "/api/v1/remote",
                Some(json!({ "enabled": state == "on" })),
            )?;
            if state == "on" {
                println!("Remote access is on (mm-core is restarting with it).");
                std::thread::sleep(Duration::from_secs(2));
                print_remote(&api.get("/api/v1/remote")?);
            } else {
                println!("Remote access is off, and remote sessions are logged out.");
            }
        }
        ("os-events", rest) => os_events(&api, rest)?,
        ("syslog", rest) => syslog(&api, rest)?,
        ("exec", []) => exec_list(&api)?,
        ("config", []) => {
            let c = api.get("/api/v1/self/config")?;
            match c["text"].as_str().unwrap_or_default() {
                "" => println!(
                    "{} doesn't exist yet: mm-core uses its defaults.",
                    c["path"].as_str().unwrap_or_default()
                ),
                text => print!("{text}"),
            }
        }
        ("alerts", rest) => alerts(&api, rest)?,
        ("events", [sub, rest @ ..]) if sub == "delete" => delete_events(&api, rest)?,
        ("version", []) => {
            let me = api.get("/api/v1/self")?;
            println!(
                "mm-core {} running as {} ({}, {})",
                str_of(&me["version"]),
                str_of(&me["name"]),
                str_of(&me["short_id"]),
                str_of(&me["role"])
            );
        }
        ("hosts", []) => {
            let found = api.get("/api/v1/pairing")?["discovered"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if found.is_empty() {
                println!(
                    "No unpaired hosts found on the LAN yet (discovery can take a few seconds)."
                );
            }
            for h in found {
                println!(
                    "{:<24} {:<10} {}",
                    str_of(&h["name"]),
                    str_of(&h["short_id"]),
                    str_of(&h["addr"])
                );
            }
        }
        ("pair", [host, code]) => {
            let peer = api.send(
                "POST",
                "/api/v1/pairing/join",
                Some(json!({ "host": host, "code": code })),
            )?;
            println!(
                "Paired with {} ({}). Metrics start flowing within a few seconds.",
                str_of(&peer["name"]),
                short(&peer["id"])
            );
        }
        ("peers", []) => {
            let peers = api.get("/api/v1/pairing")?["peers"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if peers.is_empty() {
                println!("No pairings yet.");
            }
            for p in peers {
                println!(
                    "{:<24} {:<10} {:<11} {}",
                    str_of(&p["name"]),
                    short(&p["id"]),
                    p["roles"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(str_of)
                        .collect::<Vec<_>>()
                        .join("+"),
                    p["last_addr"].as_str().unwrap_or("")
                );
            }
        }
        ("revoke", [who]) => {
            let peers = api.get("/api/v1/pairing")?["peers"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let peer = find(&peers, who, "pairing")?;
            api.send(
                "DELETE",
                &format!("/api/v1/pairing/{}", str_of(&peer["id"])),
                None,
            )?;
            println!(
                "Revoked every pairing with {} (both directions, if paired both ways). Revoke it on the other machine too, to tidy up there.",
                str_of(&peer["name"])
            );
        }
        ("machines", []) => {
            let machines = api.get("/api/v1/machines")?;
            println!(
                "{:<22} {:<10} {:<6} {:<8} {:>6} {:>6} {:>6} {:>10} {:>10}",
                "NAME", "ID", "ROLE", "STATE", "CPU", "MEM", "TEMP", "NET IN", "NET OUT"
            );
            for m in machines.as_array().cloned().unwrap_or_default() {
                let h = &m["headline"];
                let state = if m["this_node"].as_bool() == Some(true) {
                    "this"
                } else if m["online"].as_bool() == Some(true) {
                    "online"
                } else {
                    "offline"
                };
                println!(
                    "{:<22} {:<10} {:<6} {:<8} {:>6} {:>6} {:>6} {:>10} {:>10}",
                    str_of(&m["name"]),
                    str_of(&m["short_id"]),
                    // older agents don't report their role
                    Some(str_of(&m["role"]))
                        .filter(|r| !r.is_empty())
                        .unwrap_or("-".into()),
                    state,
                    fmt(&h["cpu_pct"], "%"),
                    fmt(&h["mem_pct"], "%"),
                    fmt(&h["hottest_c"], "Cel"),
                    fmt(&h["net_rx"], "By/s"),
                    fmt(&h["net_tx"], "By/s"),
                );
            }
        }
        ("watch", [who]) => {
            let machines = api
                .get("/api/v1/machines")?
                .as_array()
                .cloned()
                .unwrap_or_default();
            let m = find(&machines, who, "machine")?;
            let id = str_of(&m["id"]);
            let detail = api.get(&format!("/api/v1/machines/{id}"))?;
            let units: std::collections::HashMap<String, String> = detail["metrics"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| (str_of(&d["id"]), str_of(&d["unit"])))
                .collect();
            println!(
                "Watching {} (live mode while this runs). Ctrl-C to stop.",
                str_of(&m["name"])
            );
            api.watch(&id, |update| {
                let secs = update["ts"].as_i64().unwrap_or(0) / 1000;
                let mut line = format!(
                    "{:02}:{:02}:{:02} UTC ",
                    secs / 3600 % 24,
                    secs / 60 % 60,
                    secs % 60
                );
                for s in update["samples"].as_array().into_iter().flatten() {
                    let id = str_of(&s["id"]);
                    let labels: Vec<String> = s["labels"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(_, v)| str_of(v))
                        .collect();
                    let unit = units.get(&id).map_or("", String::as_str);
                    let name = if labels.is_empty() {
                        id
                    } else {
                        format!("{id}[{}]", labels.join(","))
                    };
                    line.push_str(&format!(" {name}={}", fmt(&s["value"], unit)));
                }
                println!("{line}");
            })?;
        }
        _ => bail!("unknown command\ncommands:\n{COMMANDS}"),
    }
    Ok(())
}

/// `mm-core send`: one message from the arguments, or one per line of standard input, sent in
/// batches of up to 50 or every half second (docs/architecture.md §8a).
fn send(args: &[String], paths: &Paths) -> Result<()> {
    use std::io::BufRead;
    use std::sync::mpsc::{RecvTimeoutError, channel};

    let (mut source, mut severity, mut title) = ("script".to_string(), "info".to_string(), None);
    let mut words = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .with_context(|| format!("{a} needs a value"))
        };
        match a.as_str() {
            "--source" => source = value()?,
            "--severity" => severity = value()?,
            "--title" => title = Some(value()?),
            _ => words.push(a.clone()),
        }
    }
    severity
        .parse::<crate::events::Severity>()
        .map_err(anyhow::Error::msg)?;
    let api = Client::without_token(paths)?;
    let post = |lines: &[String]| -> Result<()> {
        let events: Vec<Value> = lines
            .iter()
            .map(|m| json!({ "source": source, "severity": severity, "title": title.clone().unwrap_or_default(), "message": m }))
            .collect();
        api.send("POST", "/api/v1/events", Some(json!({ "events": events })))
            .map(drop)
    };
    if !words.is_empty() {
        return post(&[words.join(" ")]);
    }

    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if !line.trim().is_empty() && tx.send(line).is_err() {
                return;
            }
        }
    });
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut ended = false;
        while batch.len() < 50 {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => batch.push(line),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    ended = true;
                    break;
                }
            }
        }
        post(&batch)?;
        if ended {
            break;
        }
    }
    Ok(())
}

/// `os-events`, `os-events on|off`, `os-events add|remove <process>`.
fn os_events(api: &Client, args: &[String]) -> Result<()> {
    let now = api.get("/api/v1/self/os-events")?;
    let mut enabled = now["enabled"].as_bool().unwrap_or(true);
    let mut processes: Vec<String> = now["processes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(str_of)
        .collect();
    match args {
        [] => {
            println!("OS log events: {}", if enabled { "on" } else { "off" });
            if cfg!(target_os = "macos") {
                if processes.is_empty() {
                    println!(
                        "macOS processes: none, so nothing is read (mm-core os-events add <process>)"
                    );
                } else {
                    println!("macOS processes: {}", processes.join(", "));
                }
            }
            return Ok(());
        }
        [state] if state == "on" || state == "off" => enabled = state == "on",
        [op, name] if op == "add" => {
            if !processes.contains(name) {
                processes.push(name.clone());
            }
        }
        [op, name] if op == "remove" => {
            ensure!(processes.contains(name), "{name} isn't in the list");
            processes.retain(|p| p != name);
        }
        _ => bail!("usage: mm-core os-events [on|off] | os-events add|remove <process>"),
    }
    api.send(
        "PUT",
        "/api/v1/self/os-events",
        Some(json!({ "enabled": enabled, "processes": processes })),
    )?;
    println!("Saved; mm-core is restarting with it.");
    if !cfg!(target_os = "macos") && args.len() == 2 {
        println!("(The process list is only used on macOS.)");
    }
    Ok(())
}

/// `exec`: each script and how it's doing.
fn exec_list(api: &Client) -> Result<()> {
    let list = api.get("/api/v1/self/exec")?;
    let list = list.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("No scripts. Add one as [[exec]] in config.toml: see docs/collectors.md.");
        return Ok(());
    }
    for s in &list {
        let when = |k: &str| {
            s[k].as_i64().map_or("never".to_string(), |ms| {
                format!("{} s ago", (crate::collect::now_ms() - ms).max(0) / 1000)
            })
        };
        println!(
            "{}: {}   (every {} s, timeout {} s)",
            str_of(&s["name"]),
            str_of(&s["state"]),
            s["interval_s"],
            s["timeout_s"]
        );
        let command: Vec<String> = s["command"]
            .as_array()
            .into_iter()
            .flatten()
            .map(str_of)
            .collect();
        println!("  command: {}", command.join(" "));
        if s["error"].is_string() {
            println!("  error: {}", str_of(&s["error"]));
        }
        println!(
            "  last run: {}, last good run: {}",
            when("last_run_ms"),
            when("last_ok_ms")
        );
        let metrics: Vec<String> = s["metrics"]
            .as_array()
            .into_iter()
            .flatten()
            .map(str_of)
            .collect();
        if !metrics.is_empty() {
            println!("  metrics: {}", metrics.join(", "));
        }
    }
    Ok(())
}

/// `exec test <command…>`: one startup run and one full run, as the person running it, with what
/// each would report; and whether the service would refuse the file.
fn exec_test(command: &[String], paths: &Paths) -> Result<()> {
    use crate::collectors::exec;
    ensure!(
        !command.is_empty(),
        "usage: mm-core exec test <command> [args...]"
    );
    let cfg = exec::ExecConfig {
        name: "test".into(),
        command: command.to_vec(),
        interval_s: 600,
        timeout_s: 600,
    };
    let program = exec::check_and_resolve(&cfg).map_err(anyhow::Error::msg)?;
    let timeout = Duration::from_secs(120);
    println!("Startup run (MM_DESCRIBE=1)...");
    let out = exec::run(&program, &command[1..], timeout, true).map_err(anyhow::Error::msg)?;
    let descs = exec::describe(&out, "test").map_err(anyhow::Error::msg)?;
    for d in &descs {
        let unit = if d.unit.is_empty() {
            String::new()
        } else {
            format!(" ({})", d.unit)
        };
        println!(
            "  {}: {}{unit}, {:?}, tab {:?}",
            d.id, d.title, d.kind, d.group
        );
    }
    println!("Full run...");
    let out = exec::run(&program, &command[1..], timeout, false).map_err(anyhow::Error::msg)?;
    let samples = exec::samples(&out, "test", &descs).map_err(anyhow::Error::msg)?;
    for s in &samples {
        let labels: Vec<String> = s.labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let labels = if labels.is_empty() {
            String::new()
        } else {
            format!(" {{{}}}", labels.join(", "))
        };
        let value = s.text.clone().unwrap_or_else(|| s.value.to_string());
        println!("  {}{labels} = {value}", s.id);
    }
    if samples.is_empty() {
        println!("  (no samples)");
    }
    match exec::refused(&program, command, &paths.data_dir) {
        Some(why) => println!("\nThe service would refuse to run it: {why}"),
        None => println!(
            "\nLooks good. In config.toml the IDs start exec.<name>. instead of exec.test."
        ),
    }
    Ok(())
}

/// `syslog`, `syslog on|off`, `syslog port <n>`.
fn syslog(api: &Client, args: &[String]) -> Result<()> {
    let now = api.get("/api/v1/self/syslog")?;
    let mut enabled = now["enabled"].as_bool().unwrap_or(false);
    let mut port = now["port"].as_u64().unwrap_or(5514);
    match args {
        [] => {
            let state = if enabled { "on" } else { "off" };
            println!("Syslog listener: {state}, 127.0.0.1 port {port} (UDP and TCP)");
            if enabled {
                println!(
                    "Send to it with, for example: logger -n 127.0.0.1 -P {port} --rfc5424 -t myapp \"hello\""
                );
            }
            return Ok(());
        }
        [state] if state == "on" || state == "off" => enabled = state == "on",
        [op, n] if op == "port" => {
            port = n
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .with_context(|| format!("{n} isn't a port (1-65535)"))?
                .into();
        }
        _ => bail!("usage: mm-core syslog [on|off] | syslog port <number>"),
    }
    api.send(
        "PUT",
        "/api/v1/self/syslog",
        Some(json!({ "enabled": enabled, "port": port })),
    )?;
    println!("Saved; mm-core is restarting with it.");
    Ok(())
}

/// `alerts`, `alerts add …`, `alerts remove <n>`.
fn alerts(api: &Client, args: &[String]) -> Result<()> {
    let now = api.get("/api/v1/alerts")?;
    let mut rules: Vec<Value> = now["rules"].as_array().cloned().unwrap_or_default();
    let machines = api
        .get("/api/v1/machines")?
        .as_array()
        .cloned()
        .unwrap_or_default();
    let name = |id: &str| {
        machines
            .iter()
            .find(|m| str_of(&m["id"]) == id)
            .map_or_else(|| id.chars().take(8).collect(), |m| str_of(&m["name"]))
    };
    let describe = |r: &Value| {
        let metric = str_of(&r["metric"]);
        let what = match (r["above"].as_f64(), r["below"].as_f64()) {
            _ if metric == "offline" => "machine offline".into(),
            (Some(a), _) => format!("{metric} above {a}"),
            (_, Some(b)) => format!("{metric} below {b}"),
            _ => metric,
        };
        let on: Vec<String> = r["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| name(&str_of(m)))
            .collect();
        let on = if on.is_empty() {
            "every machine".into()
        } else {
            on.join(", ")
        };
        format!(
            "{what} for {} min, on {on} ({})",
            r["minutes"].as_u64().unwrap_or(0),
            str_of(&r["severity"])
        )
    };
    match args {
        [] => {
            if rules.is_empty() {
                println!("No alert rules (mm-core alerts add …).");
            }
            for (i, r) in rules.iter().enumerate() {
                println!("{:>2}. {}", i + 1, describe(r));
            }
            let firing = now["firing"].as_array().cloned().unwrap_or_default();
            println!();
            if firing.is_empty() {
                println!("Nothing is firing.");
            }
            for f in firing {
                println!(
                    "FIRING  {:<8} {} on {}",
                    str_of(&f["severity"]),
                    str_of(&f["title"]),
                    str_of(&f["name"])
                );
            }
            return Ok(());
        }
        [op, n] if op == "remove" => {
            let i: usize = n
                .parse()
                .ok()
                .filter(|i| (1..=rules.len()).contains(i))
                .with_context(|| {
                    format!(
                        "{n}: give a rule number from 1 to {} (mm-core alerts)",
                        rules.len()
                    )
                })?;
            let gone = rules.remove(i - 1);
            api.send("PUT", "/api/v1/alerts", Some(json!({ "rules": rules })))?;
            println!("Removed: {}", describe(&gone));
        }
        [op, metric, rest @ ..] if op == "add" => {
            let mut rule =
                json!({ "metric": metric, "minutes": 10, "severity": "warning", "machines": [] });
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                let v = it.next().with_context(|| format!("{a} needs a value"))?;
                let num = || {
                    v.parse::<f64>()
                        .with_context(|| format!("{a} takes a number"))
                };
                match a.as_str() {
                    "--above" => rule["above"] = json!(num()?),
                    "--below" => rule["below"] = json!(num()?),
                    "--for" => {
                        rule["minutes"] =
                            json!(v.parse::<u32>().context("--for takes whole minutes")?)
                    }
                    "--severity" => {
                        v.parse::<crate::events::Severity>()
                            .map_err(anyhow::Error::msg)?;
                        rule["severity"] = json!(v);
                    }
                    "--machine" => {
                        let id = str_of(&find(&machines, v, "machine")?["id"]);
                        rule["machines"]
                            .as_array_mut()
                            .expect("an array")
                            .push(json!(id));
                    }
                    _ => bail!("unknown option {a}"),
                }
            }
            let added = describe(&rule);
            rules.push(rule);
            api.send("PUT", "/api/v1/alerts", Some(json!({ "rules": rules })))?;
            println!("Added: {added}");
        }
        _ => bail!(
            "usage: mm-core alerts | alerts add <metric|offline> [options] | alerts remove <number>"
        ),
    }
    Ok(())
}

/// `events delete` with its filters, asking first unless `--yes`.
fn delete_events(api: &Client, args: &[String]) -> Result<()> {
    use crate::store::format::{DAY_MS, days_from_civil};
    let date = |s: &str| -> Result<i64> {
        let p: Vec<i64> = s
            .split('-')
            .map(|n| n.parse())
            .collect::<Result<_, _>>()
            .ok()
            .filter(|p: &Vec<i64>| {
                p.len() == 3 && (1..=12).contains(&p[1]) && (1..=31).contains(&p[2])
            })
            .with_context(|| format!("{s}: dates are YYYY-MM-DD"))?;
        Ok(days_from_civil(p[0], p[1], p[2]) * DAY_MS)
    };
    let severity = |s: &str| -> Result<String> {
        s.parse::<crate::events::Severity>()
            .map_err(anyhow::Error::msg)?;
        Ok(s.to_string())
    };
    let mut query: Vec<(&str, String)> = vec![];
    let mut said: Vec<String> = vec![];
    let mut yes = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--yes" {
            yes = true;
            continue;
        }
        let v = it.next().with_context(|| format!("{a} needs a value"))?;
        said.push(format!("{} {v}", a.trim_start_matches('-')));
        match a.as_str() {
            "--machine" => {
                let stored = api.get("/api/v1/history")?["machines"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                query.push((
                    "machine",
                    str_of(&find(&stored, v, "machine with events")?["id"]),
                ));
            }
            "--source" => query.push(("source", v.clone())),
            "--origin" => query.push((
                "origin",
                match v.as_str() {
                    "os" => "os".into(),
                    "program" => "local".into(),
                    _ => bail!("--origin is os or program"),
                },
            )),
            "--at-least" => query.push(("severity", severity(v)?)),
            "--at-most" => query.push(("max_severity", severity(v)?)),
            "--older-than" => {
                let days: i64 = v
                    .parse()
                    .ok()
                    .filter(|d| *d >= 0)
                    .context("--older-than takes a number of days")?;
                let cut = crate::collect::now_ms() - days * DAY_MS;
                query.push(("before", cut.to_string()));
            }
            "--from" => query.push(("after", date(v)?.to_string())),
            "--to" => query.push(("before", (date(v)? + DAY_MS).to_string())),
            "--search" => query.push(("q", v.clone())),
            _ => bail!("unknown option {a}"),
        }
    }
    ensure!(
        query.iter().filter(|(k, _)| *k == "before").count() <= 1,
        "use --older-than or --to, not both"
    );
    if !yes {
        use std::io::{BufRead, IsTerminal};
        ensure!(
            std::io::stdin().is_terminal(),
            "add --yes to delete without being asked"
        );
        let what = if said.is_empty() {
            "EVERY stored event, from every machine".to_string()
        } else {
            format!("every stored event matching: {}", said.join(", "))
        };
        eprint!("Delete {what}? This can't be undone. [y/N] ");
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    let r = api.send(
        "DELETE",
        &format!("/api/v1/events?{}", serde_urlencoded::to_string(&query)?),
        None,
    )?;
    println!("Deleted {} events.", r["deleted"].as_u64().unwrap_or(0));
    Ok(())
}

/// How long commands wait for a service that is still starting.
const STARTUP_WAIT: Duration = Duration::from_secs(15); // a first start creates keys and token

/// A service starting for the first time creates the token a moment after it starts.
/// Asked twice at a terminal (not echoed); one line when piped (scripts, tests).
fn read_new_password() -> Result<String> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }
    let first = rpassword::prompt_password("New remote password (at least 10 characters): ")?;
    let again = rpassword::prompt_password("Same again: ")?;
    if first != again {
        bail!("the two passwords differ; nothing changed");
    }
    Ok(first)
}

fn print_remote(r: &Value) {
    if r["enabled"].as_bool() != Some(true) {
        let how = if r["password_set"].as_bool() == Some(true) {
            "mm-core remote on"
        } else {
            "mm-core set-password"
        };
        println!("Remote access is off. Turn it on with: {how}");
        return;
    }
    let port = r["port"].as_u64().unwrap_or(47472);
    let Some(fingerprint) = r["fingerprint"].as_str() else {
        println!("Remote access is on but not running: see the mm-core log.");
        return;
    };
    println!("Remote access is on. From another computer on your network, open one of:");
    for a in r["addresses"].as_array().into_iter().flatten() {
        println!("  https://{}:{port}/", str_of(a));
    }
    println!("The browser warns about the certificate the first time (it's this machine's own).");
    println!("To check it's really this machine, its SHA-256 fingerprint is:\n  {fingerprint}");
}

fn read_token(path: &std::path::Path) -> std::io::Result<String> {
    let deadline = Instant::now() + STARTUP_WAIT;
    loop {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250))
            }
            other => return other,
        }
    }
}

fn refused(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::ConnectionFailed => true,
        ureq::Error::Io(io) => io.kind() == std::io::ErrorKind::ConnectionRefused,
        _ => false,
    }
}

/// The CLI needs only the API port from config.toml. On Windows the file sits in the data
/// folder, which only Administrators and the service can read, while the installing user may read
/// the API token (ADR 0013) and anyone may send events. So a file this account can't read means
/// the default port: replies are signed (ADR 0017), so a wrong port can't fool the CLI, only fail.
fn local_config(paths: &Paths) -> Result<(Config, bool)> {
    match Config::load(&paths.config_file) {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied) =>
        {
            Ok((Config::default(), true))
        }
        other => Ok((other?, false)),
    }
}

struct Client {
    base: String,
    port: u16,
    /// config.toml couldn't be read, so `port` is the default rather than the configured one
    guessed: bool,
    token: String,
    http: ureq::Agent,
}

impl Client {
    fn new(paths: &Paths) -> Result<Self> {
        let cfg = local_config(paths)?;
        let token_path = paths.data_dir.join(TOKEN_FILE);
        let token = read_token(&token_path)
            .with_context(|| {
                let hint = if cfg!(windows) {
                    "run this in an Administrator PowerShell"
                } else if cfg!(target_os = "linux") {
                    "run it with sudo"
                } else {
                    "is the service running?"
                };
                format!("can't read {} ({hint})", token_path.display())
            })?
            .trim()
            .to_string();
        Ok(Self::with(&cfg, token))
    }

    /// For the one route that takes no token (sending events).
    fn without_token(paths: &Paths) -> Result<Self> {
        Ok(Self::with(&local_config(paths)?, String::new()))
    }

    fn with((cfg, guessed): &(Config, bool), token: String) -> Self {
        let http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            base: format!("http://127.0.0.1:{}", cfg.api_port),
            port: cfg.api_port,
            guessed: *guessed,
            token,
            http,
        }
    }

    fn get(&self, path: &str) -> Result<Value> {
        self.send("GET", path, None)
    }

    /// Signs the request with the token rather than sending it, and believes the reply only
    /// if mm-core signed it too (ADR 0017): whatever else might hold the port learns nothing.
    /// Without a token (sending events) the request goes unsigned, as that route allows.
    fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let bytes = body.as_ref().map(serde_json::to_vec).transpose()?;
        let not_running = || {
            let why = if self.guessed {
                "config.toml can't be read from this account, so this is the default port; if \
                 api_port was changed, run this as Administrator"
            } else {
                "is the service running?"
            };
            format!("can't reach mm-core on 127.0.0.1:{} ({why})", self.port)
        };
        let attempt = || {
            let signed = (!self.token.is_empty()).then(|| {
                sign::authorization(&self.token, method, path, bytes.as_deref().unwrap_or(&[]))
            });
            let auth = signed.as_ref().map_or("", |(a, _)| a.as_str());
            let json = "application/json";
            let sent = match (method, &bytes) {
                ("GET", _) => self.http.get(&url).header("Authorization", auth).call(),
                ("DELETE", _) => self.http.delete(&url).header("Authorization", auth).call(),
                ("PUT", Some(b)) => self
                    .http
                    .put(&url)
                    .header("Authorization", auth)
                    .header("Content-Type", json)
                    .send(&b[..]),
                ("POST", Some(b)) => self
                    .http
                    .post(&url)
                    .header("Authorization", auth)
                    .header("Content-Type", json)
                    .send(&b[..]),
                ("POST", None) => self
                    .http
                    .post(&url)
                    .header("Authorization", auth)
                    .send_empty(),
                _ => unreachable!("method {method}"),
            };
            (sent, signed.map(|(_, mac)| mac))
        };
        // Just after an install, restart or role change the service may not be listening yet.
        // Retry only refused connections: the service never saw those, so nothing runs twice.
        let deadline = Instant::now() + STARTUP_WAIT;
        let (mut resp, mac) = loop {
            match attempt() {
                (Err(e), _) if refused(&e) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(250))
                }
                (sent, mac) => break (sent.with_context(not_running)?, mac),
            }
        };
        let status = resp.status();
        let raw = resp.body_mut().read_to_vec().unwrap_or_default();
        if let Some(mac) = mac {
            let proof = resp
                .headers()
                .get(sign::PROOF)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            ensure!(
                sign::proof_ok(&self.token, &mac, status.as_u16(), &raw, proof),
                "something other than mm-core answered on 127.0.0.1:{}, so nothing it said was \
                 used and the API token wasn't sent (or the service is older than this command and \
                 can't sign its replies yet: run mm-core update)",
                self.port
            );
        }
        let text = String::from_utf8_lossy(&raw);
        let value: Value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.into_owned()))
        };
        if !status.is_success() {
            bail!(
                "{}",
                Some(str_of(&value["error"]))
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| status.to_string())
            );
        }
        Ok(value)
    }

    fn watch(&self, id: &str, mut each: impl FnMut(&Value)) -> Result<()> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

        let path = format!("/api/v1/stream?machines={id}");
        let mut req = format!("ws://127.0.0.1:{}{path}", self.port).into_client_request()?;
        let (auth, mac) = sign::authorization(&self.token, "GET", &path, &[]);
        req.headers_mut().insert("Authorization", auth.parse()?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let (mut ws, reply) = tokio_tungstenite::connect_async(req)
                .await
                .context("can't open the live stream")?;
            let proof = reply
                .headers()
                .get(sign::PROOF)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            ensure!(
                sign::proof_ok(&self.token, &mac, reply.status().as_u16(), &[], proof),
                "something other than mm-core answered on 127.0.0.1:{}",
                self.port
            );
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                    msg = ws.next() => match msg {
                        Some(Ok(Message::Text(t))) => each(&serde_json::from_str(t.as_str())?),
                        Some(Ok(_)) => {}
                        None | Some(Err(_)) => bail!("the stream closed (did mm-core restart?)"),
                    },
                }
            }
        })
    }
}

fn open_browser(url: &str) -> bool {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Reads and checks a fleet file locally, so TOML mistakes point at the file.
fn read_fleet(path: &str) -> Result<Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("can't read {path}"))?;
    let file = crate::fleetfile::FleetFile::parse(&text)
        .with_context(|| format!("{path} isn't a valid fleet file"))?;
    Ok(serde_json::to_value(file)?)
}

/// By name, short ID or full ID; errors if none or several match.
fn find<'a>(items: &'a [Value], who: &str, what: &str) -> Result<&'a Value> {
    let matches: Vec<&Value> = items
        .iter()
        .filter(|v| {
            let id = str_of(&v["id"]);
            str_of(&v["name"]).eq_ignore_ascii_case(who)
                || id == who
                || short(&v["id"]).eq_ignore_ascii_case(who)
                || (who.len() >= 8 && id.starts_with(&who.to_lowercase()))
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!("no {what} called {who:?}"),
        _ => bail!("{who:?} matches more than one {what}; use the ID"),
    }
}

/// A JSON value as text for the terminal. Control characters are dropped: names and values
/// come from other machines, and escape sequences in them could rewrite what's on screen.
fn str_of(v: &Value) -> String {
    let text = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    text.chars().filter(|c| !c.is_control()).collect()
}

/// `3F2A-9C1E` from a full hex node ID.
fn short(id: &Value) -> String {
    let id = str_of(id).to_uppercase();
    if id.len() >= 8 {
        format!("{}-{}", &id[..4], &id[4..8])
    } else {
        id
    }
}

fn fmt(v: &Value, unit: &str) -> String {
    v.as_f64()
        .map_or("-".into(), |x| crate::collect::fmt_value(x, unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_formatted_by_unit() {
        assert_eq!(fmt(&json!(12.34), "%"), "12.3%");
        assert_eq!(fmt(&json!(1_500_000.0), "By/s"), "1.5 MB/s");
        assert_eq!(fmt(&json!(3.0 * 1024.0 * 1024.0 * 1024.0), "By"), "3.0 GiB");
        assert_eq!(fmt(&Value::Null, "%"), "-");
        assert_eq!(short(&json!("3f2a9c1e00")), "3F2A-9C1E");
    }

    #[test]
    fn find_matches_name_short_or_full_id() {
        let items = vec![
            json!({"id": "3f2a9c1e".repeat(8), "name": "Mac"}),
            json!({"id": "aaaa0000".repeat(8), "name": "web1"}),
        ];
        assert_eq!(str_of(&find(&items, "mac", "x").unwrap()["name"]), "Mac");
        assert_eq!(
            str_of(&find(&items, "AAAA-0000", "x").unwrap()["name"]),
            "web1"
        );
        assert!(find(&items, "nope", "x").is_err());
    }
}
