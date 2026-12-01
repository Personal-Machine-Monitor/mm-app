// The dashboard (ui/dist) is embedded in release builds, but cargo doesn't watch those files on
// its own: without this, a rebuilt dashboard could ship the previous one.
//
// MM_VERSION is this build's version (scripts/version.sh): the Cargo version, plus "+dev" when
// built from uncommitted changes; the plain Cargo version where the script can't run (no sh).
fn main() {
    println!("cargo:rerun-if-changed=../ui/dist");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/index");
    println!("cargo:rerun-if-changed=src");
    let version = std::process::Command::new("sh")
        .arg("../scripts/version.sh")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap());
    println!("cargo:rustc-env=MM_VERSION={version}");

    // Windows: link Microsoft's C runtime (vcruntime) into mm-core.exe. Otherwise it needs
    // VCRUNTIME140.dll from the Visual C++ Redistributable, and where that isn't installed it exits
    // silently at start. The universal CRT (ucrt) stays a DLL: it's part of Windows 10 and later.
    // The same switches the desktop app gets from tauri-build; not `+crt-static` in a
    // .cargo/config.toml, which reaches the app's build too and clashes with these.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for arg in [
            "/NODEFAULTLIB:libvcruntimed.lib",
            "/NODEFAULTLIB:vcruntime.lib",
            "/NODEFAULTLIB:vcruntimed.lib",
            "/NODEFAULTLIB:libcmtd.lib",
            "/NODEFAULTLIB:msvcrt.lib",
            "/NODEFAULTLIB:msvcrtd.lib",
            "/NODEFAULTLIB:libucrt.lib",
            "/NODEFAULTLIB:libucrtd.lib",
            "/DEFAULTLIB:libcmt.lib",
            "/DEFAULTLIB:libvcruntime.lib",
            "/DEFAULTLIB:ucrt.lib",
            // Microsoft's libraries point at debug files (.pdb) that aren't shipped: harmless noise.
            "/IGNORE:4099",
        ] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
    }
}
