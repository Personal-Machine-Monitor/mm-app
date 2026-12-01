//! Running real mm-core processes for the process-level tests (fleet.rs, bench.rs).
#![allow(dead_code)] // each test file uses a different subset

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_mm-core");

/// A running `mm-core run`, killed even if the test panics.
pub struct Node {
    pub child: Child,
    pub config: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Starts a node with `settings` as its config.toml and waits for its API.
pub fn start(name: &str, settings: &str) -> Node {
    let dir = std::env::temp_dir().join(format!("mm-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.toml");
    std::fs::write(&config, settings).unwrap();
    let child = Command::new(BIN)
        .arg("run")
        .arg("--config")
        .arg(&config)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let node = Node { child, config };
    wait_for(&format!("{name}'s API"), || {
        mm(&node.config, &["peers"]).status.success()
    });
    node
}

pub fn mm(config: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .arg("--config")
        .arg(config)
        .output()
        .unwrap()
}

pub fn stdout(config: &Path, args: &[&str]) -> String {
    let out = mm(config, args);
    assert!(
        out.status.success(),
        "mm-core {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

pub fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Opens a pairing window on `host` and pairs `agent` with it at `addr`.
pub fn pair(host: &Node, agent: &Node, addr: &str) {
    let printed = stdout(&host.config, &["pairing", "code"]);
    let code = printed
        .split_whitespace()
        .find(|w| w.len() == 6 && w.bytes().all(|b| b.is_ascii_digit()))
        .expect("a 6-digit code");
    stdout(&agent.config, &["pair", addr, code]);
}
