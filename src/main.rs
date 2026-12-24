//! The System Manager: a runtime for the scripts in `scripts/`, as a terminal or window interface.

mod cli;
mod data;
mod i18n;
mod integration;
mod log;
mod ops;
mod paths;
mod script;
mod settings;
mod state;
mod term;
mod theme;
mod ui;
mod window;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

/// What a release hands in as `SM_VERSION`, else a pre-release of the next patch, as build.rs
/// decides.
fn version() -> &'static str {
    env!("SM_VERSION")
}

fn main() -> std::process::ExitCode {
    cli::main()
}
