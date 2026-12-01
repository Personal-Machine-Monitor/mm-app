//! End-to-end check of `mm-core dump` (phase 1 acceptance: one cycle as JSON).

use std::process::Command;

#[test]
fn dump_prints_one_described_cycle() {
    let dir = std::env::temp_dir().join(format!("mm-cli-{}", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_mm-core"))
        .args(["dump", "--config"])
        .arg(dir.join("config.toml")) // missing file: defaults
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let described: Vec<&str> = v["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    let samples = v["batch"]["samples"].as_array().unwrap();
    for id in ["cpu.usage", "mem.usage", "system.uptime"] {
        assert!(
            samples.iter().any(|s| s["id"] == id),
            "{id} missing from the cycle"
        );
    }
    for s in samples {
        assert!(
            described.contains(&s["id"].as_str().unwrap()),
            "{} not described",
            s["id"]
        );
    }
}

#[test]
fn unknown_arguments_fail() {
    let out = Command::new(env!("CARGO_BIN_EXE_mm-core"))
        .args(["run", "--nope"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}
