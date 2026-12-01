//! Every value derived from the project name, so a rename is one change (ADR 0001).

pub const NAME: &str = "machine-monitor";
/// Binaries `mm-core`/`mm-ui`, data directory `mm`.
pub const SHORT: &str = "mm";
pub const MDNS_SERVICE: &str = "_mmhost._tcp.local.";
pub const AGENT_PORT: u16 = 47470;
pub const API_PORT: u16 = 47471;
pub const REMOTE_PORT: u16 = 47472; // ADR 0006

/// Reverse-DNS of the project's first GitHub owner, kept after the move to the
/// Personal-Machine-Monitor organisation: installed services are found by it, so changing it would
/// strand them. launchd label and Windows service name: `{SERVICE_QUALIFIER}.{SERVICE_APP}`.
#[cfg_attr(windows, allow(dead_code))] // launchd and systemd only
pub const SERVICE_QUALIFIER: &str = "io.github.atchett";
/// systemd unit `mm-core.service`.
#[cfg_attr(windows, allow(dead_code))]
pub const SERVICE_APP: &str = "mm-core";
#[cfg_attr(not(windows), allow(dead_code))] // the Windows service name
pub const SERVICE_ID: &str = "io.github.atchett.mm-core";
