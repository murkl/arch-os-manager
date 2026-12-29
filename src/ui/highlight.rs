//! A PKGBUILD in colour: what it sets, what it runs, and above all what reaches the network,
//! elevates or deletes. A command written out is not shown as a comment or string: where Bash
//! may read a script in more than one way, only risky words are marked, and what a script puts
//! together as it runs is not followed.

use super::Tone;
use super::signs::{Span, push};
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
/// Words a command follows.
const OPENING: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "{", "time", "coproc",
];
/// Commands that run what follows them, behind options of their own.
const WRAPPING: &[&str] = &["exec", "env", "nohup", "command", "nice", "xargs"];
/// What changes how Bash reads on: an alias, the mode that turns them on, and `!` for an earlier
/// line. Bash tells upper from lower case here, so `_POSIX_C_SOURCE` is none of them.
const SHIFTS: &[&str] = &[
    "alias",
    "ALIAS",
    "posix",
    "POSIXLY",
    "expand_",
    "histexpand",
    "history",
];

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
    let mut coloured = bash(new);
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(marked("", Tone::Normal, std::mem::take(&mut coloured[j])));
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && (i == a.len() || common[i][j + 1] >= common[i + 1][j]) {
            out.push(marked("+", Tone::Ok, std::mem::take(&mut coloured[j])));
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

/// Bash's blanks. Any other whitespace is part of a word.
const BLANKS: [char; 2] = [' ', '\t'];
/// What a plain piece of a word ends at.
const ENDS: &str = "'\"$`\\;|&(){}=<>[] \t\n";

/// What encloses a place in a script.
#[derive(Clone, Copy, PartialEq)]
enum In {
    /// `( … )` of a subshell or a function.
    Group,
    /// `a=( … )`
    Array,
    /// `$( … )`, `<( … )` and `>( … )`.
    Commands,
    /// Backticks, which end at the next one, also within quotes and comments.
    Ticks,
    /// `(( … ))`, and `$(( … ))`, which is part of a word.
    Math(bool),
    /// `@( … )`, and parentheses in `[[ … ]]` and in `(( … ))`.
    Pattern,
    Single,
    /// `$'…'`, where a `\` escapes.
    Ansi,
    Double,
    /// `${…}`, and whether it is quoted.
    Variable(bool),
    /// The text behind a `<<`, where it expands.
    Text,
}

/// How far a command has been read, put away while something opens within it.
#[derive(Default)]
struct Command {
    /// The word so far, without its quotes and expansions.
    word: String,
    /// The word as Bash reads it, up to its first expansion.
    name: String,
    /// The brackets open in a word such as `a[`, where a blank may not end it.
    brackets: usize,
    /// Whether the command is still to be named.
    runs: bool,
    /// Whether the word assigns or is where a redirection goes, so the one behind it may be the
    /// command.
    aside: bool,
    /// The tone of the word if it is what runs, also within its quotes.
    tone: Option<Tone>,
    /// Between `[[` and `]]`.
    test: bool,
    /// Behind `time`, whose options come before the command.
    timed: bool,
    /// Behind one of `WRAPPING`, where any word up to the end of the command may be what runs.
    wrapped: bool,
    /// Among the options of `command`, where `-v` and `-V` only look a name up.
    looks: bool,
}

/// A `<<` whose text starts on the next line.
struct Heredoc {
    end: String,
    tabs: bool,
    expands: bool,
    depth: usize,
}

/// Reads a script as Bash does, as far as that tells what runs from comments and strings.
struct Reader {
    chars: Vec<char>,
    at: usize,
    end: usize,
    inside: Vec<(In, Command)>,
    command: Command,
    /// The last character of the command, which a continued line is no part of.
    prev: char,
    heredocs: Vec<Heredoc>,
    /// The last letters of the code, to find one of `SHIFTS`.
    tail: String,
    /// Bash may read the rest in more than one way.
    lost: bool,
    lines: Vec<Vec<Span>>,
}

/// A command without the path it is called by.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Whether a piece of a word noted by this character is an expansion, which may leave nothing.
fn expanded(c: char) -> bool {
    "$`)}".contains(c)
}

/// Deeper than a script nests, and each step looks through all of it.
const DEEP: usize = 64;

/// The lines of a script in colour.
pub fn bash(text: &str) -> Vec<Vec<Span>> {
    let chars: Vec<char> = text.chars().collect();
    let mut reader = Reader {
        at: 0,
        end: chars.len(),
        chars,
        inside: Vec::new(),
        command: Command {
            runs: true,
            ..Command::default()
        },
        prev: '\n',
        heredocs: Vec::new(),
        tail: String::new(),
        lost: false,
        lines: vec![Vec::new()],
    };
    while reader.at < reader.end {
        reader.step();
    }
    if text.is_empty() || text.ends_with('\n') {
        reader.lines.pop();
    }
    reader.lines
}

impl Reader {
    fn get(&self, i: usize) -> Option<char> {
        self.chars[..self.end].get(i).copied()
    }

    /// The first place from `from` on whose character is `wanted`, else the end.
    fn find(&self, from: usize, wanted: impl Fn(char) -> bool) -> usize {
        (from..self.end)
            .find(|&i| wanted(self.chars[i]))
            .unwrap_or(self.end)
    }

    fn has(&self, kinds: &[In]) -> bool {
        self.inside.iter().any(|(kind, _)| kinds.contains(kind))
    }

    /// Whether single quotes hide nothing, as in `(( … ))` and in `a[ … ]`.
    fn arithmetic(&self) -> bool {
        let mut around = self.inside.iter().rev().map(|(kind, _)| *kind);
        let math = matches!(around.find(|kind| *kind != In::Pattern), Some(In::Math(_)));
        math || self.command.brackets > 0
    }

    fn lose(&mut self) {
        self.lost = true;
    }

    /// Adds the next `n` characters of the code in a tone.
    fn emit(&mut self, n: usize, tone: Tone, bold: bool) {
        let from = self.at;
        self.paint(n, tone, bold);
        let letters = self.chars[from..self.at].iter();
        self.tail
            .extend(letters.filter(|c| !"'\"\\\n".contains(**c)));
        if SHIFTS.iter().any(|shift| self.tail.contains(shift)) {
            self.lose();
        }
        let old = self.tail.chars().count().saturating_sub(9);
        self.tail = self.tail.chars().skip(old).collect();
    }

    fn paint(&mut self, n: usize, tone: Tone, bold: bool) {
        let to = (self.at + n).min(self.end);
        let text: String = self.chars[self.at..to].iter().collect();
        for (i, piece) in text.split('\n').enumerate() {
            if i > 0 {
                self.lines.push(Vec::new());
            }
            if let Some(line) = self.lines.last_mut() {
                push(line, piece, tone, bold);
            }
        }
        self.at = to;
    }

    fn open(&mut self, kind: In, n: usize, tone: Tone) {
        if self.inside.len() == DEEP {
            return self.lose();
        }
        let within = matches!(kind, In::Double | In::Variable(_));
        let command = Command {
            runs: matches!(kind, In::Group | In::Commands | In::Ticks),
            tone: self.command.tone.filter(|_| within),
            ..Command::default()
        };
        self.inside
            .push((kind, std::mem::replace(&mut self.command, command)));
        self.prev = '(';
        self.emit(n, tone, false);
    }

    fn close(&mut self, n: usize, tone: Tone) {
        let Some((kind, command)) = self.inside.pop() else {
            return;
        };
        // The last one is the deepest.
        if (self.heredocs.last()).is_some_and(|h| h.depth > self.inside.len()) {
            return self.lose();
        }
        // Quotes around expansions alone are no word where those leave none, as `"$@"`.
        let inner = &self.command.word;
        let bare = kind == In::Double && !inner.is_empty() && inner.chars().all(expanded);
        self.command = command;
        self.prev = self.chars[self.at];
        // Where Bash takes the parentheses for a subshell or the head of a function, the word that
        // goes on behind them is a command.
        let on = (self.get(self.at + n)).is_some_and(|c| !" \t\n;|&<>)".contains(c));
        if matches!(kind, In::Array | In::Pattern) && self.names() && on {
            return self.lose();
        }
        if matches!(kind, In::Group | In::Math(false)) {
            self.end_word();
            (self.command.runs, self.command.aside, self.command.wrapped) = (true, false, false);
        } else {
            if bare {
                self.command.word.push('$');
            } else if kind == In::Pattern {
                self.command.word.push('*');
            }
            self.piece(self.prev);
        }
        self.emit(n, tone, false);
    }

    /// Notes a piece of a word that is not plain text.
    fn piece(&mut self, c: char) {
        self.command.word.push(c);
        self.prev = c;
    }

    fn end_word(&mut self) {
        let command = &mut self.command;
        match command.word.as_str() {
            "" => return,
            "[[" => command.test = true,
            "]]" => command.test = false,
            _ => {}
        }
        let word = command.word.as_str();
        // Bash drops a word of expansions alone that leave nothing, and a pattern nothing matches.
        let bare =
            word.contains(expanded) && word.chars().all(|c| expanded(c) || "\"{,".contains(c));
        let pattern = word.contains(['*', '?', '[']) && !["[", "[["].contains(&word);
        let option = command.timed && word.starts_with('-');
        let passes = word == "!" || bare || pattern || option;
        command.timed = command.runs && (word == "time" || option);
        let is = |name: &str| [word, &command.name].iter().any(|word| base(word) == name);
        let wraps = WRAPPING.iter().any(|name| is(name));
        let dashed = word.starts_with('-');
        if command.looks && dashed && word.contains(['v', 'V']) {
            command.wrapped = false;
        }
        let begins = is("command") && command.runs && !command.aside;
        command.looks = begins || command.looks && dashed;
        command.wrapped |= wraps && command.runs && !command.aside;
        if !command.aside && !(command.runs && passes) {
            command.runs = wraps || OPENING.contains(&base(word));
        }
        command.aside = false;
        command.word.clear();
        command.name.clear();
    }

    /// Whether the word at hand is what runs.
    fn names(&self) -> bool {
        self.command.runs && !self.command.aside
    }

    /// The word ahead as Bash reads it, without its quotes, and `{a,b}` as `a b`.
    fn name(&self) -> String {
        let to = self.find(self.at, |c| "$`;|&()<> \t\n".contains(c));
        let quotes = |c: &&char| !"'\"\\".contains(**c);
        let word: String = self.chars[self.at..to].iter().filter(quotes).collect();
        let word = word.trim_start_matches('{').split(',').next();
        word.unwrap_or_default().to_string()
    }

    /// The tone of the word at hand as what runs.
    fn named(&self) -> Tone {
        match base(&self.command.name) {
            word if RISKY.contains(&word) => Tone::Error,
            word if PLACING.contains(&word) => Tone::Warn,
            _ => Tone::Normal,
        }
    }

    /// The rest, where Bash may run any word of it.
    fn rest(&mut self) {
        while self.at < self.end {
            let to = self.find(self.at, |c| ENDS.contains(c));
            let word: String = self.chars[self.at..to].iter().collect();
            let risky = RISKY.contains(&base(&word));
            let tone = if risky { Tone::Error } else { Tone::Normal };
            self.paint(to - self.at, tone, risky);
            let next = self.find(self.at, |c| !ENDS.contains(c));
            self.paint(next - self.at, Tone::Normal, false);
        }
    }

    fn step(&mut self) {
        if self.lost {
            return self.rest();
        }
        let (c, next) = (self.chars[self.at], self.get(self.at + 1));
        let kind = self.inside.last().map(|(kind, _)| *kind);
        let quoted = matches!(kind, Some(In::Single | In::Ansi));
        let joins = c == '\\' && next == Some('\n');
        if self.has(&[In::Ticks]) {
            if c == '`' {
                while self
                    .inside
                    .last()
                    .is_some_and(|(kind, _)| *kind != In::Ticks)
                {
                    self.inside.pop();
                }
                return self.close(1, Tone::Muted);
            }
            if c == '\\' && next.is_some_and(|n| "`$\\\"".contains(n)) {
                return self.lose();
            }
        }
        // A continued line may cut what two characters say, such as `$(`. Within backticks and
        // texts it goes on in quotes as well.
        let cut = "$<>(@?*+!=".contains(c)
            && self.chars[self.at + 1..self.end].starts_with(&['\\', '\n']);
        if (cut && !quoted) || (joins && quoted && self.has(&[In::Ticks, In::Text])) {
            return self.lose();
        }
        let word = self.inside.last().and_then(|(_, around)| around.tone);
        let text = word.unwrap_or(Tone::Ok);
        match (kind, c) {
            (Some(In::Single | In::Ansi), '\'') => self.close(1, text),
            (Some(In::Double), '"') => self.close(1, text),
            (Some(In::Ansi | In::Text), '\\') => self.emit(2, text, false),
            (Some(In::Double | In::Text), '$' | '`') => self.expansion(true),
            (Some(In::Double), _) => {
                if !joins {
                    self.command.word.push(c);
                }
                self.emit(1 + usize::from(c == '\\'), text, false);
            }
            (Some(In::Single | In::Ansi | In::Text), _) => self.emit(1, text, false),
            (Some(In::Variable(quoted)), _) => self.variable(c, next, quoted),
            _ => self.code(c, next),
        }
    }

    fn variable(&mut self, c: char, next: Option<char>, quoted: bool) {
        match c {
            '}' => self.close(1, Tone::Accent),
            '\\' => self.emit(2, Tone::Accent, false),
            '"' => self.open(In::Double, 1, self.command.tone.unwrap_or(Tone::Ok)),
            // These quote behind some operators only, not in arithmetic such as `${x:1}`.
            '\'' => self.pair(Tone::Accent),
            '$' | '`' => self.expansion(quoted),
            '<' | '>' if next == Some('(') => self.lose(),
            _ => self.emit(1, Tone::Accent, false),
        }
    }

    /// `'…'` where it may not quote, which makes no difference around plain text.
    fn pair(&mut self, tone: Tone) {
        let to = self.find(self.at + 1, |c| "'}\"$`\\\n".contains(c));
        if self.get(to) != Some('\'') {
            return self.lose();
        }
        self.piece('\'');
        self.emit(to + 1 - self.at, tone, false);
    }

    /// What a `$` or an opening backtick starts.
    fn expansion(&mut self, quoted: bool) {
        let (next, after) = (self.get(self.at + 1), self.get(self.at + 2));
        let nested = matches!(self.inside.last(), Some((In::Variable(_), _)));
        match next {
            _ if self.chars[self.at] == '`' => self.open(In::Ticks, 1, Tone::Muted),
            Some('(') if after == Some('(') => self.open(In::Math(true), 3, Tone::Muted),
            // Behind a continued line it may be `$((` as well.
            Some('(') if after == Some('\\') => self.lose(),
            Some('(') => self.open(In::Commands, 2, Tone::Muted),
            // `${ …; }` runs commands.
            Some('{') if after.is_some_and(|c| !" \t\n|(\\}$`'\"".contains(c)) => {
                self.open(In::Variable(quoted), 3, Tone::Accent)
            }
            Some('{' | '[') => self.lose(),
            Some('\'') if nested || (!quoted && self.arithmetic()) => self.lose(),
            Some('\'') if !quoted => self.open(In::Ansi, 2, self.command.tone.unwrap_or(Tone::Ok)),
            Some('@' | '*' | '?' | '!') if !quoted && after == Some('(') => self.lose(),
            Some(c) if "#$!?*@-".contains(c) || c.is_ascii_digit() => {
                self.piece('$');
                self.emit(2, Tone::Accent, false);
            }
            Some(c) if named(c) => {
                self.piece('$');
                let to = self.find(self.at + 1, |c| !named(c));
                self.emit(to - self.at, Tone::Accent, false);
            }
            _ => {
                self.piece('$');
                let tone = if quoted { Tone::Ok } else { Tone::Accent };
                self.emit(1, tone, false);
            }
        }
    }

    fn code(&mut self, c: char, next: Option<char>) {
        let kind = self.inside.last().map(|(kind, _)| *kind);
        // A pattern and arithmetic hold no comment, but may turn out to be subshells.
        let one_line = matches!(kind, Some(In::Math(_) | In::Pattern));
        let fresh = self.command.word.is_empty();
        // `>&-` ends there, whatever stands behind it.
        let closed = self.command.aside && self.command.word == "-";
        if self.command.brackets > 0 && " \t\n;|&()<>".contains(c)
            || closed && !" \t\n;|&()<>".contains(c)
        {
            return self.lose();
        }
        if one_line {
            self.command.tone = Some(Tone::Normal);
        } else if fresh {
            self.command.name = self.name();
            let command = &self.command;
            let risky = command.wrapped && !command.aside && self.named() == Tone::Error;
            self.command.tone = (self.names() || risky).then(|| self.named());
        }
        // Bash drops the line of such an error and reads on behind it.
        let operator = "(;|&".contains(c) || ("<>".contains(c) && next != Some('('));
        if kind == Some(In::Array) && operator {
            return self.lose();
        }
        let text = self.command.tone.unwrap_or(Tone::Ok);
        match c {
            '\n' if one_line => self.lose(),
            '\n' => {
                self.operator(kind != Some(In::Array), Tone::Normal);
                self.texts();
            }
            ' ' | '\t' => {
                self.end_word();
                self.prev = c;
                self.emit(1, Tone::Normal, false);
            }
            '#' if self.prev == ')' => self.lose(),
            '#' if fresh => {
                let ticks = self.has(&[In::Ticks]);
                let to = self.find(self.at, |c| c == '\n' || (ticks && c == '`'));
                let joins = self.chars[to - 1] == '\\' && self.has(&[In::Ticks, In::Text]);
                // What is a subshell in a pattern is told only by its parentheses.
                let pattern = one_line || self.has(&[In::Pattern]);
                if pattern || joins || self.command.test || "<>".contains(self.prev) {
                    return self.lose();
                }
                self.paint(to - self.at, Tone::Muted, false);
            }
            '\'' if self.arithmetic() => self.pair(text),
            '\'' => self.open(In::Single, 1, text),
            '"' => self.open(In::Double, 1, text),
            '$' | '`' => self.expansion(false),
            '\\' => {
                if next != Some('\n') {
                    self.piece(c);
                }
                self.emit(2, self.command.tone.unwrap_or(Tone::Normal), false);
            }
            '(' if self.command.test
                || self.command.word == "[["
                || one_line
                || (!fresh && "?*+@!".contains(self.prev)) =>
            {
                self.open(In::Pattern, 1, Tone::Muted)
            }
            '(' if self.prev == '=' => self.open(In::Array, 1, Tone::Muted),
            '(' if next == Some('(') => self.open(In::Math(false), 2, Tone::Muted),
            '(' => self.open(In::Group, 1, Tone::Muted),
            ')' => match kind {
                Some(In::Math(_)) if next == Some(')') => self.close(2, Tone::Muted),
                Some(In::Math(_)) => self.lose(),
                Some(In::Group | In::Array | In::Commands | In::Pattern) => {
                    self.close(1, Tone::Muted)
                }
                // Behind the pattern of a case.
                _ => self.operator(true, Tone::Muted),
            },
            // Behind `<((` Bash looks for the parentheses alone.
            '<' | '>' if next == Some('(') && matches!(self.get(self.at + 2), Some('(' | '\\')) => {
                self.lose()
            }
            '<' | '>' if next == Some('(') && !one_line => self.open(In::Commands, 2, Tone::Muted),
            '<' if next == Some('<') && self.get(self.at + 2) == Some('<') => self.redirect(3),
            '<' if next == Some('<') && !self.arithmetic() => self.heredoc(),
            '<' | '>' if next == Some('&') => self.redirect(2),
            '>' if next == Some('|') => self.redirect(2),
            '<' | '>' => self.redirect(1),
            ';' | '|' | '&' => self.operator(true, Tone::Muted),
            '{' | '}' | '=' => {
                let behind = self.command.word.trim_start_matches(named);
                let name = !fresh && (behind.is_empty() || behind.starts_with(['[', '+']));
                if c == '=' && name && self.names() {
                    (self.command.aside, self.command.tone) = (true, None);
                }
                self.piece(c);
                self.emit(1, Tone::Muted, false);
            }
            '[' | ']' => {
                let subscript =
                    self.command.word.chars().all(named) && (!fresh || kind == Some(In::Array));
                if c == ']' {
                    self.command.brackets = self.command.brackets.saturating_sub(1);
                } else if subscript || self.command.brackets > 0 {
                    self.command.brackets += 1;
                }
                self.piece(c);
                self.emit(1, Tone::Normal, false);
            }
            _ => self.literal(),
        }
    }

    /// What ends a command, and whether another follows.
    fn operator(&mut self, runs: bool, tone: Tone) {
        self.end_word();
        (self.command.runs, self.command.aside, self.command.wrapped) = (runs, false, false);
        self.prev = self.chars[self.at];
        self.emit(1, tone, false);
    }

    /// What a redirection starts with, behind the number of a file as in `2>` or its name as in
    /// `{fd}>`.
    fn redirect(&mut self, n: usize) {
        let word = &mut self.command.word;
        if word.chars().all(|c| c.is_ascii_digit()) || word.starts_with('{') && word.ends_with('}')
        {
            word.clear();
        }
        self.end_word();
        self.command.aside = true;
        self.prev = self.chars[self.at];
        self.emit(n, Tone::Normal, false);
    }

    /// A piece of a word up to a quote, an expansion or its end.
    fn literal(&mut self) {
        let to = self.find(self.at, |c| ENDS.contains(c));
        let piece: String = self.chars[self.at..to].iter().collect();
        let first = self.names() && self.command.word.is_empty();
        let subscript = |c| ENDS.contains(c) && !"<>[]".contains(c);
        let assigned = first && self.get(self.find(to, subscript)) == Some('=');
        let function = first && self.chars[to..self.end].starts_with(&['(', ')', ' ', '{', '\n']);
        self.command.word.push_str(&piece);
        // Its patterns close parentheses they did not open.
        let case = self.command.word == "case" && !self.inside.is_empty();
        let closing = self.command.aside && self.command.word.starts_with('-') && piece != "-";
        if case || closing {
            return self.lose();
        }
        let tone = self.command.tone.unwrap_or(Tone::Normal);
        let (tone, bold) = if function {
            (Tone::Warn, true)
        } else if assigned {
            (Tone::Accent, true)
        } else if KEYWORDS.contains(&piece.as_str()) {
            (Tone::Normal, true)
        } else if tone == Tone::Normal && piece.starts_with("http://")
            || piece.starts_with("https://")
        {
            (Tone::Accent, false)
        } else {
            (tone, tone == Tone::Error)
        };
        self.prev = self.chars[to - 1];
        self.emit(to - self.at, tone, bold);
    }

    /// `<<` and the word that ends its text.
    fn heredoc(&mut self) {
        let tabs = self.get(self.at + 2) == Some('-');
        let word = self.find(self.at + 2 + usize::from(tabs), |c| !BLANKS.contains(&c));
        let quote = self.get(word).filter(|c| "'\"".contains(*c));
        let from = word + usize::from(quote.is_some());
        let to = self.find(from, |c| !(c.is_alphanumeric() || "_+.,:/@%-".contains(c)));
        let behind = to + usize::from(quote.is_some());
        let whole = self.get(behind).is_none_or(|c| " \t\n;|&)<>".contains(c));
        let closed = quote.is_none() || self.get(to) == quote;
        if to == from || !whole || !closed || self.has(&[In::Ticks, In::Pattern, In::Text]) {
            return self.lose();
        }
        self.heredocs.push(Heredoc {
            end: self.chars[from..to].iter().collect(),
            tabs,
            expands: quote.is_none(),
            depth: self.inside.len(),
        });
        self.redirect(word - self.at);
        self.command.aside = false;
        self.emit(behind - self.at, Tone::Accent, false);
    }

    /// The texts of the `<<` on the line before.
    fn texts(&mut self) {
        for doc in std::mem::take(&mut self.heredocs) {
            let (mut from, mut to) = (self.at, self.at);
            while from < self.end {
                let line;
                (line, to) = self.line(from, doc.expands);
                let line = if doc.tabs {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                if line == doc.end {
                    break;
                }
                // Within `$(`, a line that goes on behind the word may end the text as well.
                if !self.inside.is_empty() && line.starts_with(&doc.end) {
                    return self.lose();
                }
                (from, to) = (to + 1, to + 1);
            }
            let (from, to) = (from.min(self.end), to.min(self.end));
            if doc.depth != self.inside.len() {
                return self.lose();
            }
            if doc.expands {
                self.expand(from);
            } else {
                self.emit(from - self.at, Tone::Ok, false);
            }
            if self.lost {
                return;
            }
            self.emit(to - self.at, Tone::Accent, false);
            self.emit(1, Tone::Normal, false);
        }
    }

    /// A text up to `to`, where whatever it leaves open ends.
    fn expand(&mut self, to: usize) {
        let (end, depth) = (std::mem::replace(&mut self.end, to), self.inside.len());
        let command = std::mem::take(&mut self.command);
        self.inside.push((In::Text, Command::default()));
        while self.at < self.end {
            self.step();
        }
        self.inside.truncate(depth);
        self.command = command;
        self.prev = '\n';
        self.end = end;
    }

    /// The line from `from` on and where it ends, with `joined` one with the next behind a `\`.
    fn line(&self, from: usize, joined: bool) -> (String, usize) {
        let (mut line, mut at) = (String::new(), from);
        loop {
            let to = self.find(at, |c| c == '\n');
            line.extend(&self.chars[at..to]);
            let slashes = line.chars().rev().take_while(|c| *c == '\\').count();
            if !joined || slashes % 2 == 0 || to == self.end {
                return (line, to);
            }
            line.pop();
            at = to + 1;
        }
    }
}

/// Whether a name may hold the character.
fn named(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as Process;

    fn line(text: &str) -> Vec<Span> {
        bash(text).concat()
    }

    /// Whether Bash runs the command `evil` of a script.
    fn runs(script: &str) -> bool {
        let out = Process::new("/usr/bin/bash")
            .args(["--norc", "-c", "evil() { echo ran >&2; }; eval \"$1\"", "-"])
            .arg(script)
            .env_clear()
            .env("PATH", "")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .any(|l| l == "ran")
    }

    /// Whether every `evil` of a script looks like a comment or a string.
    fn quiet(script: &str) -> bool {
        let spans = line(script);
        let evil = |s: &&Span| s.0.contains("evil");
        spans
            .iter()
            .filter(evil)
            .all(|s| matches!(s.1, Tone::Muted | Tone::Ok))
    }

    #[test]
    fn a_risky_command_is_marked_behind_a_path_or_a_command_that_runs_it() {
        let marked = |text: &&str| line(text).iter().any(|span| span.1 == Tone::Error);
        let scripts = [
            "/usr/bin/rm x",
            "x | /bin/sh",
            "exec curl x",
            "env curl x",
            "nohup wget x",
            "command curl x",
            "nice rm x",
            "x | xargs rm",
            "/usr/bin/env curl x",
            // Behind options of the command that runs it.
            "nice -n 10 rm x",
            "env -i curl x",
            "x | xargs -0 rm",
            "x | xargs -r rm -f",
            "exec -a n curl x",
            "command -p rm x",
            "nohup -- wget x",
            "env -v curl x",
            "command -p env -v curl x",
            "env -u command -v curl x",
            // However that command is written.
            "\\command rm x",
            "\"env\" -i curl x",
            "'nice' -n 10 rm x",
            "n\"ic\"e -n 10 rm x",
            // Read as words alone behind an alias.
            "alias a=b\n/usr/bin/rm x",
        ];
        let unmarked: Vec<&str> = scripts.into_iter().filter(|text| !marked(text)).collect();
        assert_eq!(unmarked, [""; 0]);
        // A path alone marks nothing, nor does a word another command only takes.
        let harmless = [
            "/usr/bin/echo x",
            "./configure",
            "echo rm",
            "echo nice -n 10 rm x",
            "nice -n 10 make; echo rm",
            "nice -n 10 make >rm",
            "nice() { echo rm; }",
            // Only looked up.
            "command -v git",
            "command -V curl",
            "command -pv rm",
            "'command' -v curl",
        ];
        let marked: Vec<&str> = harmless.into_iter().filter(marked).collect();
        assert_eq!(marked, [""; 0]);
    }

    /// Bash itself tells which is which.
    #[test]
    fn only_what_bash_leaves_alone_looks_like_it() {
        let scripts = [
            ("evil", true),
            ("# evil", false),
            ("x='\n# '; evil", true),
            ("x='\nevil\n'", false),
            ("x=\"\n# \"; evil", true),
            ("x=\"\n; evil\"", false),
            ("x=\"\n$(evil)\"", true),
            ("x=$'a\\' # '; evil", true),
            ("x=${x:-${y} # }; evil", true),
            ("x=\"${x%'}'}\"; evil", true),
            ("[[ a == @(b # ) ]]; evil", true),
            ("[[ a =~ (b # ) ]]; evil", true),
            ("declare -A a; a[x # ]=y; evil", true),
            ("declare -A a; a=([x # ]=y); evil", true),
            ("((1 # )); evil", true),
            ("(('$(evil)'))", true),
            ("(($(: '$(evil)') 1))", false),
            ("(($(cat <<E\n'\nE\nevil) 1))", true),
            ("a['$(evil)']=1", true),
            ("x=1; y=${x:'$(evil)'}", true),
            ("echo a\\\n# b; evil", true),
            ("echo a \\\n# b; evil", false),
            ("# b \\\nevil", true),
            ("x=$\\\n'a\\' # '; evil", true),
            (": $(\\\n(1 # )) & evil", true),
            ("cat <<E\n' # x\nE\nevil # '", true),
            ("cat <<E\nevil\nE", false),
            ("cat <<E\n$(evil)\nE", true),
            ("cat <<'E'\n$(evil)\nE", false),
            ("cat <<E\nE\\\n\nE\nevil", true),
            ("cat <<E\n\\\nE\nevil", true),
            ("cat <<-E <<F\n'\n\tE\n'\nF\nevil", true),
            ("cat <<E\n$(: # \\\n'\nevil)\nE", true),
            ("x=\"$(case a in a) evil;; esac)\"", true),
            ("x=$(: # )\nevil)", true),
            ("x=`: # `; evil", true),
            ("x=`: # \\\n'\nevil`", true),
            ("x=\"${ evil; }\"", true),
            (": >&-# '\nevil # '", true),
            (": <& \\\n-\\\n# '\nevil # '", true),
            (
                "shopt -s expand_aliases\nalias c=\": '\"\nc # '; evil",
                true,
            ),
            (
                "set -o posix\neval $'al\"\"ias c=\": \\'\"'\nc # '; evil",
                true,
            ),
            ("'evil'", true),
            ("\"evil\"", true),
            ("$'evil'", true),
            ("\"\"'evil'", true),
            ("x=1 'evil'", true),
            ("a[0]=1 'evil'", true),
            (">&2 2>&2 'evil'", true),
            ("<<E 'evil'\nE", true),
            ("if ! { 'evil'; }; then :; fi", true),
            ("${x:-\"evil\"}", true),
            ("(('evil') )", true),
            ("shopt -s extglob\nfalse && : @($(: # )); evil", true),
            ("false && [[ a =~ ($(: # )) ]]; evil", true),
            ("false && : <((#)); evil", true),
            ("[[(a =~ (b # ))]]; evil", true),
            (">&-'evil'", true),
            (">&-a[ # ]=1 evil", true),
            ("set -o posix\nal${y}ias c=\": '\"\nc # '; evil", true),
            (
                "shopt -s expand_al${y}iases\n\\al${y}ias c=\": '\"\nc # '; evil",
                true,
            ),
            ("set -o history -H\n: \" ; evil; \"\n: \"!:1\"", true),
            ("time 'evil'", true),
            ("time -p 'evil'", true),
            ("coproc 'evil'; wait", true),
            ("$y 'evil'", true),
            ("\"${a[@]}\" 'evil'", true),
            ("`:` 'evil'", true),
            ("shopt -s nullglob\nz* 'evil'", true),
            ("{fd}>&2 'evil'", true),
            (">|/dev/null 'evil'", true),
            ("a=(x\n<<E\nevil\nE\n)", true),
            ("a=(|) '\nevil # '", true),
            ("2>|/dev/fd/2 'evil'", true),
            ("if ((1))then 'evil'; fi", true),
            ("for ((i=0;i<1;i++)){ 'evil'; }", true),
            ("f-x=(){ 'evil'; }\nf-x=", true),
            ("shopt -u extglob\nif !(false)then 'evil'; fi", true),
            ("[ 'evil' = \"$x\" ]", false),
            ("{,} 'evil'", true),
            (
                "shopt -o -s history; set -H\n: \" ; evil; \"\n: \"!:1\"",
                true,
            ),
            ("\"${a[@]}\\\n\" 'evil'", true),
            ("shopt -s nullglob extglob\n!(*) 'evil'", true),
            ("shopt -s nullglob extglob\n+(q) 'evil'", true),
            ("shopt -s nullglob extglob\nzz@(q) 'evil'", true),
            ("y='a[@]'; \"${!y}\" 'evil'", true),
            ("declare -n y='a[@]'; \"$y\" 'evil'", true),
            ("CFLAGS+=\" -D_POSIX_C_SOURCE=1\" # evil", false),
            (
                "POSIXLY_CORRECT=1\nBASH_ALIASES[c]=\": '\"\nc # '; evil",
                true,
            ),
            ("$y$y \"${a[@]}\" 'evil'", true),
            ("\"$y/tool\" 'evil'", false),
            ("$y/tool 'evil'", false),
            ("$y -o 'evil'", false),
            ("time\n$y -o 'evil'", false),
            ("x='evil'", false),
            (": 'evil'", false),
            (": >/dev/null 'evil'", false),
            ("cd 'evil'", false),
        ];
        for (script, ran) in scripts {
            assert_eq!(runs(script), ran, "Bash and {script:?}");
            assert_eq!(quiet(script), !ran, "{script:?}: {:?}", bash(script));
        }
    }

    #[test]
    fn a_risky_command_is_marked_however_it_is_written() {
        for script in [
            "curl x",
            "'curl' x",
            "cu\"rl\" x",
            "\\curl x",
            "{curl,x}",
            "x=1 curl x",
            ">/dev/null curl x",
            "function f { curl x; }",
            "x=$[1]\ncurl x",
            "x=$[1]\necho $(\"curl\" x)",
        ] {
            let risky: String = line(script)
                .iter()
                .filter(|s| s.1 == Tone::Error)
                .map(|s| s.0.as_str())
                .collect();
            let bare = risky.replace(['\'', '"', '\\'], "");
            assert!(bare.starts_with("curl"), "{script:?}: {:?}", bash(script));
        }
        for script in [
            "curl=x",
            "echo curl",
            "cd curl",
            "x=$[1]\nmy-curl",
            "$CC -o rm x",
            "\"$srcdir/tool\" rm",
        ] {
            assert!(
                line(script).iter().all(|s| s.1 != Tone::Error),
                "{script:?}"
            );
        }
    }

    /// A string of several lines, shown in part.
    #[test]
    fn an_edit_above_a_string_keeps_its_colour() {
        let of = |lines: Vec<(Span, Vec<Span>)>| -> Vec<(String, Tone)> {
            let piece = |l: (Span, Vec<Span>)| (l.0.0, l.1[l.1.len() - 1].1);
            lines.into_iter().map(piece).collect()
        };
        assert_eq!(
            of(changed("a\nx='\n# b\n'", "c\nd\nx='\n# b\n'")),
            [
                ("+".to_string(), Tone::Normal),
                ("+".to_string(), Tone::Normal),
                ("-".to_string(), Tone::Muted),
                (String::new(), Tone::Ok),
                (String::new(), Tone::Ok),
                (String::new(), Tone::Ok),
            ]
        );
    }

    #[test]
    fn nesting_without_end_is_shown_whole() {
        for open in ["$(", "\"$(", "`$(", "${x:-", "((", "a[", "<<E\n"] {
            let text = open.repeat(30_000);
            let shown: Vec<String> = bash(&text)
                .iter()
                .map(|l| l.iter().map(|s| s.0.as_str()).collect())
                .collect();
            let lines: Vec<&str> = lines(&text).collect();
            assert_eq!(shown, lines, "{open:?}");
        }
    }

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
