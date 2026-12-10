//! Dual-mode (`CLI + GUI`) startup classification shared by `pj-impose`,
//! `pj-typeset`, and `pj-cards`.
//!
//! Rules:
//! - Zero arguments (or positional file paths / URLs / `arXiv:...` tokens only)
//!   with no CLI flags and no shell pipe/redirection launches the **GUI**
//!   directly onto the tool's workbench with those inputs pre-loaded.
//! - Any CLI flag (`-o`, `--output`, `--help`, `--version`, `--cli`, etc.),
//!   known CLI subcommand (`calibrate`, `preflight`, `inspect`, `help`),
//!   explicit `-` stdin token, or redirected/piped shell `stdin`/`stdout` runs
//!   pure headless **CLI** without initializing `eframe` or opening a window.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvocationMode {
    /// Launch the interactive desktop GUI, optionally opening positional inputs.
    Gui { inputs: Vec<String> },
    /// Execute headless CLI via `clap` using the cleaned argument vector
    /// (`argv[0]` preserved, internal `--cli` marker stripped).
    Cli { args: Vec<OsString> },
}

#[derive(Debug, Clone, Copy)]
pub struct StreamRedirection {
    pub stdin_piped_or_file: bool,
    pub stdout_piped_or_file: bool,
}

impl StreamRedirection {
    pub fn detect() -> Self {
        Self {
            stdin_piped_or_file: fd_is_pipe_or_regular_file(0),
            stdout_piped_or_file: fd_is_pipe_or_regular_file(1),
        }
    }
}

/// Detect whether standard input (`0`) or standard output (`1`) is attached to
/// an actual shell pipe (FIFO) or redirected regular file, as opposed to an
/// interactive TTY or a GUI launcher's `/dev/null` character device.
fn fd_is_pipe_or_regular_file(fd: u8) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        let path = if fd == 0 { "/dev/stdin" } else { "/dev/stdout" };
        if let Ok(meta) = std::fs::metadata(path) {
            let ft = meta.file_type();
            return ft.is_fifo() || ft.is_file();
        }
        false
    }
    #[cfg(not(unix))]
    {
        use std::io::IsTerminal as _;
        if fd == 0 {
            !std::io::stdin().is_terminal()
        } else {
            !std::io::stdout().is_terminal()
        }
    }
}

/// Remove macOS Finder's legacy `-psn_0_...` process serial number argument so
/// double-clicking a `.app` bundle never looks like a CLI flag.
pub fn strip_internal_gui_flags(raw_args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    raw_args
        .into_iter()
        .enumerate()
        .filter(|(idx, arg)| {
            *idx == 0 || !arg.to_str().is_some_and(|text| text.starts_with("-psn_"))
        })
        .map(|(_, arg)| arg)
        .collect()
}

/// Classify raw `std::env::args_os()` into `InvocationMode::Gui` vs `InvocationMode::Cli`.
pub fn classify_invocation(
    raw_args: impl IntoIterator<Item = OsString>,
    cli_subcommands: &[&str],
) -> InvocationMode {
    classify_with_streams(raw_args, cli_subcommands, StreamRedirection::detect())
}

pub fn classify_with_streams(
    raw_args: impl IntoIterator<Item = OsString>,
    cli_subcommands: &[&str],
    streams: StreamRedirection,
) -> InvocationMode {
    let cleaned = strip_internal_gui_flags(raw_args);
    let bin = cleaned
        .first()
        .cloned()
        .unwrap_or_else(|| OsString::from("pj"));

    let mut force_cli = false;
    let mut force_gui = false;
    let mut cli_args = vec![bin];
    let mut gui_inputs = Vec::new();

    for (idx, arg) in cleaned.into_iter().skip(1).enumerate() {
        let text = arg.to_string_lossy();
        if text == "--cli" {
            force_cli = true;
            continue;
        }
        if text == "--gui" {
            force_gui = true;
            continue;
        }
        if (idx == 0 && cli_subcommands.iter().any(|sub| *sub == text.as_ref()))
            || text == "-"
            || text.starts_with('-')
        {
            force_cli = true;
        } else {
            gui_inputs.push(text.into_owned());
        }
        cli_args.push(arg);
    }

    if force_gui && !force_cli {
        return InvocationMode::Gui { inputs: gui_inputs };
    }

    // Shell redirection (`pj-typeset a.md | pj-impose > out.pdf`) runs headless CLI.
    // On macOS `.app` bundle launches from Finder/Dock, stdout can occasionally be a
    // log pipe; avoid entering headless CLI when launched from inside `.app/Contents/MacOS/`
    // with zero explicit flags and no piped stdin.
    let inside_macos_app_bundle = std::env::current_exe()
        .ok()
        .as_deref()
        .is_some_and(path_is_inside_app_bundle);

    if force_cli
        || (streams.stdin_piped_or_file && gui_inputs.is_empty())
        || (streams.stdout_piped_or_file && !inside_macos_app_bundle)
    {
        // When stdin is piped with no positional file argument (`cat a.pdf | pj-impose -o out.pdf`
        // or `pj-typeset a.md | pj-impose > out.pdf`), clap commands accept `-` or default stdin.
        InvocationMode::Cli { args: cli_args }
    } else {
        InvocationMode::Gui { inputs: gui_inputs }
    }
}

fn path_is_inside_app_bundle(exe: &std::path::Path) -> bool {
    let text = exe.to_string_lossy();
    text.contains(".app/Contents/MacOS/")
}

pub fn expand_path_inputs(inputs: &[String]) -> Vec<PathBuf> {
    inputs.iter().map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTY: StreamRedirection = StreamRedirection {
        stdin_piped_or_file: false,
        stdout_piped_or_file: false,
    };

    #[test]
    fn zero_args_or_positional_files_open_gui() {
        let mode = classify_with_streams(
            [OsString::from("pj-impose")],
            &["calibrate", "preflight"],
            TTY,
        );
        assert_eq!(mode, InvocationMode::Gui { inputs: vec![] });

        let with_files = classify_with_streams(
            [
                OsString::from("pj-impose"),
                OsString::from("chapter1.pdf"),
                OsString::from("chapter2.pdf"),
            ],
            &["calibrate"],
            TTY,
        );
        assert_eq!(
            with_files,
            InvocationMode::Gui {
                inputs: vec!["chapter1.pdf".into(), "chapter2.pdf".into()]
            }
        );
    }

    #[test]
    fn flags_subcommands_dash_and_pipes_run_headless_cli() {
        let with_output = classify_with_streams(
            [
                OsString::from("pj-impose"),
                OsString::from("book.pdf"),
                OsString::from("-o"),
                OsString::from("imposed.pdf"),
            ],
            &["calibrate"],
            TTY,
        );
        assert!(matches!(with_output, InvocationMode::Cli { .. }));

        let subcommand = classify_with_streams(
            [OsString::from("pj-impose"), OsString::from("calibrate")],
            &["calibrate"],
            TTY,
        );
        assert!(matches!(subcommand, InvocationMode::Cli { .. }));

        let piped = classify_with_streams(
            [OsString::from("pj-impose")],
            &["calibrate"],
            StreamRedirection {
                stdin_piped_or_file: true,
                stdout_piped_or_file: true,
            },
        );
        assert!(matches!(piped, InvocationMode::Cli { .. }));
    }

    #[test]
    fn macos_finder_psn_flag_is_ignored_and_cli_marker_is_stripped() {
        let finder = classify_with_streams(
            [OsString::from("pj-impose"), OsString::from("-psn_0_123456")],
            &["calibrate"],
            TTY,
        );
        assert_eq!(finder, InvocationMode::Gui { inputs: vec![] });

        let win_shim = classify_with_streams(
            [
                OsString::from("pj-impose"),
                OsString::from("--cli"),
                OsString::from("--help"),
            ],
            &["calibrate"],
            TTY,
        );
        assert_eq!(
            win_shim,
            InvocationMode::Cli {
                args: vec![OsString::from("pj-impose"), OsString::from("--help")]
            }
        );
    }
}
