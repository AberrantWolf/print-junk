#![cfg_attr(
    all(not(debug_assertions), feature = "gui"),
    windows_subsystem = "windows"
)]

mod cli;
#[cfg(feature = "gui")]
mod gui;

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "gui")]
    {
        match pj_ui_kit::classify_invocation(std::env::args_os(), &["calibrate", "inspect", "help"])
        {
            pj_ui_kit::InvocationMode::Gui { inputs } => gui::run(inputs),
            pj_ui_kit::InvocationMode::Cli { args } => cli::run(args),
        }
    }

    #[cfg(not(feature = "gui"))]
    {
        cli::run(std::env::args_os())
    }
}
