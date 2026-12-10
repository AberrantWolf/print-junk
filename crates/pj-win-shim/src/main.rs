//! Console-subsystem pass-through shim for Windows dual-mode binaries.
//!
//! On Windows, release GUI executables (`pj-impose.exe`, `pj-typeset.exe`,
//! `pj-cards.exe`) use `windows_subsystem = "windows"` so double-clicking in
//! Explorer never flashes a console window. Packaging this tiny `std`-only
//! console binary alongside each tool as `pj-impose.com`, `pj-typeset.com`, and
//! `pj-cards.com` (resolved ahead of `.exe` by Windows `PATHEXT`) forwards
//! terminal invocations with inherited `stdin`/`stdout`/`stderr` handles and
//! `--cli` so Unix-style piping works identically in `PowerShell` and `cmd.exe`.

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(cur) => cur.with_extension("exe"),
        Err(err) => {
            eprintln!("pj-win-shim: failed to locate current executable: {err}");
            return ExitCode::from(1);
        }
    };

    let status = Command::new(&exe)
        .arg("--cli")
        .args(std::env::args_os().skip(1))
        .status();

    match status {
        Ok(st) => {
            let code = st
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(u8::from(!st.success()));
            ExitCode::from(code)
        }
        Err(err) => {
            eprintln!("pj-win-shim: failed to launch {}: {err}", exe.display());
            ExitCode::from(1)
        }
    }
}
