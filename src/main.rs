//! The System Manager: a runtime for the operations in `ops`, as a terminal or window interface.

mod cli;
mod connector;
mod data;
mod i18n;
mod integration;
mod log;
mod ops;
mod paths;
mod process;
mod run;
mod settings;
mod state;
mod term;
mod theme;
mod ui;
mod window;

/// What the build hands in as `SM_VERSION`, as the Makefile and the package do, else no
/// release.
fn version() -> &'static str {
    match option_env!("SM_VERSION") {
        Some(version) if !version.is_empty() => version,
        _ => "0.0.0-dev",
    }
}

fn main() -> std::process::ExitCode {
    cli::main()
}
