//! A page of facts with its actions underneath. The facts scroll, the actions stay.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style as Cell};

use super::list::{Lead, List, Row, draw_row};
use crate::i18n::t;
use crate::ops::Op;
use crate::run::Failure;
use crate::ui::draw::{cut, put, scrollbar, waiting, width, wrap};
use crate::ui::icon;
use crate::ui::signs::{Span, push, visible};
use crate::ui::style::Glyphs;
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Style, Tone};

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
    /// A text in the middle, bold or not.
    Centered(String, Tone, bool),
    /// Lines in the middle, each in a colour of its own.
    Picture(Vec<(String, Color)>),
    /// Groups of names and values on both sides of an axis, a blank line between the groups.
    Card(Vec<Vec<(String, String)>>),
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
    body: Vec<Block>,
    /// The leading blocks that stay while the rest scrolls.
    pinned: usize,
    /// The body as last rendered, kept while a frame asks for the same.
    lines: Option<Lines>,
    acts: Vec<Act>,
    list: List<usize>,
    scroll: usize,
    page: usize,
    /// The facts are longer than their room, as last drawn.
    overflow: bool,
}

impl Detail {
    pub fn set(&mut self, body: Vec<Block>, acts: Vec<Act>) {
        if self.body != body {
            self.body = body;
            self.lines = None;
        }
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
                return self.list.key(key).flow(|i| {
                    let act = &mut self.acts[i];
                    if act.unavailable.is_some() {
                        return Flow::Stay;
                    }
                    ctx.action = Some(act.label.clone());
                    let flow = (act.go)(ctx);
                    ctx.action = None;
                    flow
                });
            }
        }
        Flow::Stay
    }

    /// The lines the facts and the actions take at this width.
    pub fn height(&mut self, width: u16, ctx: &Ctx) -> u16 {
        let (body, glyphs) = (&self.body, ctx.style.glyphs);
        let lines = rendered(&mut self.lines, body, self.pinned, width.into(), glyphs);
        (lines.head.len() + lines.rest.len()) as u16 + self.acts_height()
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
        let (body, width) = (&self.body, area.width.into());
        let kept = rendered(&mut self.lines, body, self.pinned, width, s.glyphs);
        let (head, lines) = (&kept.head, &kept.rest);
        let head_height = head.len().min(body_height);
        let rest_height = body_height - head_height;
        self.page = rest_height.saturating_sub(1);
        let rest = Rect::new(
            area.x,
            area.y + head_height as u16,
            area.width,
            rest_height as u16,
        );
        self.scroll = ctx.dragged(rest).unwrap_or(self.scroll);
        self.scroll = self.scroll.min(lines.len().saturating_sub(rest_height));
        self.overflow = lines.len() > rest_height;
        let column = head
            .iter()
            .chain(lines)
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
                Line::Picture(line, color) => {
                    put(buf, area.x, y, line, area.width, s.base().fg(*color));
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

enum Line {
    Spans(Vec<Span>),
    Picture(String, Color),
    Row(Lead, Vec<(String, Tone)>, Vec<(String, Tone)>),
}

/// A body as screen lines, the pinned head and the rest, with all they depend on besides it.
struct Lines {
    width: usize,
    glyphs: &'static Glyphs,
    pinned: usize,
    head: Vec<Line>,
    rest: Vec<Line>,
}

/// The lines of `body`, those `kept` where they are of this width, head and set of glyphs.
fn rendered<'a>(
    kept: &'a mut Option<Lines>,
    body: &[Block],
    pinned: usize,
    width: usize,
    glyphs: &'static Glyphs,
) -> &'a Lines {
    let pinned = pinned.min(body.len());
    let same = |l: &Lines| (l.width, l.pinned) == (width, pinned) && std::ptr::eq(l.glyphs, glyphs);
    let lines = kept.take().filter(same).unwrap_or_else(|| {
        // One column for the labels of the head and the rest.
        let labels = label_width(body, width);
        Lines {
            width,
            glyphs,
            pinned,
            head: render_part(&body[..pinned], width, glyphs, labels),
            rest: render_part(&body[pinned..], width, glyphs, labels),
        }
    });
    kept.insert(lines)
}

/// The column the fields' labels take: the widest, up to a third of the width.
fn label_width(body: &[Block], w: usize) -> usize {
    body.iter()
        .filter_map(|b| match b {
            Block::Field(l, ..) => Some(width(l)),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .min(w / 3)
}

/// Part of a body as screen lines of the given width, its labels in the column of the whole.
fn render_part(body: &[Block], w: usize, glyphs: &Glyphs, label_width: usize) -> Vec<Line> {
    let mark = glyphs.ellipsis;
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
            Block::Centered(text, tone, bold) => out.extend(
                wrap(text, w)
                    .into_iter()
                    .map(|l| Line::Spans(vec![(centered(&l, w), *tone, *bold)])),
            ),
            Block::Picture(lines) => out.extend(
                lines
                    .iter()
                    .map(|(l, color)| Line::Picture(centered(l, w), *color)),
            ),
            Block::Card(groups) => out.extend(card(groups, w, mark)),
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

fn centered(line: &str, w: usize) -> String {
    " ".repeat(w.saturating_sub(width(line)) / 2) + line
}

/// Columns between the name and the value of a card.
const AXIS: usize = 3;

/// A card's lines, as a whole in the middle of the given width: the names end at the axis, the
/// values begin behind it. Where the widest of both do not fit side by side, the names stand on
/// the left and the values wrap.
fn card(groups: &[Vec<(String, String)>], w: usize, mark: &str) -> Vec<Line> {
    let rows = || groups.iter().flatten();
    let label = rows().map(|(l, _)| width(l)).max().unwrap_or(0);
    let value = rows().map(|(_, v)| width(v)).max().unwrap_or(0);
    let free = w.checked_sub(label + AXIS + value);
    let axis = free.map(|free| free / 2 + label);
    let row = |(name, text): &(String, String)| match axis {
        Some(axis) => {
            let indent = " ".repeat(axis - width(name));
            vec![(format!("{indent}{name}{}", " ".repeat(AXIS)), text.clone())]
        }
        None => field(name, text, w, label, mark),
    };
    let mut out = Vec::new();
    for group in groups {
        if !out.is_empty() {
            out.push(Line::Spans(Vec::new()));
        }
        out.extend(group.iter().flat_map(row).map(|(head, line)| {
            Line::Spans(vec![
                (head, Tone::Muted, false),
                (line, Tone::Normal, false),
            ])
        }));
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
    b.push(Block::Text(logged(), Tone::Muted));
    b
}

/// Where the log has the rest of a failure.
pub fn logged() -> String {
    let path = crate::paths::shown(&crate::paths::log());
    crate::i18n::tf("Log: {path}", &[("path", &path)])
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
    use crate::ui::style::UNICODE;
    use crate::ui::theme::{AUTO, Theme};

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

    /// A detail of every kind of block that reads the width or the glyphs, longer than its room.
    fn detail(name: &str, pinned: bool) -> Detail {
        let file = "\tmake DESTDIR=\"$pkgdir\" install ";
        let text = &format!("{name} two three four five six seven eight nine ten eleven");
        let body = vec![
            Block::Field("Name".into(), name.into(), Tone::Accent),
            Block::Blank,
            Block::Text(text.into(), Tone::Muted),
            Block::Code(vec![(format!("a\tline {text}"), Tone::Ok)]),
            Block::File(vec![(
                Span::default(),
                vec![(file.into(), Tone::Normal, false)],
            )]),
            Block::Centered(text.into(), Tone::Normal, true),
            Block::Card(vec![vec![("Fact".into(), text.into())]]),
            Block::Picture(vec![("▄█▄".into(), Color::Red)]),
            Block::Note(Lead::Icon(icon::DONE, Tone::Ok), text.into(), Tone::Normal),
        ];
        let mut detail = Detail::default();
        detail.set(body, Vec::new());
        if pinned {
            detail.pin_head();
        }
        detail
    }

    /// What a detail shows in six rows, scrolled down by two.
    fn drawn(detail: &mut Detail, width: u16, ctx: &Ctx) -> Buffer {
        let area = Rect::new(0, 0, width, 6);
        let mut buf = Buffer::empty(area);
        detail.scroll = 2;
        detail.draw(area, &mut buf, ctx);
        buf
    }

    #[test]
    fn kept_lines_follow_the_body_the_width_the_head_and_the_theme() {
        let mut ctx = Ctx::detached();
        let other = |theme: &&Theme| theme.id != AUTO;
        let other = ctx.themes.iter().find(other).unwrap();
        let colours = Style::new(&other.colors, false);
        let console = Style::new(&other.colors, true);
        let steps = [
            ("one", false, 40, ctx.style),
            ("two", false, 40, ctx.style),
            ("two", false, 24, ctx.style),
            ("two", true, 24, ctx.style),
            ("two", true, 24, colours),
            ("two", true, 24, console),
        ];
        let mut kept = detail("zero", false);
        let mut before = drawn(&mut kept, 40, &ctx);
        for (name, pinned, width, style) in steps {
            ctx.style = style;
            let body = detail(name, pinned).body;
            kept.set(body, Vec::new());
            if pinned {
                kept.pin_head();
            }
            assert_eq!(
                kept.height(width, &ctx),
                detail(name, pinned).height(width, &ctx)
            );
            let shown = drawn(&mut kept, width, &ctx);
            assert_eq!(shown, drawn(&mut detail(name, pinned), width, &ctx));
            assert_ne!(shown, before, "{name} {pinned} {width}");
            before = shown;
        }
    }

    #[test]
    fn the_same_body_keeps_its_lines() {
        let mut ctx = Ctx::detached();
        let mut kept = detail("one", true);
        drawn(&mut kept, 40, &ctx);
        // Only lines that are not rendered anew carry the mark.
        let mark = Line::Spans(vec![("kept".into(), Tone::Normal, false)]);
        kept.lines.as_mut().unwrap().rest = vec![mark];
        kept.set(detail("one", true).body, Vec::new());
        kept.pin_head();
        kept.key(Key::PageDown, &mut ctx);
        assert_eq!(kept.height(40, &ctx), 3);
        let shown = drawn(&mut kept, 40, &ctx);
        let text: String = shown.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("kept"), "{text}");
    }

    /// The names of a card end in one column and the values begin in one, wherever both fit.
    #[test]
    fn a_card_stands_around_its_axis_or_on_the_left() {
        let group = |rows: &[(&str, &str)]| {
            let row = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
            rows.iter().map(row).collect::<Vec<_>>()
        };
        let path = "~/.arch-os/logs/system-manager.log";
        let groups = [
            group(&[
                ("Desktop", "GNOME 51.2 · Wayland"),
                ("Kernel", "7.3.11-zen1-2-zen"),
                ("Pacman", "7.1.0.r9.g54d9411-4"),
                ("Gestartet", "2026-12-27 00:28"),
            ]),
            group(&[
                ("Einstellungen", "~/.arch-os/settings.yaml"),
                ("Themes", "~/.arch-os/themes"),
                ("Protokoll", path),
            ]),
            group(&[("Befehle", "system-manager --help")]),
        ];
        let lines = |w| {
            let spans = |line| match line {
                Line::Spans(spans) => spans,
                _ => panic!("no spans"),
            };
            let lines = card(&groups, w, "…").into_iter().map(spans);
            lines.collect::<Vec<Vec<Span>>>()
        };
        for w in 50..=100 {
            let lines = lines(w);
            assert_eq!(lines.len(), 10);
            let filled = || lines.iter().filter(|line| !line.is_empty());
            let axis = width(&filled().next().unwrap()[0].0);
            assert!(filled().all(|line| width(&line[0].0) == axis && line[0].0.ends_with("   ")));
            let left = |line: &Vec<Span>| line[0].0.len() - line[0].0.trim_start().len();
            let left = filled().map(left).min().unwrap();
            let right = w - filled().map(|line| cells(line)).max().unwrap();
            assert!(right - left <= 1, "{left} {right} at {w}");
        }
        for w in 30..50 {
            let rows = texts(&lines(w));
            assert!(rows[0].starts_with("Desktop  "), "{rows:?}");
            assert!(rows.iter().all(|row| width(row) <= w), "{rows:?}");
            let shown = rows.concat().replace(' ', "");
            assert!(shown.contains(path), "{rows:?}");
        }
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
}
