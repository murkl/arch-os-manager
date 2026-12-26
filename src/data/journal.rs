//! Journal entries from `journalctl --output=json`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Told")]
pub struct Entry {
    /// Microseconds since the epoch.
    pub time: i64,
    pub ident: String,
    pub message: String,
    /// The message as `pattern` makes it, made once rather than at every look.
    #[serde(skip_serializing)]
    kind: String,
}

/// An entry as an operation tells it.
#[derive(Deserialize)]
struct Told {
    time: i64,
    ident: String,
    message: String,
}

impl From<Told> for Entry {
    fn from(told: Told) -> Entry {
        Entry::new(told.time, &told.ident, &told.message)
    }
}

impl Entry {
    pub fn new(time: i64, ident: &str, message: &str) -> Entry {
        let (ident, message) = (printable(ident), printable(message));
        Entry {
            time,
            ident,
            kind: pattern(&message),
            message,
        }
    }

    pub fn clock(&self) -> String {
        jiff::Timestamp::from_microsecond(self.time)
            .map(|t| {
                t.to_zoned_datetime(super::zone().clone())
                    .strftime("%H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default()
    }
}

/// How journalctl prints what `parse` reads: the fields it takes, beside the time, which comes
/// with each. Without --all a message over 4 KiB, such as a stack trace, comes as null.
pub const FORMAT: [&str; 4] = [
    "--output=json",
    "--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_COMM",
    "--all",
    "--no-pager",
];

pub fn parse(out: &str) -> Vec<Entry> {
    out.lines()
        .filter_map(|line| {
            let v: Value = serde_json::from_str(line).ok()?;
            let text = |key: &str| match &v[key] {
                Value::String(s) => s.clone(),
                // Fields that are not valid UTF-8 come as an array of bytes.
                Value::Array(bytes) => String::from_utf8_lossy(
                    &bytes
                        .iter()
                        .filter_map(|b| b.as_u64().map(|b| b as u8))
                        .collect::<Vec<_>>(),
                )
                .into_owned(),
                _ => String::new(),
            };
            let ident = Some(text("SYSLOG_IDENTIFIER"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| text("_COMM"));
            Some(Entry::new(
                text("__REALTIME_TIMESTAMP").parse().ok()?,
                &ident,
                &text("MESSAGE"),
            ))
        })
        .collect()
}

/// Without the colours and controls a program wrote for a terminal.
fn printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                if chars.next() == Some('[') {
                    chars.by_ref().find(|c| ('@'..='~').contains(c));
                }
            }
            '\t' => out.push(' '),
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The kinds of the texts the person chose to hide, made once for a look at many entries.
pub fn kinds(hidden: &[String]) -> HashSet<String> {
    hidden.iter().map(|h| pattern(h)).collect()
}

impl Entry {
    /// Whether the person chose to hide it: it is one of the texts, numbers aside.
    pub fn hidden(&self, kinds: &HashSet<String>) -> bool {
        kinds.contains(&self.kind)
    }
}

/// A message with what changes between two of its kind made one sign: numbers, addresses,
/// hashes. Hiding one hides the next of its kind, with another PID or another address.
pub fn pattern(message: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let numeric = word.chars().any(|c| c.is_ascii_digit());
        let hexish = numeric && word.len() >= 6 && word.chars().all(|c| c.is_ascii_hexdigit());
        if hexish
            || numeric
                && word
                    .trim_start_matches("0x")
                    .chars()
                    .all(|c| c.is_ascii_hexdigit())
        {
            out.push('#');
        } else if numeric {
            // A word with digits in it: each run of digits goes.
            let mut digits = false;
            for c in word.chars() {
                if c.is_ascii_digit() {
                    if !digits {
                        out.push('#');
                    }
                    digits = true;
                } else {
                    out.push(c);
                    digits = false;
                }
            }
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in message.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

pub fn visible<'a>(entries: &'a [Entry], hidden: &[String]) -> impl Iterator<Item = &'a Entry> {
    let kinds = kinds(hidden);
    entries.iter().filter(move |e| !e.hidden(&kinds))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entries of one boot as journalctl prints them with `FORMAT`: of the kernel, of a program
    /// without an identifier and of one that colours its lines, which come as bytes.
    const JOURNAL: &str = r#"{"MESSAGE":"BIOS-e820: [mem 0x0000000000000000-0x000000000009ffff]  System RAM","__MONOTONIC_TIMESTAMP":"1000000","_BOOT_ID":"fedcba9876543210fedcba9876543210","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","__SEQNUM":"1001","__REALTIME_TIMESTAMP":"1767225601000000","SYSLOG_IDENTIFIER":"kernel","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=3e9;b=fedcba9876543210fedcba9876543210;m=f4240;t=64748462f8240;x=0000000000000000"}
{"__SEQNUM":"1002","_BOOT_ID":"fedcba9876543210fedcba9876543210","SYSLOG_IDENTIFIER":"kernel","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=3ea;b=fedcba9876543210fedcba9876543210;m=f424a;t=64748462f824a;x=0000000000000000","MESSAGE":"BIOS-e820: [mem 0x00000000000a0000-0x00000000000fffff]  device reserved","__REALTIME_TIMESTAMP":"1767225601000010","__MONOTONIC_TIMESTAMP":"1000010"}
{"__SEQNUM":"1003","MESSAGE":"BIOS-e820: [mem 0x0000000000100000-0x000000007fffffff]  System RAM","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","__REALTIME_TIMESTAMP":"1767225601000020","SYSLOG_IDENTIFIER":"kernel","__MONOTONIC_TIMESTAMP":"1000020","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=3eb;b=fedcba9876543210fedcba9876543210;m=f4254;t=64748462f8254;x=0000000000000000","_BOOT_ID":"fedcba9876543210fedcba9876543210"}
{"__REALTIME_TIMESTAMP":"1767225601002000","__SEQNUM":"1100","__MONOTONIC_TIMESTAMP":"1002000","MESSAGE":"rcu: \tRCU restricting CPUs from NR_CPUS=8192 to nr_cpu_ids=4.","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","SYSLOG_IDENTIFIER":"kernel","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=44c;b=fedcba9876543210fedcba9876543210;m=f4a10;t=64748462f8a10;x=0000000000000000","_BOOT_ID":"fedcba9876543210fedcba9876543210"}
{"SYSLOG_IDENTIFIER":"kernel","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","MESSAGE":"nvme nvme0: 4/0/0 default/read/poll queues","_BOOT_ID":"fedcba9876543210fedcba9876543210","__SEQNUM":"1200","__REALTIME_TIMESTAMP":"1767225601200000","__MONOTONIC_TIMESTAMP":"1200000","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=4b0;b=fedcba9876543210fedcba9876543210;m=124f80;t=6474846328f80;x=0000000000000000"}
{"_BOOT_ID":"fedcba9876543210fedcba9876543210","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=514;b=fedcba9876543210fedcba9876543210;m=3938700;t=6474849b3c700;x=0000000000000000","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","__REALTIME_TIMESTAMP":"1767225660000000","__MONOTONIC_TIMESTAMP":"60000000","_COMM":"gnome-shell","MESSAGE":"Registering session with GDM","__SEQNUM":"1300"}
{"__REALTIME_TIMESTAMP":"1767226200000000","SYSLOG_IDENTIFIER":"viewer","__MONOTONIC_TIMESTAMP":"600000000","__SEQNUM":"1400","__SEQNUM_ID":"0123456789abcdef0123456789abcdef","MESSAGE":[27,91,50,109,50,48,50,54,45,48,49,45,48,49,84,48,48,58,49,48,58,48,48,46,48,48,48,48,48,48,90,27,91,48,109,32,27,91,51,49,109,69,82,82,79,82,27,91,48,109,32,27,91,50,109,118,105,101,119,101,114,58,58,119,111,114,107,101,114,27,91,48,109,27,91,50,109,58,27,91,48,109,27,91,50,109,52,50,27,91,48,109,27,91,50,109,58,27,91,48,109,32,84,104,101,32,113,117,101,117,101,32,105,115,32,101,109,112,116,121],"_BOOT_ID":"fedcba9876543210fedcba9876543210","__CURSOR":"s=0123456789abcdef0123456789abcdef;i=578;b=fedcba9876543210fedcba9876543210;m=23c34600;t=6474869e38600;x=0000000000000000","_COMM":"viewer"}
"#;

    #[test]
    fn an_entry_reads_as_plain_text_under_the_name_of_its_program() {
        let entries = parse(JOURNAL);
        let read = |e: &Entry| (e.time, e.ident.clone(), e.message.clone());
        let read: Vec<_> = entries.iter().map(read).collect();
        let entry = |time, ident: &str, message: &str| (time, ident.into(), message.into());
        assert_eq!(read.len(), 7);
        assert_eq!(
            read[3..],
            [
                entry(
                    1767225601002000,
                    "kernel",
                    "rcu:  RCU restricting CPUs from NR_CPUS=8192 to nr_cpu_ids=4."
                ),
                entry(
                    1767225601200000,
                    "kernel",
                    "nvme nvme0: 4/0/0 default/read/poll queues"
                ),
                entry(
                    1767225660000000,
                    "gnome-shell",
                    "Registering session with GDM"
                ),
                entry(
                    1767226200000000,
                    "viewer",
                    "2026-01-01T00:10:00.000000Z ERROR viewer::worker:42: The queue is empty"
                ),
            ]
        );
    }

    #[test]
    fn a_hidden_message_hides_the_others_of_its_kind() {
        let entries = parse(JOURNAL);
        let shown = |hidden: &[String]| -> Vec<&str> {
            let left = visible(&entries, hidden);
            left.map(|e| e.message.as_str()).collect()
        };
        let all = shown(&[]);
        // The first and the third name a range of memory each, and are one kind by the text
        // the page stores as by the message.
        let other = [all[1], all[3], all[4], all[5], all[6]];
        assert_eq!(shown(&[pattern(all[0])]), other);
        assert_eq!(shown(&[all[2].to_string()]), other);
        // What the settings hold then, the numbers gone.
        assert_eq!(
            pattern(all[4]),
            "nvme nvme#: #/#/# default/read/poll queues"
        );
        assert_eq!(
            pattern(all[6]),
            "#-#-#T#:#:#.#Z ERROR viewer::worker:#: The queue is empty"
        );
        assert_eq!(pattern(all[5]), all[5]);
    }
}
