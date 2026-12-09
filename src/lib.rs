//! The System Manager: a runtime for the scripts in `scripts/`, as a terminal or window interface.

pub mod cli;
pub mod data;
pub mod i18n;
pub mod integration;
pub mod log;
pub mod migrate;
pub mod paths;
pub mod script;
pub mod settings;
pub mod state;
mod term;
pub mod theme;
mod ui;
mod window;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

/// What a release hands in as `SM_VERSION`, else a pre-release of the next patch, as build.rs
/// decides.
pub fn version() -> &'static str {
    env!("SM_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_version_is_a_release_or_a_pre_release() {
        let (release, pre) = super::version()
            .split_once('-')
            .unwrap_or((super::version(), "dev"));
        assert_eq!(pre, "dev");
        let parts: Vec<&str> = release.split('.').collect();
        assert_eq!(parts.len(), 3, "{release}");
        assert!(parts.iter().all(|p| p.parse::<u64>().is_ok()), "{release}");
    }
}
