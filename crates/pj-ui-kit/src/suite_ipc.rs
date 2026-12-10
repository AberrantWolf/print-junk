//! Connected-but-separate suite discovery, sandbox-friendly local handoff
//! ("Open in Impose →"), and `~/.local/bin` command-line symlink installation.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HANDOFF_DIR: &str = "handoff";
const IMPOSE_HEARTBEAT_FILE: &str = "pj-impose.heartbeat";
const HEARTBEAT_TTL_SECS: u64 = 5;

fn now_epoch_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis()
}

fn handoff_dir() -> Option<PathBuf> {
    pj_storage::config_dir().map(|dir| dir.join(HANDOFF_DIR))
}

/// Locate a sibling Print Junk executable (`pj-impose`, `pj-typeset`, `pj-cards`)
/// next to `current_exe()`, inside sibling macOS `.app` bundles, or on `$PATH`.
pub fn find_sibling_tool(bin_name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_owned()
    };

    if let Ok(current) = std::env::current_exe() {
        // 1. Same directory (cargo target/release, ~/.local/bin, Windows install folder)
        if let Some(dir) = current.parent() {
            let direct = dir.join(&exe_name);
            if direct.is_file() {
                return Some(direct);
            }

            // 2. Sibling macOS `.app` bundle: `<Parent>/<App Name>.app/Contents/MacOS/<bin>`
            if let Some(app_name) = macos_bundle_name_for(bin_name)
                && let Some(apps_dir) = dir.parent().and_then(Path::parent).and_then(Path::parent)
            {
                let bundled = apps_dir
                    .join(format!("{app_name}.app"))
                    .join("Contents")
                    .join("MacOS")
                    .join(bin_name);
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
        }
    }

    // 3. Standard macOS `/Applications` or `~/Applications`
    #[cfg(target_os = "macos")]
    if let Some(app_name) = macos_bundle_name_for(bin_name) {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        for root in roots {
            let candidate = root
                .join(format!("{app_name}.app"))
                .join("Contents")
                .join("MacOS")
                .join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // 4. Search `$PATH`
    if let Some(path_var) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path_var) {
            let candidate = entry.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

fn macos_bundle_name_for(bin_name: &str) -> Option<&'static str> {
    match bin_name {
        "pj-impose" => Some("Print Junk Impose"),
        "pj-typeset" => Some("Print Junk Typeset"),
        "pj-cards" => Some("Print Junk Cards"),
        _ => None,
    }
}

/// Owned by a running `pj-impose` GUI window. Refreshes a lightweight timestamp
/// heartbeat and drains incoming `"Open in Impose →"` file tickets without
/// opening network sockets or triggering OS firewall prompts.
pub struct ImposeHandoffReceiver {
    last_heartbeat: std::time::Instant,
}

impl Default for ImposeHandoffReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl ImposeHandoffReceiver {
    pub fn new() -> Self {
        let receiver = Self {
            last_heartbeat: std::time::Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(std::time::Instant::now),
        };
        Self::write_heartbeat();
        receiver
    }

    pub fn poll_incoming_pdfs(&mut self) -> Vec<PathBuf> {
        if self.last_heartbeat.elapsed() >= Duration::from_secs(2) {
            Self::write_heartbeat();
            self.last_heartbeat = std::time::Instant::now();
        }
        let Some(dir) = handoff_dir() else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut tickets: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "imposepath")
            })
            .collect();
        tickets.sort();

        let mut received = Vec::new();
        for ticket in tickets {
            if let Ok(content) = std::fs::read_to_string(&ticket) {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    received.push(PathBuf::from(trimmed));
                }
            }
            let _ = std::fs::remove_file(&ticket);
        }
        received
    }

    fn write_heartbeat() {
        if let Some(dir) = handoff_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let stamp = now_epoch_millis().to_string();
            let _ = pj_storage::write_atomic(&dir.join(IMPOSE_HEARTBEAT_FILE), stamp.as_bytes());
        }
    }
}

impl Drop for ImposeHandoffReceiver {
    fn drop(&mut self) {
        if let Some(dir) = handoff_dir() {
            let _ = std::fs::remove_file(dir.join(IMPOSE_HEARTBEAT_FILE));
        }
    }
}

fn live_impose_instance_exists() -> bool {
    let Some(dir) = handoff_dir() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(dir.join(IMPOSE_HEARTBEAT_FILE)) else {
        return false;
    };
    let Ok(stamp_ms) = text.trim().parse::<u128>() else {
        return false;
    };
    let now_ms = now_epoch_millis();
    now_ms.saturating_sub(stamp_ms) <= u128::from(HEARTBEAT_TTL_SECS) * 1000
}

/// Hand `pdf_path` to an already-open `pj-impose` window if one is running, or
/// launch `pj-impose <pdf_path>` directly.
pub fn open_in_impose(pdf_path: &Path) -> io::Result<()> {
    let canonical = std::fs::canonicalize(pdf_path).unwrap_or_else(|_| pdf_path.to_path_buf());
    if live_impose_instance_exists()
        && let Some(dir) = handoff_dir()
    {
        std::fs::create_dir_all(&dir)?;
        let ticket = dir.join(format!(
            "open-{}-{}.imposepath",
            now_epoch_millis(),
            std::process::id()
        ));
        pj_storage::write_atomic(&ticket, canonical.to_string_lossy().as_bytes())?;
        return Ok(());
    }

    let Some(impose_bin) = find_sibling_tool("pj-impose") else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Could not find `pj-impose` next to this app, in /Applications, or on $PATH.",
        ));
    };

    Command::new(impose_bin).arg(&canonical).spawn()?;
    Ok(())
}

/// Symlink installed `pj-impose`, `pj-typeset`, and `pj-cards` binaries into
/// `~/.local/bin` on macOS/Linux so terminal pipes (`pj-typeset ... | pj-impose`)
/// work out of the box from `.app` bundles.
pub fn install_cli_symlinks() -> io::Result<(PathBuf, Vec<String>, bool)> {
    #[cfg(unix)]
    {
        let home = std::env::var_os("HOME").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "HOME environment variable is not set",
            )
        })?;
        let target_dir = PathBuf::from(home).join(".local").join("bin");
        std::fs::create_dir_all(&target_dir)?;

        let mut linked = Vec::new();
        for tool in ["pj-impose", "pj-typeset", "pj-cards"] {
            if let Some(bin_path) = find_sibling_tool(tool) {
                let link_path = target_dir.join(tool);
                if link_path.exists() || link_path.symlink_metadata().is_ok() {
                    std::fs::remove_file(&link_path)?;
                }
                std::os::unix::fs::symlink(&bin_path, &link_path)?;
                linked.push(tool.to_owned());
            }
        }

        let on_path = std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|entry| entry == target_dir));
        Ok((target_dir, linked, on_path))
    }
    #[cfg(not(unix))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "CLI symlinks are only needed on macOS and Linux; Windows installers add shims directly.",
        ))
    }
}
