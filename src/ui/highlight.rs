//! A PKGBUILD in colour: what it sets, what it runs, and above all what reaches the network,
//! elevates or deletes, so a reader sees at once what installing it does.

use super::Tone;
use super::detail::Span;
use crate::data::aur::lines;

/// Commands that reach the network, elevate, run code or delete.
const RISKY: &[&str] = &[
    "sudo", "curl", "wget", "git", "eval", "rm", "sh", "bash", "python", "python3", "npm", "pip",
    "su",
];
/// Commands that put files in place.
const PLACING: &[&str] = &[
    "install", "cp", "mv", "ln", "mkdir", "chmod", "chown", "touch", "tar", "bsdtar", "patch",
    "sed",
];
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case",
    "esac", "function", "return", "local", "export", "cd",
];

pub fn bash(text: &str) -> Vec<(Span, Vec<Span>)> {
    lines(text).map(|l| (Span::default(), line(l))).collect()
}

/// An edited PKGBUILD against the one it came from, as a diff marks it: `+` before a line the
/// edit added, `-` before one it took out, in muted text.
pub fn changed(old: &str, new: &str) -> Vec<(Span, Vec<Span>)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (lines(old).collect(), lines(new).collect());
    // The length of the longest common run of lines from each pair of places on.
    let mut common = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i][j] = match a[i] == b[j] {
                true => common[i + 1][j + 1] + 1,
                false => common[i + 1][j].max(common[i][j + 1]),
            };
        }
    }
    let marked = |mark: &str, tone: Tone, line| ((mark.to_string(), tone, true), line);
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(marked("", Tone::Normal, line(b[j])));
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && (i == a.len() || common[i][j + 1] >= common[i + 1][j]) {
            out.push(marked("+", Tone::Ok, line(b[j])));
            j += 1;
        } else {
            out.push(marked(
                "-",
                Tone::Error,
                vec![(a[i].to_string(), Tone::Muted, false)],
            ));
            i += 1;
        }
    }
    out
}

/// Adds a piece, to the last one where both look the same.
pub(super) fn push(out: &mut Vec<Span>, text: &str, tone: Tone, bold: bool) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.1 == tone && last.2 == bold => last.0.push_str(text),
        _ => out.push((text.to_string(), tone, bold)),
    }
}

/// Bash's blanks. Any other whitespace is part of a word.
const BLANKS: [char; 2] = [' ', '\t'];

pub fn line(src: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let indent = src.len() - src.trim_start_matches(BLANKS).len();
    push(&mut out, &src[..indent], Tone::Normal, false);
    let rest = &src[indent..];
    // A function: build() {, package() {
    if let Some(name) = rest
        .strip_suffix("() {")
        .filter(|n| n.chars().all(|c| c.is_alphanumeric() || c == '_'))
    {
        push(&mut out, name, Tone::Warn, true);
        push(&mut out, "() {", Tone::Muted, false);
        return out;
    }
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0;
    let mut command = true;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if let Some(end) = substituted(&chars, i, &mut out) {
            i = end;
            command = false;
            continue;
        }
        match c {
            '#' if start == 0 || BLANKS.contains(&chars[start - 1]) => {
                push(
                    &mut out,
                    &chars[i..].iter().collect::<String>(),
                    Tone::Muted,
                    false,
                );
                break;
            }
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                i = (i + 1).min(chars.len());
                push(
                    &mut out,
                    &chars[start..i].iter().collect::<String>(),
                    Tone::Ok,
                    false,
                );
                command = false;
            }
            '"' => {
                i += 1;
                push(&mut out, "\"", Tone::Ok, false);
                let mut piece = start + 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if chars[i] == '$' || chars[i] == '`' {
                        push(
                            &mut out,
                            &chars[piece..i].iter().collect::<String>(),
                            Tone::Ok,
                            false,
                        );
                        i = substituted(&chars, i, &mut out).unwrap_or_else(|| {
                            let end = variable(&chars, i);
                            push(
                                &mut out,
                                &chars[i..end].iter().collect::<String>(),
                                Tone::Accent,
                                false,
                            );
                            end
                        });
                        piece = i;
                        continue;
                    }
                    i += 1;
                }
                i = (i + 1).min(chars.len());
                push(
                    &mut out,
                    &chars[piece.min(i)..i].iter().collect::<String>(),
                    Tone::Ok,
                    false,
                );
                command = false;
            }
            '$' => {
                i = variable(&chars, i);
                push(
                    &mut out,
                    &chars[start..i].iter().collect::<String>(),
                    Tone::Accent,
                    false,
                );
                command = false;
            }
            ';' | '|' | '&' | '(' | ')' | '{' | '}' | '=' => {
                i += 1;
                push(&mut out, &c.to_string(), Tone::Muted, false);
                command = matches!(c, ';' | '|' | '&' | '(' | '{');
            }
            c if BLANKS.contains(&c) => {
                i += 1;
                push(&mut out, &c.to_string(), Tone::Normal, false);
            }
            _ => {
                while i < chars.len()
                    && !BLANKS.contains(&chars[i])
                    && !"'\"$`;|&(){}=".contains(chars[i])
                {
                    // A blank or a quote behind a `\` is part of the word.
                    i += if chars[i] == '\\' { 2 } else { 1 };
                }
                i = i.min(chars.len());
                let word: String = chars[start..i].iter().collect();
                let assigned = chars.get(i) == Some(&'=') && start == 0;
                let (tone, bold) = if assigned {
                    (Tone::Accent, true)
                } else if KEYWORDS.contains(&word.as_str()) {
                    (Tone::Normal, true)
                } else if command && RISKY.contains(&word.as_str()) {
                    (Tone::Error, true)
                } else if command && PLACING.contains(&word.as_str()) {
                    (Tone::Warn, false)
                } else if word.starts_with("http://") || word.starts_with("https://") {
                    (Tone::Accent, false)
                } else {
                    (Tone::Normal, false)
                };
                push(&mut out, &word, tone, bold);
                command = match word.as_str() {
                    "!" => command,
                    word => KEYWORDS.contains(&word) && word != "in",
                };
            }
        }
    }
    out
}

/// Pushes a substitution starting at `i`, `$(…)` to its own bracket or backticks to the next,
/// with its commands read as a line, since it runs them wherever it stands. Returns where it
/// ends.
fn substituted(chars: &[char], i: usize, out: &mut Vec<Span>) -> Option<usize> {
    let (from, mut depth) = match (chars[i], chars.get(i + 1)) {
        ('$', Some('(')) => (i + 2, 1),
        ('`', _) => (i + 1, 0),
        _ => return None,
    };
    let closes = |j: &usize| match chars[*j] {
        '`' => depth == 0,
        c @ ('(' | ')') if depth > 0 => {
            depth += if c == '(' { 1 } else { -1 };
            depth == 0
        }
        _ => false,
    };
    let to = (from..chars.len()).find(closes).unwrap_or(chars.len());
    let end = (to + 1).min(chars.len());
    let text = |a: usize, b: usize| chars[a..b].iter().collect::<String>();
    push(out, &text(i, from), Tone::Muted, false);
    for (piece, tone, bold) in line(&text(from, to)) {
        push(out, &piece, tone, bold);
    }
    push(out, &text(to, end), Tone::Muted, false);
    Some(end)
}

/// The end of `$name` or `${…}` starting at `i`.
fn variable(chars: &[char], i: usize) -> usize {
    let mut j = i + 1;
    match chars.get(j) {
        Some('{') => {
            while j < chars.len() && chars[j] != '}' {
                j += 1;
            }
            (j + 1).min(chars.len())
        }
        _ => {
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            j.max(i + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Other whitespace is part of a word, so a `#` behind it starts no comment.
    #[test]
    fn a_comment_starts_only_behind_a_blank() {
        let muted = |text: &str| {
            line(text)
                .iter()
                .any(|s| s.0.contains("evil") && s.1 == Tone::Muted)
        };
        for text in ["# ; evil", "  # ; evil", "a # ; evil", "a\t# ; evil"] {
            assert!(muted(text), "{text:?}");
        }
        for blank in ['\r', '\u{b}', '\u{c}', '\u{a0}', '\u{2003}', '\u{3000}'] {
            for text in [format!("{blank}# ; evil"), format!("a{blank}# ; evil")] {
                assert!(!muted(&text), "{text:?}");
            }
        }
        for text in ["a\\ # ; evil", "a\\\t# ; evil", "\\ # ; evil"] {
            assert!(!muted(text), "{text:?}");
        }
    }

    #[test]
    fn an_escaped_quote_starts_no_string() {
        let quoted = line("echo \\\" ; evil \\\"");
        assert!(quoted.iter().all(|s| s.1 != Tone::Ok), "{quoted:?}");
    }
}
