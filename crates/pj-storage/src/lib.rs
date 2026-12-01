//! Recoverable native file publication shared by projects and PDF exports.
//! Callers run this synchronous I/O on a worker, never on the GUI thread.

use std::{
    fs::File,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

#[cfg(not(target_arch = "wasm32"))]
mod native;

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

/// Stage every output before publishing any. On promotion failure restore
/// earlier destinations where possible; errors explicitly list unrecovered
/// paths. This is rollback-capable, not a cross-file atomic transaction.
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
