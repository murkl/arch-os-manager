//! What reads or changes the system: a module per area, an operation a function and an entry in
//! its area. The program runs one as `system-manager op <area> <name>`, a process of its own, so
//! a time limit, an interrupt and a terminal reach it alone.

mod aur;
mod cleanup;
mod desktop;
pub mod exec;
pub mod features;
mod firmware;
mod mirrors;
mod packages;
mod pacnew;
mod repair;
mod services;
mod system;
mod upgrade;

pub use aur::makepkg;
pub use exec::{Cx, Fail, Lock, Result, exit};

use std::process::ExitCode;

pub struct Operation {
    pub name: &'static str,
    /// What it does, as a gerund.
    pub title: &'static str,
    /// Asked before the run: the question, then the irreversible effect.
    pub confirm: Option<&'static str>,
    /// Calls sudo, so the password is asked before the run.
    pub sudo: bool,
    /// Optional packages it cannot run without.
    pub needs: &'static [&'static str],
    /// The text shown for `Cx::step` with the key.
    pub steps: &'static [(&'static str, &'static str)],
    pub run: fn(&mut Cx, &[String]) -> Result,
}

impl Operation {
    pub const fn new(
        name: &'static str,
        title: &'static str,
        run: fn(&mut Cx, &[String]) -> Result,
    ) -> Operation {
        Operation {
            name,
            title,
            confirm: None,
            sudo: false,
            needs: &[],
            steps: &[],
            run,
        }
    }
}

/// Output a failure is recognised by.
pub struct Hint {
    /// What a line of the output holds, any of them.
    pub patterns: &'static [&'static str],
    /// Headline, then the next step if any.
    pub text: &'static str,
    /// The page that fixes it, by the id the command line knows it by.
    pub page: Option<&'static str>,
}

pub struct Area {
    pub name: &'static str,
    pub ops: &'static [Operation],
    /// How a run takes the lock of the area.
    pub lock: Lock,
    /// Exit codes from 10 on: headline, then the next step if any.
    pub errors: &'static [(i32, &'static str)],
    /// The text of an exit code where the person said no to a program holding the terminal.
    pub declined: &'static [(i32, &'static str)],
    pub hints: &'static [Hint],
}

impl Area {
    pub const fn new(name: &'static str, ops: &'static [Operation]) -> Area {
        Area {
            name,
            ops,
            lock: Lock::Shared,
            errors: &[],
            declined: &[],
            hints: &[],
        }
    }
}

pub static AREAS: &[&Area] = &[
    &cleanup::AREA,
    &desktop::AREA,
    &features::AREA,
    &firmware::AREA,
    &mirrors::AREA,
    &packages::AREA,
    &pacnew::AREA,
    &repair::AREA,
    &services::AREA,
    &system::AREA,
    &upgrade::AREA,
];

pub fn find(area: &str, name: &str) -> Option<(&'static Area, &'static Operation)> {
    let area = AREAS.iter().find(|a| a.name == area)?;
    Some((area, area.ops.iter().find(|o| o.name == name)?))
}

/// `system-manager op <area> <name> [--pin <base> <commit> <PKGBUILD>]… [argument]…`: 0, the
/// code of a declared error, or 1 after the line on fd 3 that says where it failed.
pub fn main(args: &[String]) -> ExitCode {
    let found = match args {
        [area, name, ..] => find(area, name),
        _ => None,
    };
    let Some((area, op)) = found else {
        eprintln!("no operation '{}'", args.join(" "));
        return ExitCode::from(2);
    };
    let (pins, args) = match aur::pins(&args[2..]) {
        Ok(pinned) => pinned,
        Err((code, why)) => {
            eprintln!("{why}");
            return ExitCode::from(code);
        }
    };
    let result = Cx::enter(area).and_then(|mut cx| {
        // Behind the password, so a run left at its question has laid out nothing.
        let pinned = if pins.is_empty() {
            Ok(())
        } else {
            aur::pin(&mut cx, &pins)
        };
        let result = pinned.and_then(|()| {
            cx.trace();
            (op.run)(&mut cx, args)
        });
        if let Err(Fail::Failed { code, at, command }) = &result {
            cx.failed(*code, at, command);
        }
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Exit(code)) => ExitCode::from(code as u8),
        Err(Fail::Failed { .. }) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Until the scripts are gone, an area says what its yaml says.
    #[test]
    fn an_area_declares_what_its_yaml_declares() {
        for area in AREAS {
            let file = format!("{}.yaml", area.name);
            let (_, yaml) = crate::embedded::SCRIPTS
                .iter()
                .find(|(f, _)| *f == file)
                .unwrap();
            let yaml = crate::script::parse_meta(yaml).unwrap();
            let names = |ops: &[Operation]| ops.iter().map(|o| o.name).collect::<Vec<_>>();
            let mut declared = names(area.ops);
            declared.sort_unstable();
            assert_eq!(
                declared,
                yaml.ops.keys().collect::<Vec<_>>(),
                "{}",
                area.name
            );
            for op in area.ops {
                let meta = &yaml.ops[op.name];
                let at = format!("{} {}", area.name, op.name);
                assert_eq!(op.title, meta.title, "{at}");
                assert_eq!(op.confirm, meta.confirm.as_deref(), "{at}");
                assert_eq!(op.sudo, meta.sudo, "{at}");
                assert_eq!(op.needs, meta.needs, "{at}");
                let mut steps = op.steps.to_vec();
                steps.sort_unstable();
                let wanted: Vec<_> = meta.steps.iter().map(|(k, v)| (&**k, &**v)).collect();
                assert_eq!(steps, wanted, "{at}");
            }
            let texts = |map: &std::collections::BTreeMap<i32, String>| {
                map.iter()
                    .map(|(code, text)| (*code, text.clone()))
                    .collect::<Vec<_>>()
            };
            let own = |texts: &[(i32, &str)]| {
                texts
                    .iter()
                    .map(|(code, text)| (*code, text.to_string()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(own(area.errors), texts(&yaml.errors), "{}", area.name);
            assert_eq!(own(area.declined), texts(&yaml.declined), "{}", area.name);
            assert_eq!(area.hints.len(), yaml.hints.len(), "{}", area.name);
            for (hint, meta) in area.hints.iter().zip(&yaml.hints) {
                assert_eq!(hint.patterns, meta.patterns, "{}", area.name);
                assert_eq!(hint.text, meta.text, "{}", area.name);
                assert_eq!(hint.page, meta.page.as_deref(), "{}", area.name);
            }
        }
    }
}
