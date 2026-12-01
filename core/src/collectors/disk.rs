use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::time::{Duration, Instant};

use anyhow::Result;
use sysinfo::{DiskRefreshKind, Disks};

use super::pct;
use crate::collect::{Collector, Kind, MetricDesc, Sample};

/// Free space costs about 15 ms per refresh on macOS; I/O counters well under 1 ms. I/O follows the
/// collection interval (1 s when live); space and the disk list refresh at most this often.
/// The list is refreshed without space: listed with space, sysinfo asks every mount (VM, Preboot,
/// snapshots) for its free space before dropping the hidden ones, and on macOS each of those asks
/// logs CacheDelete and FileIDMap errors. Space is then read for the listed disks only.
///
/// Space is read from a new list each time. On macOS a volume's free space is cached in the object
/// sysinfo keeps for it, so a kept list reports the free space at startup forever. Free space is
/// macOS's "available for important use", Finder's figure, which counts purgeable space as free.
const SPACE_REFRESH: Duration = Duration::from_secs(30);

pub struct Disk {
    disks: Result<Disks, String>,
    /// (total, available) by mount point, from the last space refresh
    space: HashMap<OsString, (u64, u64)>,
    space_refreshed: Option<Instant>,
    /// Mount points not to report (config `ignore_disks`).
    ignore: Vec<String>,
}

impl Disk {
    pub fn new(ignore: Vec<String>) -> Self {
        Self {
            disks: Disks::new().map_err(|e| e.to_string()),
            space: HashMap::new(),
            space_refreshed: None,
            ignore,
        }
    }
}

/// A disk this machine would report, for Settings → This machine → Disks.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct Volume {
    /// Where it's mounted: what `ignore_disks` lists.
    pub mount: String,
    /// Bytes.
    pub total: u64,
    pub used: u64,
}

/// The disks this machine would report, ignored ones included. Blocking (about 15 ms on macOS).
pub fn volumes() -> Vec<Volume> {
    let Ok(mut disks) = Disks::new() else {
        return vec![];
    };
    disks.refresh_specifics(true, DiskRefreshKind::nothing());
    let mut seen = HashSet::new();
    let mut out = vec![];
    for d in disks.iter_mut() {
        d.refresh_specifics(DiskRefreshKind::nothing().with_storage());
        let (total, available) = (d.total_space(), d.available_space());
        if wanted(d, total, &mut seen) {
            out.push(Volume {
                mount: d.mount_point().to_string_lossy().into_owned(),
                total,
                used: total.saturating_sub(available),
            });
        }
    }
    out
}

impl Collector for Disk {
    fn name(&self) -> &str {
        "disk"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        vec![
            MetricDesc::new("disk.used", "Disk used", "By", Kind::Gauge, "storage")
                .labels(&["mount"])
                .help("Space taken on each disk or volume, by where it's mounted."),
            MetricDesc::new("disk.total", "Disk size", "By", Kind::Gauge, "storage")
                .labels(&["mount"])
                .help("The capacity of each disk or volume."),
            MetricDesc::new("disk.usage", "Disk usage", "%", Kind::Gauge, "storage")
                .labels(&["mount"])
                .range(0.0, 100.0)
                .levels(85.0, 95.0)
                .help("How full each disk is. A nearly full disk slows updates and can stop programs from saving. On macOS, space the system frees by itself when needed (purgeable) counts as free, as in Finder."),
            MetricDesc::new("disk.io.bytes", "Disk I/O", "By", Kind::Counter, "storage")
                .labels(&["mount", "direction"])
                .help("Data read from and written to each disk, per second."),
        ]
    }

    fn default_interval(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn supported(&self) -> Result<(), String> {
        self.disks.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> Result<()> {
        let disks = self.disks.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        if self
            .space_refreshed
            .is_none_or(|t| t.elapsed() >= SPACE_REFRESH)
        {
            disks.refresh_specifics(true, DiskRefreshKind::nothing()); // mounts that came or went
            let mut fresh = Disks::new().map_err(|e| anyhow::anyhow!("{e}"))?;
            fresh.refresh_specifics(true, DiskRefreshKind::nothing());
            self.space = fresh
                .iter_mut()
                .map(|d| {
                    d.refresh_specifics(DiskRefreshKind::nothing().with_storage());
                    let space = (d.total_space(), d.available_space());
                    (d.mount_point().as_os_str().to_owned(), space)
                })
                .collect();
            self.space_refreshed = Some(Instant::now());
        }
        for d in disks.iter_mut() {
            d.refresh_specifics(DiskRefreshKind::nothing().with_io_usage());
        }
        let mut seen = HashSet::new();
        for d in disks.iter() {
            let Some(&(total, available)) = self.space.get(d.mount_point().as_os_str()) else {
                continue; // mounted since the last space refresh
            };
            let mount = d.mount_point().to_string_lossy();
            if !wanted(d, total, &mut seen) || self.ignore.iter().any(|m| *m == mount) {
                continue;
            }
            let used = total.saturating_sub(available);
            let io = d.usage();
            emit(Sample::new("disk.used", used as f64).label("mount", mount.as_ref()));
            emit(Sample::new("disk.total", total as f64).label("mount", mount.as_ref()));
            emit(Sample::new("disk.usage", pct(used, total)).label("mount", mount.as_ref()));
            emit(
                Sample::new("disk.io.bytes", io.total_read_bytes as f64)
                    .label("mount", mount.as_ref())
                    .label("direction", "read"),
            );
            emit(
                Sample::new("disk.io.bytes", io.total_written_bytes as f64)
                    .label("mount", mount.as_ref())
                    .label("direction", "write"),
            );
        }
        Ok(())
    }
}

fn wanted(d: &sysinfo::Disk, total: u64, seen: &mut HashSet<(OsString, u64)>) -> bool {
    let root = d.mount_point() == std::path::Path::new("/");
    keep(
        d.file_system(),
        d.name(),
        d.is_read_only() && !root,
        total,
        seen,
    )
}

/// Network shares (their space is another machine's), so that machine reports them.
const NETWORK_FS: [&str; 9] = [
    "smbfs",
    "cifs",
    "smb3",
    "nfs",
    "nfs4",
    "afpfs",
    "webdav",
    "fuse.sshfs",
    "9p",
];

/// The volumes worth watching: ones this machine can fill. Skipped:
/// - read-only ones (an installer disk image, a CD), which are always "full";
///   the caller keeps `/`, which macOS mounts read-only though its data volume isn't;
/// - snap packages' squashfs loop mounts (read-only too, but not always marked so);
/// - network shares;
/// - a second mount of one device (macOS APFS system and data volumes, Linux bind mounts), which
///   is reported once, under its first mount.
fn keep(
    fs: &OsStr,
    device: &OsStr,
    read_only: bool,
    total: u64,
    seen: &mut HashSet<(OsString, u64)>,
) -> bool {
    let fs = fs.to_string_lossy().to_lowercase();
    total > 0
        && !read_only
        && fs != "squashfs"
        && !NETWORK_FS.contains(&fs.as_str())
        && seen.insert((device.to_owned(), total))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsStr;

    use super::keep;

    /// Writes 1 GB to the temp folder, so run by hand: cargo test -p mm-core space_follows -- --ignored
    #[test]
    #[ignore]
    fn space_follows_changes() {
        use crate::collect::Collector;
        let used = |c: &mut super::Disk| {
            c.space_refreshed = None;
            let mut v = None;
            c.collect(&mut |s| {
                if s.id == "disk.used" && v.is_none() {
                    v = Some(s.value);
                }
            })
            .unwrap();
            v.unwrap()
        };
        let mut c = super::Disk::new(vec![]);
        let before = used(&mut c);
        let f = std::env::temp_dir().join("mm-space-test.bin");
        std::fs::write(&f, vec![1u8; 1_000_000_000]).unwrap();
        let after = used(&mut c);
        std::fs::remove_file(&f).unwrap();
        assert!(after - before > 5e8, "used went from {before} to {after}");
    }

    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::Disk::new(vec![]));
    }

    #[test]
    fn ignored_disks_are_not_reported() {
        use crate::collect::Collector;
        let mounts = |ignore: Vec<String>| {
            let mut c = super::Disk::new(ignore);
            let mut seen = HashSet::new();
            c.collect(&mut |s| {
                if let Some(m) = s.labels.get("mount") {
                    seen.insert(m.clone());
                }
            })
            .unwrap();
            seen
        };
        let all = mounts(vec![]);
        let first = all.iter().next().expect("this machine has a disk").clone();
        let rest = mounts(vec![first.clone()]);
        assert!(!rest.contains(&first), "{first} is ignored");
        assert_eq!(rest.len(), all.len() - 1);
        assert_eq!(super::volumes().len(), all.len(), "Settings still lists it");
    }

    #[test]
    fn duplicate_read_only_network_and_pseudo_volumes_are_skipped() {
        let mut seen = HashSet::new();
        let os = OsStr::new;
        // as listed on an Apple Silicon Mac: "/" then "/System/Volumes/Data" in the same container
        assert!(keep(os("apfs"), os("Macintosh HD"), false, 994, &mut seen));
        assert!(!keep(os("apfs"), os("Macintosh HD"), false, 994, &mut seen));
        assert!(keep(os("apfs"), os("Backup"), false, 8000, &mut seen));
        assert!(
            keep(os("hfs"), os("Seagate Hub"), false, 8001, &mut seen),
            "external drives stay"
        );
        assert!(
            !keep(os("hfs"), os("Install Something"), true, 1, &mut seen),
            "a mounted installer"
        );
        assert!(!keep(
            os("smbfs"),
            os("//you@server/share"),
            false,
            4000,
            &mut seen
        ));
        assert!(!keep(os("NFS"), os("server:/data"), false, 4000, &mut seen));
        assert!(!keep(
            os("squashfs"),
            os("/dev/loop3"),
            false,
            50,
            &mut seen
        ));
        assert!(!keep(os("ext4"), os("/dev/sdb1"), false, 0, &mut seen));
    }
}
