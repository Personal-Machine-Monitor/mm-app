// Linux services log to journald, so the rotating file is only used on macOS and Windows.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use tracing_subscriber::filter::LevelFilter;

const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// The live file plus `.1` and `.2`.
const FILES: u32 = 3;

/// `MM_LOG=debug` etc.; info by default.
fn level() -> LevelFilter {
    std::env::var("MM_LOG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(LevelFilter::INFO)
}

pub fn init_stderr() {
    tracing_subscriber::fmt()
        .with_max_level(level())
        .with_writer(io::stderr)
        .init();
}

/// systemd sends stderr to journald.
#[cfg(target_os = "linux")]
pub fn init_service(_paths: &crate::config::Paths) {
    tracing_subscriber::fmt()
        .with_max_level(level())
        .with_ansi(false)
        .with_writer(io::stderr)
        .init();
}

#[cfg(not(target_os = "linux"))]
pub fn init_service(paths: &crate::config::Paths) {
    match RotatingFile::open(paths.log_dir().join("mm-core.log"), MAX_BYTES, FILES) {
        Ok(file) => tracing_subscriber::fmt()
            .with_max_level(level())
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .init(),
        Err(e) => {
            init_stderr();
            tracing::warn!("file logging unavailable, using stderr: {e}");
        }
    }
}

/// Size-based rotation: `mm-core.log`, `.1`, `.2`… (tracing-appender only rotates by time).
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    files: u32,
}

impl RotatingFile {
    pub fn open(path: PathBuf, max_bytes: u64, files: u32) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            size,
            max_bytes,
            files,
        })
    }

    fn numbered(&self, n: u32) -> PathBuf {
        let mut p = self.path.clone().into_os_string();
        p.push(format!(".{n}"));
        p.into()
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Renaming over an existing file and renaming an open file both work on Windows too.
        for n in (1..self.files - 1).rev() {
            let _ = fs::rename(self.numbered(n), self.numbered(n + 1));
        }
        fs::rename(&self.path, self.numbered(1))?;
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.size > 0 && self.size + buf.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        let n = self.file.write(buf)?;
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_by_size_and_keeps_n_files() {
        let dir = std::env::temp_dir().join(format!("mm-rotate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("t.log");
        let mut f = RotatingFile::open(path.clone(), 100, 3).unwrap();
        for _ in 0..20 {
            f.write_all(&[b'x'; 30]).unwrap();
        }
        let names: Vec<_> = ["t.log", "t.log.1", "t.log.2", "t.log.3"]
            .iter()
            .map(|n| dir.join(n))
            .collect();
        for p in &names[..3] {
            let len = fs::metadata(p).unwrap().len();
            assert!(len > 0 && len <= 100, "{} is {len} bytes", p.display());
        }
        assert!(!names[3].exists(), "kept more than 3 files");
        fs::remove_dir_all(&dir).unwrap();
    }
}
