//! A page of facts with its actions underneath. The facts scroll, the actions stay.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style as Cell;
use std::sync::LazyLock;
use ttf_parser::Face;

use super::draw::{cut, put, scrollbar, waiting, width, wrap};
use super::highlight::push;
use super::icon;
use super::list::{Lead, List, Picked, Row, draw_row};
use super::style::{Glyphs, UNICODE};
use super::{Ctx, Does, Flow, Key, Loaded, Nav, Style, Tone};
use crate::i18n::t;
use crate::ops::Op;
use crate::run::Failure;

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Field(String, String, Tone),
    Text(String, Tone),
    Heading(String),
    /// Lines in their tone, cut with a mark at the edge.
    Code(Vec<(String, Tone)>),
    /// A line in pieces of their own tone, bold or not. One wider than the page goes on below.
    Styled(Vec<Span>),
    /// The lines of a file in full, with marks for what shows nothing. Each has a margin, where no
    /// file can write, for the sign of a diff and for a line that goes on below.
    File(Vec<(Span, Vec<Span>)>),
    /// A row as lists draw it: the lead column, the label and the detail on the right, both in
    /// pieces of their own tone. The detail gives way at its front, where a change says least.
    Row(Lead, Vec<(String, Tone)>, Vec<(String, Tone)>),
    /// Text beside the lead column, wrapped under itself.
    Note(Lead, String, Tone),
    /// A field beside the lead column, its value wrapped under itself.
    Fact(Lead, String, String),
    Blank,
}

/// What is done or in order, the same on every page: a check, then the sentence.
pub fn done(text: impl Into<String>) -> Block {
    Block::Note(Lead::Icon(icon::DONE, Tone::Ok), text.into(), Tone::Normal)
}

/// Draws facts without actions, for a page that has nothing else to show.
pub fn show(body: Vec<Block>, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
    let mut d = Detail::default();
    d.set(body, Vec::new());
    d.draw(area, buf, ctx);
}

pub struct Act {
    pub label: String,
    /// What it does, as the footer names it while the row has the cursor.
    pub does: Does,
    pub icon: Option<&'static str>,
    /// What the action is about, on the right: a count, a size.
    pub note: Option<(String, Tone)>,
    /// Shown, but not available, and the reason next to it.
    pub unavailable: Option<String>,
    pub go: Box<dyn FnMut(&mut Ctx) -> Flow>,
}

impl Act {
    pub fn new(label: impl Into<String>, go: impl FnMut(&mut Ctx) -> Flow + 'static) -> Act {
        Act {
            label: label.into(),
            does: Does::Run,
            icon: None,
            note: None,
            unavailable: None,
            go: Box::new(go),
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Act {
        self.icon = Some(icon);
        self
    }

    pub fn note(mut self, text: impl Into<String>, tone: Tone) -> Act {
        self.note = Some((text.into(), tone));
        self
    }

    pub fn unless(mut self, reason: Option<String>) -> Act {
        self.unavailable = reason;
        self
    }

    pub fn does(mut self, does: Does) -> Act {
        self.does = does;
        self
    }
}

#[derive(Default)]
pub struct Detail {
    pub body: Vec<Block>,
    /// The leading blocks that stay while the rest scrolls.
    pinned: usize,
    acts: Vec<Act>,
    list: List<usize>,
    scroll: usize,
    page: usize,
    /// The facts are longer than their room, as last drawn.
    overflow: bool,
}

impl Detail {
    pub fn set(&mut self, body: Vec<Block>, acts: Vec<Act>) {
        self.body = body;
        let rows = acts
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let row = Row::new(i, a.label.clone());
                let row = match a.icon {
                    Some(icon) => row.icon(icon, Tone::Normal),
                    None => row,
                };
                match (&a.unavailable, &a.note) {
                    (Some(reason), _) => row.detail(reason.clone(), Tone::Muted),
                    (None, Some((text, tone))) => row.detail(text.clone(), *tone),
                    (None, None) => row,
                }
                .dim(a.unavailable.is_some())
            })
            .collect();
        self.list.set(rows);
        self.acts = acts;
    }

    /// Keeps the head, up to the first blank block, at the top while the rest scrolls.
    pub fn pin_head(&mut self) {
        self.pinned = self
            .body
            .iter()
            .position(|b| *b == Block::Blank)
            .map_or(0, |at| at + 1);
    }

    pub fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        // One action leaves nothing to choose.
        let scroll_only = self.acts.len() <= 1;
        match key.nav(false) {
            Some(Nav::PageUp) => self.scroll = self.scroll.saturating_sub(self.page.max(1)),
            Some(Nav::PageDown) => self.scroll += self.page.max(1),
            // The wheel scrolls the facts also where the arrows choose an action.
            Some(Nav::Up) if scroll_only || key == Key::WheelUp => {
                self.scroll = self.scroll.saturating_sub(1)
            }
            Some(Nav::Down) if scroll_only || key == Key::WheelDown => self.scroll += 1,
            Some(Nav::Top) if scroll_only => self.scroll = 0,
            Some(Nav::Bottom) if scroll_only => self.scroll = usize::MAX / 2,
            _ => {
                return match self.list.key(key) {
                    Picked::Open(i) => {
                        let act = &mut self.acts[i];
                        if act.unavailable.is_some() {
                            Flow::Stay
                        } else {
                            ctx.action = Some(act.label.clone());
                            let flow = (act.go)(ctx);
                            ctx.action = None;
                            flow
                        }
                    }
                    Picked::Used => Flow::Stay,
                    Picked::Ignored => Flow::Ignored,
                };
            }
        }
        Flow::Stay
    }

    /// The lines the facts and the actions take at this width.
    pub fn height(&self, width: u16, ctx: &Ctx) -> u16 {
        render(&self.body, width as usize, ctx).len() as u16 + self.acts_height()
    }

    /// The lines of the actions, with the blank above them.
    fn acts_height(&self) -> u16 {
        if self.acts.is_empty() {
            0
        } else {
            self.acts.len() as u16 + 1
        }
    }

    pub fn hints(&self) -> Vec<(&'static str, Does)> {
        let mut h = Vec::new();
        let choose = self.acts.len() > 1;
        match (choose, self.overflow) {
            (true, _) => h.push(("↑↓", Does::Choose)),
            (false, true) => h.push(("↑↓", Does::Scroll)),
            (false, false) => {}
        }
        let at = self.list.selected().and_then(|r| r.id).unwrap_or(0);
        if let Some(act) = self.acts.get(at).filter(|a| a.unavailable.is_none()) {
            h.push(("⏎", act.does));
        }
        if choose && self.overflow {
            h.push(("⇞⇟", Does::Scroll));
        }
        h.push(("esc", Does::Back));
        h
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let body_height = area.height.saturating_sub(self.acts_height()) as usize;
        let pinned = self.pinned.min(self.body.len());
        // One column for the labels of the head and the rest.
        let labels = label_width(&self.body, area.width as usize);
        let head = render_part(&self.body[..pinned], area.width as usize, ctx, labels);
        let lines = render_part(&self.body[pinned..], area.width as usize, ctx, labels);
        let head_height = head.len().min(body_height);
        let rest_height = body_height - head_height;
        self.page = rest_height.saturating_sub(1);
        self.scroll = self.scroll.min(lines.len().saturating_sub(rest_height));
        self.overflow = lines.len() > rest_height;
        let column = head
            .iter()
            .chain(&lines)
            .any(|l| matches!(l, Line::Row(lead, ..) if lead.shows(s)));
        let shown = head
            .iter()
            .take(head_height)
            .chain(lines.iter().skip(self.scroll).take(rest_height));
        for (n, line) in shown.enumerate() {
            let y = area.y + n as u16;
            match line {
                Line::Spans(spans) => {
                    let mut x = area.x;
                    for (text, tone, bold) in spans {
                        let style = if *bold { s.bold(*tone) } else { s.tone(*tone) };
                        x = put(buf, x, y, text, area.right().saturating_sub(x), style);
                    }
                }
                Line::Row(lead, label, detail) => {
                    fn styled<'a>(pieces: &'a [(String, Tone)], s: &Style) -> Vec<(&'a str, Cell)> {
                        pieces
                            .iter()
                            .map(|(text, tone)| (text.as_str(), s.tone(*tone)))
                            .collect()
                    }
                    draw_row(
                        buf,
                        area,
                        y,
                        (*lead, column),
                        &styled(label, s),
                        (&styled(detail, s), true),
                        ctx,
                    )
                }
            }
        }
        let rest = Rect::new(
            area.x,
            area.y + head_height as u16,
            area.width,
            rest_height as u16,
        );
        scrollbar(buf, rest, lines.len(), self.scroll, ctx);
        if !self.acts.is_empty() {
            let rows = (self.acts.len() as u16).min(area.height);
            self.list.draw(
                Rect::new(area.x, area.y + area.height - rows, area.width, rows),
                buf,
                ctx,
            );
        }
    }
}

pub type Span = (String, Tone, bool);

enum Line {
    Spans(Vec<Span>),
    Row(Lead, Vec<(String, Tone)>, Vec<(String, Tone)>),
}

/// The column the fields' labels take: the widest, up to a third of the width.
fn label_width(body: &[Block], w: usize) -> usize {
    body.iter()
        .filter_map(|b| match b {
            Block::Field(l, ..) | Block::Fact(_, l, _) => Some(width(l)),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .min(w / 3)
}

/// The blocks as screen lines of the given width.
fn render(body: &[Block], w: usize, ctx: &Ctx) -> Vec<Line> {
    render_part(body, w, ctx, label_width(body, w))
}

/// Part of a body, its labels in the column of the whole.
fn render_part(body: &[Block], w: usize, ctx: &Ctx, label_width: usize) -> Vec<Line> {
    let mark = ctx.style.glyphs.ellipsis;
    let mut out: Vec<Line> = Vec::new();
    for block in body {
        match block {
            Block::Field(label, value, tone) => {
                out.extend(field(label, value, w, label_width, mark).into_iter().map(
                    |(head, line)| {
                        Line::Spans(vec![(head, Tone::Muted, false), (line, *tone, false)])
                    },
                ))
            }
            Block::Fact(lead, label, value) => {
                let lines = field(label, value, w.saturating_sub(3), label_width, mark);
                for (i, (head, line)) in lines.into_iter().enumerate() {
                    let lead = if i == 0 { *lead } else { Lead::None };
                    let label = vec![(head, Tone::Muted), (line, Tone::Normal)];
                    out.push(Line::Row(lead, label, Vec::new()));
                }
            }
            Block::Text(text, tone) => out.extend(
                wrap(text, w)
                    .into_iter()
                    .map(|l| Line::Spans(vec![(l, *tone, false)])),
            ),
            Block::Heading(text) => out.extend(
                wrap(text, w)
                    .into_iter()
                    .map(|l| Line::Spans(vec![(l, Tone::Normal, true)])),
            ),
            Block::Code(lines) => out.extend(
                lines
                    .iter()
                    .map(|(l, tone)| Line::Spans(vec![(cut(&untab(l), w, mark), *tone, false)])),
            ),
            Block::Styled(spans) => out.extend(fold(spans, w).into_iter().map(Line::Spans)),
            Block::File(lines) => {
                let glyphs = ctx.style.glyphs;
                let wrapped = (glyphs.wrapped.to_string(), Tone::Muted, false);
                for (sign, line) in lines {
                    let rows = fold(&visible(line, glyphs), w.saturating_sub(2));
                    for (i, mut row) in rows.into_iter().enumerate() {
                        let (mark, tone, bold) = if i == 0 { sign } else { &wrapped };
                        row.insert(0, (format!("{mark:<2}"), *tone, *bold));
                        out.push(Line::Spans(row));
                    }
                }
            }
            Block::Row(lead, label, detail) => {
                out.push(Line::Row(*lead, label.clone(), detail.clone()))
            }
            // The text starts where a row's label does, as list rows have it.
            Block::Note(lead, text, tone) => {
                for (i, line) in wrap(text, w.saturating_sub(3)).into_iter().enumerate() {
                    let lead = if i == 0 { *lead } else { Lead::None };
                    out.push(Line::Row(lead, vec![(line, *tone)], Vec::new()));
                }
            }
            Block::Blank => out.push(Line::Spans(Vec::new())),
        }
    }
    out
}

/// A field's lines of the given width: the label in its column on the first, the value wrapped
/// beside it. A label wider than its column takes a line of its own, the value under it.
fn field(
    label: &str,
    value: &str,
    w: usize,
    label_width: usize,
    mark: &str,
) -> Vec<(String, String)> {
    let room = w.saturating_sub(label_width + 2).max(1);
    let blank = " ".repeat(label_width + 2);
    let mut lines: Vec<(String, String)> = wrap(value, room)
        .into_iter()
        .map(|line| (blank.clone(), line))
        .collect();
    match lines.first_mut() {
        Some((head, _)) if width(label) <= label_width => {
            *head = format!("{label}{}", &blank[width(label)..]);
        }
        _ => lines.insert(0, (cut(label, w, mark), String::new())),
    }
    lines
}

/// Tabs as spaces to the next stop of eight, as a terminal sets them: a cell grid drops them as
/// control characters.
fn untab(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    for c in text.chars() {
        if c == '\t' {
            let n = 8 - column % 8;
            out.extend(std::iter::repeat_n(' ', n));
            column += n;
        } else {
            out.push(c);
            column += width(c.encode_utf8(&mut [0; 4]));
        }
    }
    out
}

/// A line of a file with nothing in it unseen, as `signs` says.
pub(super) fn visible(line: &[Span], glyphs: &Glyphs) -> Vec<Span> {
    let text: String = line.iter().map(|(text, ..)| text.as_str()).collect();
    let mut signs = signs(&text, glyphs).into_iter();
    let mut out = Vec::new();
    for (piece, tone, bold) in line {
        for sign in signs.by_ref().take(piece.chars().count()) {
            let (tone, bold) = sign.mark.unwrap_or((*tone, *bold));
            push(&mut out, &sign.text, tone, bold);
        }
    }
    out
}

/// What stands for a character of a line.
pub(super) struct Sign {
    text: String,
    pub cells: usize,
    /// The tone where it is not the character itself.
    mark: Option<(Tone, bool)>,
}

/// The signs of a line, one for each character: a tab and a blank at the end as their marks, a
/// hidden character and one that passes for another as its code point.
pub(super) fn signs(text: &str, glyphs: &Glyphs) -> Vec<Sign> {
    let end = text.trim_end_matches(' ').len();
    let twins = twins(text);
    let mut column = 0;
    let sign = |(at, c): (usize, char)| {
        let warn = Some((Tone::Warn, true));
        let (text, cells, mark) = if c == '\t' {
            let cells = 8 - column % 8;
            let tab = format!("{:<cells$}", glyphs.tab);
            (tab, cells, Some((Tone::Muted, false)))
        } else if c == ' ' && at >= end {
            (glyphs.blank.to_string(), 1, warn)
        } else if twins.binary_search(&at).is_ok() || hidden(c) {
            let mark = format!("<U+{:04X}>", c as u32);
            let cells = mark.len();
            (mark, cells, warn)
        } else {
            let text = c.to_string();
            let cells = width(&text);
            (text, cells, None)
        };
        column += cells;
        Sign { text, cells, mark }
    };
    text.char_indices().map(sign).collect()
}

/// Greek and Cyrillic letters the window's font draws as it draws a Latin one.
const TWINS: &str = "\
    \u{37f}\u{391}\u{392}\u{395}\u{396}\u{397}\u{399}\u{39a}\u{39c}\u{39d}\
    \u{39f}\u{3a1}\u{3a4}\u{3a5}\u{3a7}\u{3bf}\u{3f2}\u{3f3}\u{3f9}\u{3fa}\
    \u{405}\u{406}\u{408}\u{410}\u{412}\u{415}\u{41c}\u{41d}\u{41e}\u{420}\
    \u{421}\u{422}\u{425}\u{430}\u{435}\u{43e}\u{440}\u{441}\u{443}\u{445}\
    \u{455}\u{456}\u{458}\u{4ae}\u{4c0}\u{4cf}\u{501}\u{50c}\u{51a}\u{51b}\
    \u{51c}\u{51d}\
";

/// Where a line has a Greek or Cyrillic letter in a word that reads as Latin, as it has Latin
/// letters or only ones of `TWINS`, in order.
fn twins(text: &str) -> Vec<usize> {
    let twin = |c: char| TWINS.contains(c);
    let foreign = |c: char| matches!(c, '\u{370}'..='\u{52f}' | '\u{1c80}'..='\u{1c8f}' | '\u{1f00}'..='\u{1fff}' | '\u{a640}'..='\u{a69f}');
    let latin = |word: &&str| {
        let mut letters = word.chars().filter(|c| c.is_alphabetic());
        word.contains(|c: char| c.is_ascii_alphabetic()) || letters.all(twin)
    };
    let start = |word: &str| word.as_ptr() as usize - text.as_ptr() as usize;
    text.split(|c: char| !c.is_alphanumeric())
        .filter(latin)
        .flat_map(|word| {
            word.match_indices(foreign)
                .map(move |(at, _)| start(word) + at)
        })
        .collect()
}

/// Whether a character shows nothing, has no sign in the window's font, looks like another that
/// Bash reads, is a mark itself, or shares a cell with its neighbour, as the window draws only the
/// first character of a cell.
fn hidden(c: char) -> bool {
    if c.is_ascii() {
        return c.is_control();
    }
    static FONT: LazyLock<Face> =
        LazyLock::new(|| Face::parse(crate::ui::window::REGULAR, 0).expect("embedded font"));
    let private = matches!(c, '\u{e000}'..='\u{f8ff}');
    // To the eye a `;`, a backtick, a `/` three times, a `K`, a `-`, a `:` and a `\`.
    let twin = matches!(
        c,
        '\u{37e}'
            | '\u{1fef}'
            | '\u{2044}'
            | '\u{2215}'
            | '\u{2571}'
            | '\u{212a}'
            | '\u{2212}'
            | '\u{2236}'
            | '\u{2572}'
    );
    if private || twin || FONT.glyph_index(c).is_none() {
        return true;
    }
    let mut utf8 = [0; 4];
    let sign = &*c.encode_utf8(&mut utf8);
    let mark = [UNICODE.blank, UNICODE.tab].contains(&sign);
    let between = ratatui::text::Span::raw(format!("a{sign}{sign}a"));
    let shares = between.styled_graphemes(Cell::default()).count() < 4;
    mark || shares || c.is_whitespace() || width(sign) == 0
}

/// A line on as many screen lines as it takes, so none of it ends beyond the edge.
fn fold(line: &[Span], w: usize) -> Vec<Vec<Span>> {
    let (mut rows, mut row, mut used) = (Vec::new(), Vec::new(), 0);
    for (text, tone, bold) in line {
        for c in text.chars() {
            let mut utf8 = [0; 4];
            let sign = c.encode_utf8(&mut utf8);
            let cells = width(sign);
            if used > 0 && used + cells > w {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            push(&mut row, sign, *tone, *bold);
            used += cells;
        }
    }
    rows.push(row);
    rows
}

/// How a failure reads on any page: what happened, what to do, where exactly.
pub fn failure(f: &Failure) -> Vec<Block> {
    let mut b = vec![Block::Heading(f.headline())];
    let explanation = f.explanation();
    if !explanation.is_empty() {
        b.push(Block::Text(explanation, Tone::Normal));
    }
    b.push(Block::Blank);
    b.push(Block::Text(f.detail.clone(), Tone::Muted));
    if !f.tail.is_empty() {
        b.push(Block::Code(
            f.tail
                .iter()
                .rev()
                .take(8)
                .rev()
                .map(|l| (l.clone(), Tone::Muted))
                .collect(),
        ));
    }
    b.push(Block::Blank);
    b.push(Block::Text(
        crate::i18n::tf(
            "Log: {path}",
            &[("path", &crate::paths::shown(&crate::paths::log()))],
        ),
        Tone::Muted,
    ));
    b
}

/// The action that reads the page's value, which `op` reads, anew, off while something loads.
pub fn recheck(ctx: &Ctx, op: Op) -> Act {
    let busy = ctx.busy().then(|| t("checking").to_string());
    Act::new(t("Check again"), move |ctx: &mut Ctx| {
        ctx.recheck(op);
        Flow::Stay
    })
    .icon(icon::UPDATE)
    .does(Does::Reload)
    .unless(busy)
}

/// Draws the waiting or the failure of a value, and returns the value once there.
pub fn loaded<'a, T>(
    value: &'a Loaded<T>,
    area: Rect,
    buf: &mut Buffer,
    ctx: &Ctx,
) -> Option<&'a T> {
    if ctx.checking() {
        waiting(buf, area, t("Checking"), None, None, ctx);
        return None;
    }
    match value {
        Loaded::Ready(v) => Some(v),
        Loaded::Loading => {
            if ctx.page_waited() {
                waiting(buf, area, t("Loading"), None, None, ctx);
            }
            None
        }
        Loaded::Failed(f) => {
            show(failure(f), area, buf, ctx);
            None
        }
        Loaded::Missing(package) => {
            let text = crate::i18n::tf("Requires {package}.", &[("package", package)]);
            show(vec![Block::Text(text, Tone::Muted)], area, buf, ctx);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cells a screen line fills on a grid wider than any page.
    fn cells(line: &[Span]) -> usize {
        let mut buf = Buffer::empty(Rect::new(0, 0, 400, 1));
        let mut x = 0;
        for (text, ..) in line {
            x = put(&mut buf, x, 0, text, 400, Cell::default());
        }
        x as usize
    }

    fn texts(rows: &[Vec<Span>]) -> Vec<String> {
        let text = |row: &Vec<Span>| row.iter().map(|(text, ..)| text.as_str()).collect();
        rows.iter().map(text).collect()
    }

    #[test]
    fn code_wider_than_the_page_goes_on_below() {
        let piece = |text: &str, bold| {
            let tone = if bold { Tone::Accent } else { Tone::Normal };
            (text.to_string(), tone, bold)
        };
        let line = vec![piece("abcd", false), piece("efgh", true)];
        let rows = [
            vec![piece("abc", false)],
            vec![piece("d", false), piece("ef", true)],
            vec![piece("gh", true)],
        ];
        assert_eq!(fold(&line, 3), rows);
        assert_eq!(fold(&line, 8), [line]);
        assert_eq!(fold(&[], 3), [Vec::new()]);
        let wide = vec![piece("\u{6f22}\u{5b57}", false)];
        assert_eq!(texts(&fold(&wide, 1)), ["\u{6f22}", "\u{5b57}"]);
    }

    /// Signs a grid measures other than one cell each: wide ones, ones that join their neighbour,
    /// ones it drops, and one it drops between two that would join.
    #[test]
    fn folded_code_fits_the_page_and_loses_nothing() {
        let samples = [
            "pkgver=1                    ; evil",
            "\u{6f22}\u{5b57}\u{6f22}\u{5b57}\u{6f22}\u{5b57}x\u{6f22}",
            "\u{263a}\u{fe0f}\u{263a}\u{fe0f}\u{263a}\u{fe0f}\u{263a}\u{fe0f}evil",
            "\u{263a}\u{1}\u{fe0f}\u{263a}\u{1}\u{fe0f}\u{263a}\u{1}\u{fe0f}\u{263a}evil",
            "\u{644}\u{627}\u{644}\u{627}\u{644}\u{627}\u{644}\u{627}\u{644}\u{627}evil",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1f1e9}\u{1f1ea}\u{1f1e9}\u{1f1ea}\u{1f1e9}evil",
            "\u{2e3b}\u{2e3b}\u{2e3b}a\u{ff76}\u{ff9e}\u{ff76}\u{ff9e}e\u{301}e\u{301}\u{200b}\u{200b}evil",
            "a\u{1b}[2K\rb\u{7}c\u{202e}live\u{202c}",
            &format!("ab{}evil", "\u{903}".repeat(50)),
        ];
        for text in samples {
            let half = text.char_indices().nth(text.chars().count() / 2).unwrap().0;
            for w in 3..=40 {
                let line = vec![
                    (text[..half].to_string(), Tone::Normal, false),
                    (text[half..].to_string(), Tone::Accent, true),
                ];
                let shown = visible(&line, &UNICODE);
                let rows = fold(&shown, w);
                assert_eq!(texts(&rows).concat(), texts(&[shown]).concat());
                for row in &rows {
                    assert!((1..=w).contains(&cells(row)), "{text:?} at {w}: {row:?}");
                }
            }
        }
    }

    #[test]
    fn a_letter_that_passes_for_a_latin_one_is_marked() {
        let shown = |text: &str| {
            let line = [(text.to_string(), Tone::Normal, false)];
            texts(&[visible(&line, &UNICODE)]).concat()
        };
        for (text, marked) in [
            ("git.example.\u{43e}rg", "git.example.<U+043E>rg"),
            ("\u{441}\u{440} a b", "<U+0441><U+0440> a b"),
            ("x\u{410}1", "x<U+0410>1"),
            ("de\u{3bd}.org \u{43a}url", "de<U+03BD>.org <U+043A>url"),
            ("\u{212a}DE", "<U+212A>DE"),
            (
                "a.org\u{2571}b\u{2044}c\u{2215}d",
                "a.org<U+2571>b<U+2044>c<U+2215>d",
            ),
            ("\u{2212}x https\u{2236}//", "<U+2212>x https<U+2236>//"),
            // Words in Cyrillic and Greek.
            (
                "\u{43f}\u{43e}\u{438}\u{441}\u{43a} foo",
                "\u{43f}\u{43e}\u{438}\u{441}\u{43a} foo",
            ),
            (
                "\u{3bb}\u{3cc}\u{3b3}\u{3bf}",
                "\u{3bb}\u{3cc}\u{3b3}\u{3bf}",
            ),
        ] {
            assert_eq!(shown(text), marked);
        }
    }

    /// What a glyph is drawn from.
    #[derive(Default, PartialEq)]
    struct Outline(Vec<[f32; 6]>);

    impl ttf_parser::OutlineBuilder for Outline {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push([x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push([x, y, 1.0, 0.0, 0.0, 0.0]);
        }
        fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
            self.0.push([x, y, a, b, 2.0, 0.0]);
        }
        fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
            self.0.push([x, y, a, b, c, d]);
        }
        fn close(&mut self) {}
    }

    #[test]
    fn the_twins_are_those_of_the_font() {
        let font = Face::parse(crate::ui::window::REGULAR, 0).unwrap();
        let outline = |c: char| {
            let mut outline = Outline::default();
            font.outline_glyph(font.glyph_index(c)?, &mut outline)?;
            Some(outline)
        };
        let ascii: Vec<_> = ('!'..='~').filter_map(outline).collect();
        let same = |c: &char| outline(*c).is_some_and(|o| ascii.contains(&o));
        let twins: String = ('\u{80}'..='\u{ffff}').filter(same).collect();
        assert_eq!(twins, TWINS);
    }

    #[test]
    fn a_tab_behind_a_mark_ends_at_its_stop() {
        let line = [("\u{e0020}\tx".to_string(), Tone::Normal, false)];
        let shown = visible(&line, &UNICODE);
        assert_eq!(texts(&[shown]), ["<U+E0020>\u{2192}      x"]);
    }
}
