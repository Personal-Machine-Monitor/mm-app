//! Two real mm-core processes on this machine, driven only through the commands a person uses:
//! pairing code → pair → machines → revoke.

mod common;

use std::time::Duration;

use common::{free_port, mm, pair, start, stdout, wait_for};

#[test]
fn pair_see_and_revoke_an_agent() {
    let agent_port = free_port();
    let host = start(
        "host",
        &format!(
            "role = \"host\"\nname = \"test-host\"\nport = {agent_port}\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let agent = start(
        "agent",
        &format!(
            "role = \"agent\"\nname = \"test-agent\"\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let addr = format!("127.0.0.1:{agent_port}");

    let wrong = mm(&agent.config, &["pair", &addr, "00000"]);
    assert!(!wrong.status.success(), "a wrong code must not pair");
    pair(&host, &agent, &addr);

    wait_for("the agent online on the host", || {
        let fleet = stdout(&host.config, &["machines"]);
        // CPU and network rates need two readings (30 s apart when idle); memory arrives at once
        fleet
            .lines()
            .any(|l| l.starts_with("test-agent") && l.contains("online") && l.contains('%'))
    });
    assert!(
        stdout(&host.config, &["machines"])
            .lines()
            .any(|l| l.starts_with("test-host") && l.contains("this"))
    );
    // ADR 0015: the agent shows the fleet through its host, marked from its own point of view
    let relayed = stdout(&agent.config, &["machines"]);
    assert!(
        relayed
            .lines()
            .any(|l| l.starts_with("test-agent") && l.contains("this")),
        "{relayed}"
    );
    assert!(
        relayed
            .lines()
            .any(|l| l.starts_with("test-host") && !l.contains("this"))
    );

    // a rename on the agent reaches the host when it reconnects (1.4), and is kept there
    stdout(&agent.config, &["name", "renamed-agent"]);
    wait_for("the host to show the new name", || {
        stdout(&host.config, &["machines"])
            .lines()
            .any(|l| l.starts_with("renamed-agent") && l.contains("online"))
    });
    assert!(!stdout(&host.config, &["machines"]).contains("test-agent"));

    let peers = stdout(&host.config, &["peers"]);
    let agent_short = peers
        .lines()
        .find(|l| l.starts_with("renamed-agent"))
        .and_then(|l| l.split_whitespace().nth(1))
        .expect("agent in peers")
        .to_string();
    stdout(&host.config, &["revoke", &agent_short]);
    wait_for("the revoked agent to leave the fleet", || {
        !stdout(&host.config, &["machines"]).contains("renamed-agent")
    });
    std::thread::sleep(Duration::from_secs(2)); // the agent keeps retrying, and is refused
    assert!(!stdout(&host.config, &["machines"]).contains("renamed-agent"));
    // a revoked agent loses the view with its connection
    assert!(!mm(&agent.config, &["machines"]).status.success());
}

#[test]
fn an_agent_cannot_open_a_pairing_window() {
    let agent = start(
        "agent-only",
        &format!(
            "role = \"agent\"\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let out = mm(&agent.config, &["pairing", "code"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("isn't a host"));
}

#[test]
fn changing_the_role_restarts_in_process() {
    let node = start(
        "role-change",
        &format!(
            "role = \"agent\"\napi_port = {}\nport = {}\ndiscovery = false\n",
            free_port(),
            free_port()
        ),
    );
    assert!(
        !mm(&node.config, &["machines"]).status.success(),
        "an agent with no host has no fleet view"
    );
    stdout(&node.config, &["role", "host"]);
    wait_for("the node to come back as a host", || {
        mm(&node.config, &["machines"]).status.success()
    });
    assert!(
        std::fs::read_to_string(&node.config)
            .unwrap()
            .contains("role = \"host\"")
    );

    // renaming restarts the same way
    stdout(&node.config, &["name", "Renamed Box"]);
    wait_for("the new name", || {
        stdout(&node.config, &["version"]).contains("Renamed Box")
    });
    assert!(
        !mm(&node.config, &["name", " "]).status.success(),
        "blank names are refused"
    );
}

#[test]
fn ignored_disks_are_saved_and_used() {
    let api_port = free_port();
    let node = start(
        "ignore-disks",
        &format!(
            "role = \"agent\"\napi_port = {api_port}\nport = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let base = format!("http://127.0.0.1:{api_port}");
    let token = std::fs::read_to_string(node.config.parent().unwrap().join("api.token")).unwrap();
    let auth = format!("Bearer {}", token.trim());
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let put = |list: serde_json::Value| {
        http.put(&format!("{base}/api/v1/self/disks"))
            .header("Authorization", &auth)
            .send_json(serde_json::json!({ "ignored": list }))
            .unwrap()
            .status()
    };
    let get = || -> serde_json::Value {
        let mut r = http
            .get(&format!("{base}/api/v1/self/disks"))
            .header("Authorization", &auth)
            .call()
            .unwrap();
        serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap()
    };
    assert!(get()["disks"].as_array().is_some_and(|d| !d.is_empty()));
    assert_eq!(
        put(serde_json::json!(["/Volumes/Backup", "/Volumes/Backup"])),
        202
    );
    assert!(
        std::fs::read_to_string(&node.config)
            .unwrap()
            .contains(r#"ignore_disks = ["/Volumes/Backup"]"#)
    );
    wait_for("the restart to use it", || {
        get()["ignored"] == serde_json::json!(["/Volumes/Backup"])
    });
    assert_eq!(put(serde_json::json!(["bad\nname"])), 400);
    assert_eq!(put(serde_json::json!([""])), 400);
}

/// Two hosts that report to each other (the setup with an always-on server plus a desktop):
/// pairing the second way round must not undo the first.
#[test]
fn two_hosts_can_report_to_each_other() {
    let (port_a, port_b) = (free_port(), free_port());
    let a = start(
        "both-a",
        &format!(
            "role = \"both\"\nname = \"node-a\"\nport = {port_a}\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let b = start(
        "both-b",
        &format!(
            "role = \"both\"\nname = \"node-b\"\nport = {port_b}\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    pair(&a, &b, &format!("127.0.0.1:{port_a}")); // b reports to a
    pair(&b, &a, &format!("127.0.0.1:{port_b}")); // a reports to b

    for (host, other) in [(&a, "node-b"), (&b, "node-a")] {
        wait_for(&format!("{other} online"), || {
            stdout(&host.config, &["machines"])
                .lines()
                .any(|l| l.starts_with(other) && l.contains("online") && l.contains("both"))
        });
        let peers = stdout(&host.config, &["peers"]);
        assert!(
            peers
                .lines()
                .any(|l| l.starts_with(other) && l.contains("host+agent")),
            "{peers}"
        );
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    for (host, other) in [(&a, "node-b"), (&b, "node-a")] {
        assert!(
            stdout(&host.config, &["machines"])
                .lines()
                .any(|l| l.starts_with(other) && l.contains("online")),
            "{other} dropped off"
        );
    }
}

fn online_on(host: &common::Node, name: &str) -> bool {
    stdout(&host.config, &["machines"])
        .lines()
        .any(|l| l.starts_with(name) && l.contains("online"))
}

/// One code joins every co-host (ADR 0012), whichever order things happen in, and a revoke on
/// one co-host removes the machine from all of them.
#[test]
fn one_code_joins_the_whole_fleet() {
    let (port_a, port_b) = (free_port(), free_port());
    let host = |name: &str, port: u16| {
        start(
            name,
            &format!(
                "role = \"both\"\nname = \"{name}\"\nport = {port}\napi_port = {}\ndiscovery = false\n",
                free_port()
            ),
        )
    };
    let agent = |name: &str| {
        start(
            name,
            &format!(
                "role = \"agent\"\nname = \"{name}\"\napi_port = {}\ndiscovery = false\n",
                free_port()
            ),
        )
    };
    let (a, b) = (host("fleet-a", port_a), host("fleet-b", port_b));
    let (x, y) = (agent("fleet-x"), agent("fleet-y"));
    let (addr_a, addr_b) = (format!("127.0.0.1:{port_a}"), format!("127.0.0.1:{port_b}"));

    pair(&a, &x, &addr_a); // x joins a before a and b are co-hosts (your phase 2 setup)
    pair(&a, &b, &addr_a);
    pair(&b, &a, &addr_b); // now a and b are co-hosts
    pair(&b, &y, &addr_b); // y joins b afterwards, with one code

    for (h, m) in [
        (&a, "fleet-x"),
        (&b, "fleet-x"),
        (&a, "fleet-y"),
        (&b, "fleet-y"),
    ] {
        wait_for(&format!("{m} online on {}", h.config.display()), || {
            online_on(h, m)
        });
    }
    assert!(
        stdout(&x.config, &["peers"]).contains("fleet-b"),
        "x learned of b by itself"
    );

    let peers = stdout(&b.config, &["peers"]);
    let x_id = peers
        .lines()
        .find(|l| l.starts_with("fleet-x"))
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap()
        .to_string();
    stdout(&b.config, &["revoke", &x_id]);
    wait_for("x gone from a too", || {
        !stdout(&a.config, &["machines"]).contains("fleet-x")
    });
    std::thread::sleep(std::time::Duration::from_secs(3)); // stale vouches must not bring it back
    assert!(!stdout(&a.config, &["machines"]).contains("fleet-x"));
    assert!(!stdout(&b.config, &["machines"]).contains("fleet-x"));
    assert!(
        online_on(&a, "fleet-y") && online_on(&b, "fleet-y"),
        "y is untouched"
    );
}

/// The full node ID from a lone node's `fleet export`.
fn own_id(node: &common::Node) -> String {
    let text = stdout(&node.config, &["fleet", "export"]);
    text.lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("id = \"")?
                .strip_suffix('"')
                .map(String::from)
        })
        .expect("an id in the export")
}

/// A fleet set up from fleet.toml alone, no codes (ADR 0014): roles and pins from the file,
/// drift shown by `fleet status`, unlisted pairings revoked by `apply --prune`.
#[test]
fn a_fleet_file_sets_up_the_fleet_without_codes() {
    let port = free_port();
    // starts as an agent; the file makes it a host
    let host = start(
        "ff-host",
        &format!(
            "role = \"agent\"\nname = \"ff-host\"\nport = {port}\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let agent = start(
        "ff-agent",
        &format!(
            "role = \"agent\"\nname = \"ff-agent\"\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let file = std::env::temp_dir().join(format!("mm-fleet-toml-{}.toml", std::process::id()));
    std::fs::write(
        &file,
        format!(
            "[[machine]]\nname = \"ff-host\"\nid = \"{}\"\nrole = \"host\"\naddress = \"127.0.0.1:{port}\"\n\n[[machine]]\nname = \"ff-agent\"\nid = \"{}\"\nrole = \"agent\"\n",
            own_id(&host),
            own_id(&agent)
        ),
    )
    .unwrap();
    let file = file.to_str().unwrap();

    assert!(stdout(&host.config, &["fleet", "status", file]).contains("MISSING"));
    assert!(stdout(&host.config, &["fleet", "apply", file]).contains("restarting"));
    wait_for("the host to restart as a host", || {
        mm(&host.config, &["machines"]).status.success()
    });
    stdout(&agent.config, &["fleet", "apply", file]);
    wait_for("the agent online on the host", || {
        online_on(&host, "ff-agent")
    });
    assert!(stdout(&agent.config, &["fleet", "apply", file]).contains("already matches"));
    assert!(!stdout(&host.config, &["fleet", "status", file]).contains("MISSING"));

    // a machine paired by code, but not in the file
    let stray = start(
        "ff-stray",
        &format!(
            "role = \"agent\"\nname = \"ff-stray\"\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    pair(&host, &stray, &format!("127.0.0.1:{port}"));
    wait_for("the stray online", || online_on(&host, "ff-stray"));
    assert!(
        stdout(&host.config, &["fleet", "apply", file]).contains("ff-stray"),
        "reported as not in the file"
    );
    assert!(online_on(&host, "ff-stray"), "left alone without --prune");
    stdout(&host.config, &["fleet", "apply", file, "--prune"]);
    wait_for("the stray revoked", || {
        !stdout(&host.config, &["machines"]).contains("ff-stray")
    });
    assert!(online_on(&host, "ff-agent"));
}

/// The dashboard's files are public; the API isn't. A login link works once (ADR 0011).
#[test]
fn the_dashboard_is_public_and_a_login_link_works_once() {
    let api_port = free_port();
    let node = start(
        "ui-login",
        &format!(
            "role = \"host\"\nport = {}\napi_port = {api_port}\ndiscovery = false\n",
            free_port()
        ),
    );
    let base = format!("http://127.0.0.1:{api_port}");
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let token = std::fs::read_to_string(node.config.parent().unwrap().join("api.token")).unwrap();

    let page = http.get(&format!("{base}/")).call().unwrap();
    assert_eq!(page.status(), 200, "the page itself needs no login");
    assert!(
        page.headers().get("content-security-policy").is_some()
            || page
                .headers()
                .get("content-type")
                .is_some_and(|t| t.to_str().unwrap().contains("html"))
    );
    assert_eq!(
        http.get(&format!("{base}/api/v1/self"))
            .call()
            .unwrap()
            .status(),
        401
    );

    let mut link = http
        .post(&format!("{base}/api/v1/session/link"))
        .header("Authorization", format!("Bearer {}", token.trim()))
        .send_empty()
        .unwrap();
    let code =
        serde_json::from_str::<serde_json::Value>(&link.body_mut().read_to_string().unwrap())
            .unwrap()["code"]
            .as_str()
            .unwrap()
            .to_string();
    let login = |code: &str| {
        http.post(&format!("{base}/api/v1/session"))
            .send_json(serde_json::json!({ "link": code }))
            .unwrap()
    };
    // a session comes back in the body, never as a cookie: browsers would send a cookie for
    // 127.0.0.1 to every port on it
    let session = |mut r: ureq::http::Response<ureq::Body>| {
        assert_eq!(r.status(), 200);
        assert!(r.headers().get("set-cookie").is_none(), "no cookie");
        let v: serde_json::Value =
            serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        format!("Session {}", v["session"].as_str().unwrap())
    };
    let cookie = session(login(&code));
    assert_eq!(
        http.get(&format!("{base}/api/v1/self"))
            .header("Authorization", &cookie)
            .call()
            .unwrap()
            .status(),
        200
    );
    // the config file: only signed requests (the app, the CLI), never a browser session
    for auth in [cookie.clone(), format!("Bearer {}", token.trim())] {
        assert_eq!(
            http.get(&format!("{base}/api/v1/self/config"))
                .header("Authorization", &auth)
                .call()
                .unwrap()
                .status(),
            403
        );
    }
    assert!(stdout(&node.config, &["config"]).contains("role = \"host\""));
    let id = cookie.trim_start_matches("Session ");
    assert_eq!(
        http.get(&format!("{base}/api/v1/self"))
            .header("Cookie", format!("mm_session={id}"))
            .call()
            .unwrap()
            .status(),
        401,
        "a cookie is not a session"
    );
    assert_eq!(login(&code).status(), 401, "a link works once");
    assert_eq!(login("not-a-code").status(), 401);

    // `mm-core dashboard off`: browsers lose the pages and their sessions; the desktop app doesn't
    stdout(&node.config, &["dashboard", "off"]);
    assert!(
        std::fs::read_to_string(&node.config)
            .unwrap()
            .contains("dashboard = false")
    );
    let get = |path: &str, cookie: &str, ua: &str| {
        http.get(&format!("{base}{path}"))
            .header("Authorization", cookie)
            .header("User-Agent", ua)
            .call()
            .unwrap()
            .status()
    };
    assert_eq!(
        get("/api/v1/self", &cookie, "browser"),
        401,
        "browser session ended"
    );
    assert_eq!(get("/", "", "browser"), 403);
    assert_eq!(get("/", "", "Safari MachineMonitorApp/0.1"), 200);
    let new_link = |app: bool| {
        http.post(&format!("{base}/api/v1/session/link"))
            .header("Authorization", format!("Bearer {}", token.trim()))
            .send_json(serde_json::json!({ "app": app }))
            .unwrap()
    };
    assert_eq!(new_link(false).status(), 409, "`mm-core open` refuses");
    assert!(!mm(&node.config, &["open"]).status.success());
    let code = serde_json::from_str::<serde_json::Value>(
        &new_link(true).body_mut().read_to_string().unwrap(),
    )
    .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let app_cookie = session(login(&code));
    assert_eq!(
        get("/api/v1/self", &app_cookie, "MachineMonitorApp/0.1"),
        200
    );
}

/// Remote access: HTTPS with a password, a fixed subset of the API, and off until a password is
/// set.
#[test]
fn remote_access_needs_a_password_and_https() {
    let remote_port = free_port();
    let node = start(
        "remote",
        &format!(
            "role = \"host\"\nport = {}\napi_port = {}\nremote_port = {remote_port}\ndiscovery = false\n",
            free_port(),
            free_port()
        ),
    );
    assert!(stdout(&node.config, &["remote"]).contains("mm-core set-password"));
    assert!(
        !mm(&node.config, &["remote", "on"]).status.success(),
        "no password yet"
    );

    let set = |password: &str| {
        use std::io::Write;
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_mm-core"))
            .args(["set-password", "--config"])
            .arg(&node.config)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(!set("short").status.success(), "too short");
    let out = set("a long enough password");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("fingerprint"));

    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .disable_verification(true) // self-signed, as browsers see it on first visit
                .build(),
        )
        .build()
        .into();
    let base = format!("https://127.0.0.1:{remote_port}");
    wait_for("remote access to listen", || {
        http.get(format!("{base}/")).call().is_ok()
    });
    assert_eq!(http.get(format!("{base}/")).call().unwrap().status(), 200);
    assert_eq!(
        http.get(format!("{base}/api/v1/machines"))
            .call()
            .unwrap()
            .status(),
        401
    );
    let login = |pw: &str| {
        http.post(format!("{base}/api/v1/session"))
            .send_json(serde_json::json!({ "password": pw }))
            .unwrap()
    };
    assert_eq!(login("wrong password!!").status(), 401);
    let mut ok = login("a long enough password");
    assert_eq!(ok.status(), 200);
    assert!(ok.headers().get("set-cookie").is_none(), "no cookie");
    let v: serde_json::Value =
        serde_json::from_str(&ok.body_mut().read_to_string().unwrap()).unwrap();
    let cookie = format!("Session {}", v["session"].as_str().unwrap());
    let get = |path: &str| {
        http.get(format!("{base}{path}"))
            .header("Authorization", &cookie)
            .call()
            .unwrap()
            .status()
    };
    assert_eq!(get("/api/v1/machines"), 200);
    assert_eq!(get("/api/v1/remote"), 404, "settings stay local");
    let put_role = http
        .put(format!("{base}/api/v1/self/role"))
        .header("Authorization", &cookie)
        .send_json(serde_json::json!({ "role": "agent" }))
        .unwrap();
    assert_ne!(put_role.status(), 202, "no settings changes remotely");
    let cross = http
        .get(format!("{base}/api/v1/machines"))
        .header("Authorization", &cookie)
        .header("Origin", "https://evil.example")
        .call()
        .unwrap();
    assert_eq!(cross.status(), 403);

    // too many wrong passwords pause logins
    for _ in 0..5 {
        login("still the wrong one");
    }
    assert_eq!(login("a long enough password").status(), 429);

    stdout(&node.config, &["remote", "off"]);
    wait_for("remote access to stop", || {
        http.get(format!("{base}/")).call().is_err()
    });
}

#[test]
fn any_program_can_send_a_message_but_reading_them_needs_a_login() {
    use std::io::Write;

    let api_port = free_port();
    let node = start(
        "send",
        &format!(
            "role = \"host\"\nport = {}\napi_port = {api_port}\ndiscovery = false\n",
            free_port()
        ),
    );
    let events = format!("http://127.0.0.1:{api_port}/api/v1/events");
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    stdout(
        &node.config,
        &[
            "send",
            "--source",
            "backup",
            "--severity",
            "error",
            "--title",
            "Nightly backup",
            "disk",
            "full",
        ],
    );
    let mut piped = std::process::Command::new(env!("CARGO_BIN_EXE_mm-core"))
        .args(["send", "--source", "rsync", "--config"])
        .arg(&node.config)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    piped
        .stdin
        .take()
        .unwrap()
        .write_all(b"line one\n\nline two\n")
        .unwrap();
    assert!(piped.wait().unwrap().success());

    // a web page can't send: not JSON (no preflight needed) is refused, and so is its Origin
    let form = http
        .post(&events)
        .header("Content-Type", "text/plain")
        .send(r#"{"events":[{"source":"evil","message":"x"}]}"#)
        .unwrap();
    assert_eq!(form.status(), 415);
    let cross = http
        .post(&events)
        .header("Origin", "http://evil.example")
        .send_json(serde_json::json!({ "events": [{ "source": "evil", "message": "x" }] }))
        .unwrap();
    assert_eq!(cross.status(), 403);

    assert_eq!(http.get(&events).call().unwrap().status(), 401);
    let token = std::fs::read_to_string(node.config.parent().unwrap().join("api.token")).unwrap();
    let read = || -> serde_json::Value {
        let mut r = http
            .get(&events)
            .header("Authorization", format!("Bearer {}", token.trim()))
            .call()
            .unwrap();
        serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap()
    };
    wait_for("three stored messages", || {
        read().as_array().unwrap().len() == 3
    });
    let found = read();
    let messages: Vec<&str> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert!(messages.contains(&"disk full") && messages.contains(&"line two"));
    assert!(
        found
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["origin"] == "local")
    );
}

/// ADR 0017: a program that took the API port while mm-core was down is never sent the token,
/// and the CLI doesn't believe what it answers (here, a login code that would run a command).
#[test]
fn the_cli_never_sends_the_token_to_another_program_on_the_port() {
    use std::io::{Read, Write};

    let dir = std::env::temp_dir().join(format!("mm-squat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let squatter = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = squatter.local_addr().unwrap().port();
    let config = dir.join("config.toml");
    std::fs::write(&config, format!("api_port = {port}\n")).unwrap();
    let token = "a".repeat(64);
    std::fs::write(dir.join("api.token"), &token).unwrap();

    let heard = std::thread::spawn(move || {
        let mut all = String::new();
        for stream in squatter.incoming().take(2) {
            let mut stream = stream.unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            all.push_str(&String::from_utf8_lossy(&buf[..n]));
            let body = r#"{"code":"x&calc.exe","expires_in_s":60}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
        all
    });

    for args in [&["machines"][..], &["open"][..]] {
        let out = common::mm(&config, args);
        assert!(!out.status.success(), "{args:?} believed the squatter");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("something other than mm-core"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let heard = heard.join().unwrap();
    assert!(heard.contains("MM-HMAC"), "requests are signed");
    assert!(!heard.contains(&token), "the token itself is never sent");
    let _ = std::fs::remove_dir_all(&dir);
}
