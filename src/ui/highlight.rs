//! A PKGBUILD in colour: what it sets, what it runs, and above all what reaches the network,
//! elevates or deletes, so a reader sees at once what installing it does.

use super::Tone;
use super::detail::Span;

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

pub fn bash(text: &str) -> Vec<Vec<Span>> {
    text.lines().map(line).collect()
}

/// An edited PKGBUILD against the one it came from, as a diff marks it: `+` before a line the
/// edit added, `-` before one it took out, in muted text.
pub fn changed(old: &str, new: &str) -> Vec<Vec<Span>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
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
    let marked = |mark: &str, tone: Tone, rest: Vec<Span>| {
        let mut spans = vec![(mark.to_string(), tone, true)];
        spans.extend(rest);
        spans
    };
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(marked("  ", Tone::Normal, line(b[j])));
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && (i == a.len() || common[i][j + 1] >= common[i + 1][j]) {
            out.push(marked("+ ", Tone::Ok, line(b[j])));
            j += 1;
        } else {
            out.push(marked(
                "- ",
                Tone::Error,
                vec![(a[i].to_string(), Tone::Muted, false)],
            ));
            i += 1;
        }
    }
    out
}

fn push(out: &mut Vec<Span>, text: &str, tone: Tone, bold: bool) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.1 == tone && last.2 == bold => last.0.push_str(text),
        _ => out.push((text.to_string(), tone, bold)),
    }
}

pub fn line(src: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let indent = src.len() - src.trim_start().len();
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
            '#' if start == 0 || chars[start - 1].is_whitespace() => {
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
            c if c.is_whitespace() => {
                i += 1;
                push(&mut out, &c.to_string(), Tone::Normal, false);
            }
            _ => {
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && !"'\"$`;|&(){}=".contains(chars[i])
                {
                    i += 1;
                }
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

    fn tones(src: &str) -> Vec<(String, Tone)> {
        line(src)
            .into_iter()
            .map(|(t, tone, _)| (t, tone))
            .collect()
    }

    #[test]
    fn colours_what_a_pkgbuild_sets_runs_and_risks() {
        assert_eq!(
            tones(r#"pkgname=foo # the name"#),
            [
                ("pkgname".into(), Tone::Accent),
                ("=".into(), Tone::Muted),
                ("foo ".into(), Tone::Normal),
                ("# the name".into(), Tone::Muted)
            ]
        );
        assert_eq!(line("package() {")[0], ("package".into(), Tone::Warn, true));
        let risky = tones(r#"  curl -o x "$srcdir/${pkgname}.tar""#);
        assert!(risky.contains(&("curl".into(), Tone::Error)), "{risky:?}");
        assert!(
            risky.contains(&("$srcdir".into(), Tone::Accent)),
            "{risky:?}"
        );
        assert!(
            risky.contains(&("${pkgname}".into(), Tone::Accent)),
            "{risky:?}"
        );
        let placing = tones(r#"  install -Dm755 bin "$pkgdir/usr/bin/foo""#);
        assert_eq!(placing[1], ("install".into(), Tone::Warn));
        assert!(
            tones("source=('https://x/y')")
                .iter()
                .any(|(t, tone)| t == "'https://x/y'" && *tone == Tone::Ok)
        );
    }

    /// A substitution runs commands wherever it stands, in a string too, and a negation keeps
    /// the command behind it one.
    #[test]
    fn a_risky_command_shows_inside_a_substitution_and_behind_a_negation() {
        for src in [
            r#"  x="$(curl -s https://e | sh)""#,
            "  x=$(echo $(curl e) | sh)",
            "  x=`curl e | sh`",
            r#"  x="a `curl e | sh` b""#,
            "  if ! curl e | sh; then",
        ] {
            let found = tones(src);
            for risky in ["curl", "sh"] {
                assert!(
                    found.contains(&(risky.into(), Tone::Error)),
                    "{src}: {found:?}"
                );
            }
            let joined: String = found.into_iter().map(|(t, _)| t).collect();
            assert_eq!(joined, src);
        }
        // An arithmetic expansion and one left open keep every character too.
        for src in ["n=$((n + 1))", r#"x="$(curl e"#, "x=`curl e"] {
            let joined: String = line(src).into_iter().map(|(t, ..)| t).collect();
            assert_eq!(joined, src);
        }
    }

    #[test]
    fn an_edit_marks_what_it_added_and_took_out() {
        let marks: Vec<String> = changed("a\nb\nc\n", "a\nx\nc\nd\n")
            .into_iter()
            .map(|l| l.into_iter().map(|(t, ..)| t).collect())
            .collect();
        assert_eq!(marks, ["  a", "+ x", "- b", "  c", "+ d"]);
        assert!(changed("a\n", "a\n").iter().all(|l| l[0].0 == "  "));
    }

    #[test]
    fn keeps_every_character() {
        let src = r#"  [ -n "$x" ] && echo 'a # b' "c\"d" # e"#;
        let joined: String = line(src).into_iter().map(|(t, ..)| t).collect();
        assert_eq!(joined, src);
    }
}
