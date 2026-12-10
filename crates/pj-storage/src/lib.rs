//! Recoverable native file publication, shared `~/.config/print-junk/` shop
//! profile persistence, and lightweight live file-fingerprint watching.
//! Callers run synchronous I/O on a worker, never blocking interactive frames.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::SystemTime,
};

use pj_units::ShopConfig;
use sha2::{Digest, Sha256};

#[cfg(not(target_arch = "wasm32"))]
mod native;

pub const PRINTERS_CONFIG_FILE: &str = "printers.json";

/// Finish and sync a sibling temporary file before atomically replacing the
/// destination. A failing writer leaves the previous destination untouched.
pub fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::atomic_write(path, write)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (path, write);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native file persistence is unavailable in the browser",
        ))
    }
}

/// Atomically write an in-memory byte slice to `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write(path, |file| file.write_all(bytes))
}

/// Stage every output before publishing any.
pub fn publish_batch(
    paths: &[PathBuf],
    write: impl FnMut(usize, &mut File) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::publish_batch(paths, write)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (paths, write);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native file persistence is unavailable in the browser",
        ))
    }
}

/// Shared OS configuration directory (`~/.config/print-junk` on Unix/macOS,
/// `%APPDATA%\print-junk` on Windows, or `$PRINT_JUNK_CONFIG_DIR` override).
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(override_dir) = std::env::var_os("PRINT_JUNK_CONFIG_DIR")
            && !override_dir.is_empty()
        {
            return Some(PathBuf::from(override_dir));
        }
        #[cfg(target_os = "windows")]
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return Some(PathBuf::from(appdata).join("print-junk"));
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("print-junk"));
        }
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("print-junk"))
    }
}

/// Load the suite-wide printer profile & unit configuration from disk,
/// returning clean defaults if absent or unreadable.
pub fn load_shop_config() -> ShopConfig {
    let Some(dir) = config_dir() else {
        return ShopConfig::default();
    };
    let path = dir.join(PRINTERS_CONFIG_FILE);
    let Ok(bytes) = std::fs::read(&path) else {
        return ShopConfig::default();
    };
    let mut cfg: ShopConfig = serde_json::from_slice(&bytes).unwrap_or_default();
    cfg.ensure_non_empty();
    cfg
}

/// Atomically persist the suite-wide printer profile & unit configuration.
pub fn save_shop_config(config: &ShopConfig) -> io::Result<PathBuf> {
    let dir = config_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine user config directory",
        )
    })?;
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(PRINTERS_CONFIG_FILE);
    let json = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    write_atomic(&path, &json)?;
    Ok(path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    sha256: [u8; 32],
}

/// Lightweight, cross-platform file-change detector for live-linked PDFs,
/// Markdown documents, and CSV decks. Checks `(len, mtime)` first and hashes
/// file bytes only when metadata changed so unchanged polls are cheap `stat()`s.
#[derive(Debug, Default, Clone)]
pub struct FileWatchTracker {
    stamps: HashMap<PathBuf, FileStamp>,
}

impl FileWatchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the current on-disk state of `path` as the baseline (no change emitted).
    pub fn record(&mut self, path: &Path) {
        if let Some(stamp) = read_stamp(path) {
            self.stamps.insert(path.to_path_buf(), stamp);
        }
    }

    pub fn clear(&mut self) {
        self.stamps.clear();
    }

    /// Check `paths` against their recorded stamps, updating baselines and
    /// returning only paths whose actual content SHA-256 changed on disk.
    pub fn poll_changed(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        self.stamps.retain(|k, _| paths.contains(k));
        let mut changed = Vec::new();
        for path in paths {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            let modified = meta.modified().ok();
            if let Some(prev) = self.stamps.get(path)
                && prev.len == len
                && prev.modified == modified
            {
                continue;
            }
            let Some(fresh) = read_stamp(path) else {
                continue;
            };
            let content_changed = self
                .stamps
                .get(path)
                .is_some_and(|prev| prev.sha256 != fresh.sha256);
            self.stamps.insert(path.clone(), fresh);
            if content_changed {
                changed.push(path.clone());
            }
        }
        changed
    }
}

fn read_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let sha256: [u8; 32] = Sha256::digest(&bytes).into();
    Some(FileStamp {
        len: bytes.len() as u64,
        modified: meta.modified().ok(),
        sha256,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod storage_tests {
    use super::*;

    #[test]
    fn file_watch_tracker_emits_only_on_real_content_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("linked.pdf");
        write_atomic(&file, b"%PDF-v1").unwrap();

        let mut tracker = FileWatchTracker::new();
        tracker.record(&file);
        assert_eq!(
            tracker.poll_changed(std::slice::from_ref(&file)),
            Vec::<PathBuf>::new()
        );

        // Atomic replacement with new bytes triggers exactly once.
        write_atomic(&file, b"%PDF-v2-updated").unwrap();
        assert_eq!(
            tracker.poll_changed(std::slice::from_ref(&file)),
            vec![file.clone()]
        );
        assert_eq!(
            tracker.poll_changed(std::slice::from_ref(&file)),
            Vec::<PathBuf>::new()
        );
    }
}
