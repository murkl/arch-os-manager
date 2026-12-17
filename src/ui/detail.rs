//! A page of facts with its actions underneath. The facts scroll, the actions stay.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style as Cell};

use super::draw::{cut, put, scrollbar, waiting, width, wrap};
use super::icon;
use super::list::{Lead, List, Picked, Row, draw_row};
use super::{Ctx, Does, Flow, Key, Loaded, Nav, Style, Tone};
use crate::i18n::t;
use crate::script::{Failure, Op, op, query};
use crate::ui::fetch::Task;

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Field(String, String, Tone),
    Text(String, Tone),
    /// A scan report opened by clicking the URL or focusing it with Tab and pressing Enter.
    Link(String),
    Heading(String),
    /// Lines kept as they are, each in its tone.
    Code(Vec<(String, Tone)>),
    /// Lines kept as they are, each in pieces of their own tone, bold or not.
    Styled(Vec<Vec<Span>>),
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
    /// Only portions of links visible in the last draw can be clicked.
    links: Vec<(Rect, String)>,
    focused_link: Option<String>,
    reveal_link: bool,
    opening: Option<Task<Result<String, Failure>>>,
    open_error: Option<String>,
}

impl Detail {
    pub fn set(&mut self, body: Vec<Block>, acts: Vec<Act>) {
        self.links.clear();
        if self.focused_link.as_ref().is_some_and(|url| {
            !body
                .iter()
                .any(|b| matches!(b, Block::Link(link) if link == url))
        }) {
            self.focused_link = None;
            self.reveal_link = false;
        }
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

    /// Tab walks the report links in reading order, then returns focus to the actions.
    fn cycle_link(&mut self, reverse: bool) -> bool {
        let mut links = Vec::new();
        for block in &self.body {
            if let Block::Link(link) = block
                && !links.contains(&link)
            {
                links.push(link);
            }
        }
        if links.is_empty() {
            return false;
        }
        let current = links
            .iter()
            .position(|link| self.focused_link.as_ref() == Some(*link));
        let next = match (current, reverse) {
            (Some(i), true) => i.checked_sub(1),
            (Some(i), false) => Some(i + 1),
            (None, true) => Some(links.len() - 1),
            (None, false) => Some(0),
        };
        self.focused_link = next.and_then(|n| links.get(n)).map(|url| (*url).clone());
        self.reveal_link = self.focused_link.is_some();
        true
    }

    fn open_link(&mut self, url: String, ctx: &Ctx) -> Flow {
        if self.opening.is_none() {
            self.open_error = None;
            self.opening = Some(Task::start(ctx, move || {
                query(op::DESKTOP_OPEN_REPORT, &[&url])
            }));
        }
        Flow::Stay
    }

    pub fn click(&mut self, x: u16, y: u16, ctx: &Ctx) -> Flow {
        let at = Position::new(x, y);
        if let Some((_, url)) = self.links.iter().find(|(rect, _)| rect.contains(at)) {
            let url = url.clone();
            self.focused_link = Some(url.clone());
            return self.open_link(url, ctx);
        }
        Flow::Ignored
    }

    pub fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if matches!(key, Key::Tab | Key::BackTab) && self.cycle_link(key == Key::BackTab) {
            return Flow::Stay;
        }
        if key == Key::Enter
            && let Some(url) = self.focused_link.clone()
        {
            return self.open_link(url, ctx);
        }
        self.focused_link = None;
        self.reveal_link = false;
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
        if self.focused_link.is_some() {
            h.push(("⏎", Does::Open));
        } else if let Some(act) = self.acts.get(at).filter(|a| a.unavailable.is_none()) {
            h.push(("⏎", act.does));
        }
        if choose && self.overflow {
            h.push(("⇞⇟", Does::Scroll));
        }
        if self.body.iter().any(|b| matches!(b, Block::Link(_))) {
            h.push(("tab", Does::SelectLink));
        }
        h.push(("esc", Does::Back));
        h
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        if let Some(result) = self.opening.as_mut().and_then(Task::take) {
            self.opening = None;
            self.open_error = result.err().map(|f| f.headline());
        }
        let error_height = u16::from(self.open_error.is_some());
        let body_height = area
            .height
            .saturating_sub(self.acts_height())
            .saturating_sub(error_height) as usize;
        let pinned = self.pinned.min(self.body.len());
        // One column for the labels of the head and the rest.
        let labels = label_width(&self.body, area.width as usize);
        let head = render_part(&self.body[..pinned], area.width as usize, ctx, labels);
        let lines = render_part(&self.body[pinned..], area.width as usize, ctx, labels);
        let head_height = head.len().min(body_height);
        let rest_height = body_height - head_height;
        if self.reveal_link {
            self.reveal_link = false;
            if let Some(n) = lines.iter().position(|line| matches!(line, Line::Link(_, url) if Some(url) == self.focused_link.as_ref()))
                && !(self.scroll..self.scroll + rest_height).contains(&n) {
                self.scroll = n;
            }
        }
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
        self.links.clear();
        for (n, line) in shown.enumerate() {
            let y = area.y + n as u16;
            match line {
                Line::Link(text, url) => {
                    let mut style = s.tone(Tone::Accent).add_modifier(Modifier::UNDERLINED);
                    if self.focused_link.as_ref() == Some(url) {
                        style = style.bg(s.selection).add_modifier(Modifier::BOLD);
                    }
                    let end = put(buf, area.x, y, text, area.width, style);
                    self.links
                        .push((Rect::new(area.x, y, end - area.x, 1), url.clone()));
                }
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
        if let Some(error) = &self.open_error
            && area.height > self.acts_height()
        {
            put(
                buf,
                area.x,
                area.y + body_height as u16,
                error,
                area.width,
                s.tone(Tone::Error),
            );
        }
        if !self.acts.is_empty() {
            let rows = (self.acts.len() as u16).min(area.height);
            self.list.draw_focused(
                Rect::new(area.x, area.y + area.height - rows, area.width, rows),
                buf,
                ctx,
                self.focused_link.is_none(),
            );
        }
    }
}

pub type Span = (String, Tone, bool);

enum Line {
    Spans(Vec<Span>),
    Link(String, String),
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
            Block::Link(url) => out.extend(
                wrap(url, w)
                    .into_iter()
                    .map(|line| Line::Link(line, url.clone())),
            ),
            Block::Heading(text) => out.extend(
                wrap(text, w)
                    .into_iter()
                    .map(|l| Line::Spans(vec![(l, Tone::Normal, true)])),
            ),
            Block::Code(lines) => out.extend(lines.iter().map(|(l, tone)| {
                Line::Spans(vec![(cut(&untab(l, &mut 0), w, mark), *tone, false)])
            })),
            Block::Styled(lines) => out.extend(lines.iter().map(|spans| {
                let mut column = 0;
                Line::Spans(
                    spans
                        .iter()
                        .map(|(text, tone, bold)| (untab(text, &mut column), *tone, *bold))
                        .collect(),
                )
            })),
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

/// Tabs as spaces to the next stop of eight from `column`, which moves along, as a terminal sets
/// them: a cell grid drops them as control characters.
pub(super) fn untab(text: &str, column: &mut usize) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\t' {
            let n = 8 - *column % 8;
            out.extend(std::iter::repeat_n(' ', n));
            *column += n;
        } else {
            out.push(c);
            *column += width(c.encode_utf8(&mut [0; 4]));
        }
    }
    out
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

    fn drawn(d: &mut Detail, area: Rect, ctx: &Ctx) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, area.right() + 2, area.bottom()));
        d.draw(area, &mut buf, ctx);
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn pointer_and_keyboard_activate_the_rendered_link_and_scroll_to_offscreen_links() {
        let (mut app, _) = crate::ui::app::tests::app();
        let mut d = Detail::default();
        let first = "https://invalid.example/long/wrapped/report";
        let second = "https://invalid.example/other";
        let mut body = vec![Block::Link(first.into())];
        body.extend((0..8).map(|_| Block::Blank));
        body.push(Block::Link(second.into()));
        d.set(body, vec![Act::new("Other", |_| Flow::Quit)]);
        let area = Rect::new(3, 2, 16, 6);
        drawn(&mut d, area, &app.ctx);
        assert!(matches!(d.key(Key::Enter, &mut app.ctx), Flow::Quit));
        assert!(d.links.len() > 1, "the first URL wraps");
        let rect = d.links[1].0;
        assert!(matches!(
            d.click(rect.right(), rect.y, &app.ctx),
            Flow::Ignored
        ));
        assert!(matches!(d.click(rect.x, rect.y, &app.ctx), Flow::Stay));
        assert_eq!(d.focused_link.as_deref(), Some(first));
        assert!(d.opening.is_some());
        d.key(Key::Tab, &mut app.ctx);
        drawn(&mut d, area, &app.ctx);
        assert_eq!(d.focused_link.as_deref(), Some(second));
        assert!(d.links.iter().all(|(_, link)| link == second));
        assert!(d.links.iter().any(|(_, link)| link == second));
        // These test hosts are refused by the browser launcher before desktop dispatch.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while d.opening.is_some() && std::time::Instant::now() < until {
            drawn(&mut d, area, &app.ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(d.open_error.is_some());
        assert!(matches!(d.key(Key::Enter, &mut app.ctx), Flow::Stay));
        assert!(d.opening.is_some());
        d.key(Key::Tab, &mut app.ctx);
        assert!(matches!(d.key(Key::Enter, &mut app.ctx), Flow::Quit));

        // A report replaced during refresh must lose its focus and old click targets.
        d.key(Key::BackTab, &mut app.ctx);
        d.set(vec![Block::Blank], vec![]);
        assert!(d.focused_link.is_none() && d.links.is_empty());
    }

    #[test]
    fn repeated_report_urls_get_one_keyboard_stop_each() {
        let mut d = Detail::default();
        d.set(
            ["a", "a", "b", "a", "c"]
                .map(|url| Block::Link(url.into()))
                .into(),
            vec![],
        );
        for (reverse, expected) in [
            (false, Some("a")),
            (false, Some("b")),
            (false, Some("c")),
            (false, None),
            (true, Some("c")),
            (true, Some("b")),
            (true, Some("a")),
            (true, None),
        ] {
            assert!(d.cycle_link(reverse));
            assert_eq!(d.focused_link.as_deref(), expected);
        }
    }
}
