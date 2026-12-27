//! The System Manager: a runtime for the operations in `ops`, as a terminal or window interface.

mod cli;
mod connector;
mod data;
mod files;
mod i18n;
mod integration;
mod log;
mod ops;
mod paths;
mod plural;
mod process;
mod run;
mod settings;
mod state;
mod target;
mod ui;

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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    /// What each module names of the others, the log by its macros as well. The command line
    /// starts them all and has no row.
    const NAMES: &[(&str, &str)] = &[
        ("paths", ""),
        ("process", ""),
        ("plural", ""),
        ("i18n", "plural"),
        ("data", ""),
        ("log", "data"),
        ("files", "log"),
        ("state", "paths log files"),
        ("ops", "process i18n data log files"),
        ("settings", "paths i18n data files ops"),
        ("target", "i18n ops"),
        ("run", "process i18n log ops settings"),
        ("integration", "paths i18n data log state ops settings run"),
        (
            "connector",
            "i18n data log state ops settings target run integration",
        ),
        (
            "ui",
            "paths process i18n data log files state ops settings target run integration connector",
        ),
    ];

    /// The code below `path` up to each test module, without comments.
    fn code(path: &Path, into: &mut String) {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                code(&entry.unwrap().path(), into);
            }
            return;
        }
        let text = std::fs::read_to_string(path).unwrap();
        let own = text.split("\n#[cfg(test)]\nmod ").next().unwrap();
        let lines = own
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"));
        into.extend(lines.flat_map(|line| [line, "\n"]));
    }

    #[test]
    fn a_module_names_what_the_table_says() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Every module but the command line has its row, and this file is none.
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() || path.extension().is_some_and(|end| end == "rs") {
                let module = path.file_stem().unwrap().to_str().unwrap();
                let rows = NAMES.iter().map(|(name, _)| *name);
                let known = rows.chain(["cli", "main"]).any(|name| name == module);
                assert!(known, "{module} has no row");
            }
        }
        for (module, table) in NAMES {
            let file = src.join(format!("{module}.rs"));
            let folder = src.join(module);
            let mut text = String::new();
            code(if file.exists() { &file } else { &folder }, &mut text);
            let mut named = BTreeSet::new();
            for path in text.split("crate::").skip(1) {
                let word = |c: char| c.is_alphanumeric() || c == '_';
                let name = path.split(|c| !word(c)).next().unwrap();
                assert!(!name.is_empty(), "{module}: a path per module, no group");
                // A macro of the crate is one of the log.
                let name = match path[name.len()..].starts_with('!') {
                    true => "log",
                    false => name,
                };
                if name != *module && NAMES.iter().any(|(other, _)| *other == name) {
                    named.insert(name);
                }
            }
            assert_eq!(named, table.split_whitespace().collect(), "{module}");
        }
    }
}
