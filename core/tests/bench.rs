//! Resource budgets (brief: Requirements, non-functional) for a real host + agent pair:
//! an idle phase, then a live phase while `mm-core watch` keeps the agent live. The agent
//! reaches the host through a counting TCP relay, so bytes on the wire are measured exactly.
//!
//! `cargo test --release --test bench -- --ignored --nocapture`
//! MM_BENCH_SECS sets each phase's length (default 300 s, so 10 minutes in all).

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::{BIN, Node, free_port, pair, start, stdout, wait_for};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const MB: u64 = 1024 * 1024;

struct Budget {
    rss: u64,
    cpu_pct: f64,
    bytes_per_s: f64,
}

const IDLE: Budget = Budget {
    rss: 15 * MB,
    cpu_pct: 0.2,
    bytes_per_s: 1024.0,
};
const LIVE: Budget = Budget {
    rss: 20 * MB,
    cpu_pct: 1.0,
    bytes_per_s: 5.0 * 1024.0,
};
const HOST_RSS: u64 = 40 * MB;

#[test]
#[ignore = "takes 10 minutes; run by hand or the nightly workflow"]
fn agent_and_host_within_budget() {
    let secs: u64 = std::env::var("MM_BENCH_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    let host_port = free_port();
    let host = start(
        "bench-host",
        &format!(
            "role = \"host\"\nname = \"bench-host\"\nport = {host_port}\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let agent = start(
        "bench-agent",
        &format!(
            "role = \"agent\"\nname = \"bench-agent\"\napi_port = {}\ndiscovery = false\n",
            free_port()
        ),
    );
    let (relay_port, wire) = relay(host_port);
    pair(&host, &agent, &format!("127.0.0.1:{relay_port}"));
    wait_for("the agent online", || {
        stdout(&host.config, &["machines"])
            .lines()
            .any(|l| l.starts_with("bench-agent") && l.contains("online"))
    });

    let mut sys = System::new().unwrap();
    let idle = measure(&mut sys, &agent, &host, &wire, secs);
    let mut watcher = Command::new(BIN)
        .args(["watch", "bench-agent", "--config"])
        .arg(&host.config)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(3)); // let live mode start
    let live = measure(&mut sys, &agent, &host, &wire, secs);
    let _ = watcher.kill();
    let _ = watcher.wait();

    let row = |phase: &str, m: &Measured, b: &Budget| {
        println!(
            "| agent {phase} | {secs} s | RSS {:.1} MB (≤ {}) | CPU {:.3} % (≤ {}) | wire {:.0} B/s (≤ {:.0}) | host RSS {:.1} MB (≤ {}) |",
            m.rss as f64 / MB as f64,
            b.rss / MB,
            m.cpu_pct,
            b.cpu_pct,
            m.bytes_per_s,
            b.bytes_per_s,
            m.host_rss as f64 / MB as f64,
            HOST_RSS / MB
        )
    };
    row("idle", &idle, &IDLE);
    row("live", &live, &LIVE);
    for (phase, m, b) in [("idle", &idle, &IDLE), ("live", &live, &LIVE)] {
        assert!(m.rss <= b.rss, "{phase}: agent RSS over budget");
        assert!(m.cpu_pct <= b.cpu_pct, "{phase}: agent CPU over budget");
        assert!(
            m.bytes_per_s <= b.bytes_per_s,
            "{phase}: agent network over budget"
        );
        assert!(m.host_rss <= HOST_RSS, "{phase}: host RSS over budget");
    }
    assert!(
        live.bytes_per_s > idle.bytes_per_s,
        "live mode never started"
    );
}

struct Measured {
    rss: u64,
    cpu_pct: f64,
    bytes_per_s: f64,
    host_rss: u64,
}

fn measure(sys: &mut System, agent: &Node, host: &Node, wire: &AtomicU64, secs: u64) -> Measured {
    let (a, h) = (
        Pid::from_u32(agent.child.id()),
        Pid::from_u32(host.child.id()),
    );
    let kind = ProcessRefreshKind::nothing().with_memory().with_cpu();
    let sample = |sys: &mut System| {
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[a, h]), true, kind);
        let p = sys.process(a).expect("agent exited");
        (
            p.memory(),
            p.accumulated_cpu_time(),
            sys.process(h).expect("host exited").memory(),
        )
    };
    let (_, cpu0, _) = sample(sys);
    let bytes0 = wire.load(Ordering::Relaxed);
    let start = Instant::now();
    let (mut rss, mut host_rss, mut cpu1) = (0, 0, cpu0);
    while start.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(5));
        let (r, c, hr) = sample(sys);
        (rss, host_rss, cpu1) = (rss.max(r), host_rss.max(hr), c);
    }
    let wall_ms = start.elapsed().as_millis() as f64;
    Measured {
        rss,
        cpu_pct: (cpu1 - cpu0) as f64 / wall_ms * 100.0,
        bytes_per_s: (wire.load(Ordering::Relaxed) - bytes0) as f64 * 1000.0 / wall_ms,
        host_rss,
    }
}

/// A TCP relay to `127.0.0.1:target` counting bytes in both directions (TLS passes through).
fn relay(target: u16) -> (u16, Arc<AtomicU64>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicU64::new(0));
    let total = count.clone();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let Ok(upstream) = TcpStream::connect(("127.0.0.1", target)) else {
                continue;
            };
            for (mut from, mut to) in [
                (client.try_clone().unwrap(), upstream.try_clone().unwrap()),
                (upstream, client),
            ] {
                let total = total.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16 * 1024];
                    while let Ok(n) = from.read(&mut buf) {
                        if n == 0 || to.write_all(&buf[..n]).is_err() {
                            break;
                        }
                        total.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
    (port, count)
}
