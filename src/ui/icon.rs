//! Nerd Font icons from Material Design, by what they stand for. The window carries the font, a
//! terminal needs ttf-nerd-fonts-symbols, the console shows none.

pub const ARCH: &str = "\u{f08c7}";
pub const UPDATE: &str = "\u{f06b0}";
pub const RESTART: &str = "\u{f0709}";
pub const NEWS: &str = "\u{f1004}";
pub const PACKAGE: &str = "\u{f03d7}";
pub const SERVICES: &str = "\u{f0493}";
pub const LOG: &str = "\u{f09ed}";
pub const CLEANUP: &str = "\u{f00e2}";
pub const PACNEW: &str = "\u{f08aa}";
pub const EDIT: &str = "\u{f03eb}";
pub const MIRRORS: &str = "\u{f048d}";
pub const FIRMWARE: &str = "\u{f061a}";
pub const REPAIR: &str = "\u{f05b7}";
pub const KEYRING: &str = "\u{f0306}";
pub const SETTINGS: &str = "\u{f1542}";
pub const LANGUAGE: &str = "\u{f05ca}";
pub const THEME: &str = "\u{f0e0c}";
pub const NOTIFICATION: &str = "\u{f009c}";
pub const APP_MENU: &str = "\u{f003b}";
pub const HIDDEN: &str = "\u{f06d1}";
pub const OPTIONAL: &str = "\u{f0a66}";
pub const CONNECTOR: &str = "\u{f06a5}";
pub const ABOUT: &str = "\u{f02fd}";
pub const APP: &str = "\u{f0614}";
pub const CHECK: &str = "\u{f012c}";
pub const DONE: &str = "\u{f05e1}";
pub const FAILED: &str = "\u{f015a}";
pub const BACK: &str = "\u{f004d}";
pub const START: &str = "\u{f040a}";
pub const STOP: &str = "\u{f04db}";
pub const ENABLE: &str = "\u{f0521}";
pub const DISABLE: &str = "\u{f0a19}";
pub const CODE: &str = "\u{f102b}";
pub const OLDER: &str = "\u{f02da}";
pub const REMOVE: &str = "\u{f09e7}";
pub const INSTALL: &str = "\u{f0b8f}";
pub const TAKE: &str = "\u{f0b33}";
pub const KEEP: &str = "\u{f0e29}";
pub const VERIFY: &str = "\u{f0e29}";
pub const COMMAND: &str = "\u{f018d}";
pub const LOCK: &str = "\u{f033e}";
pub const CPU: &str = "\u{f0ee0}";
pub const MEMORY: &str = "\u{f035b}";
pub const DISK: &str = "\u{f02ca}";
pub const USAGE: &str = "\u{f029a}";
pub const STATUS: &str = "\u{f0262}";
pub const KERNEL: &str = "\u{f0768}";
pub const DESKTOP: &str = "\u{f0379}";
pub const BOOT: &str = "\u{f0425}";
pub const PROJECT: &str = "\u{f02a4}";

/// Whether a symbol is one of these: the plane they lie in holds no text.
pub fn is(c: char) -> bool {
    ('\u{f0000}'..='\u{ffffd}').contains(&c)
}
