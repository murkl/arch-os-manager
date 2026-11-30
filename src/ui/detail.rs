//! A page of facts with its actions underneath. The facts scroll, the actions stay.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style as Cell;

use super::draw::{cut, put, scrollbar, waiting, width, wrap};
use super::icon;
use super::list::{Lead, List, Picked, Row, draw_row};
use super::{Ctx, Does, Flow, Key, Loaded, Nav, Style, Tone};
use crate::i18n::t;
use crate::script::{Failure, Op};

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Field(String, String, Tone),
    Text(String, Tone),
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
    fn tabs_stand_as_spaces_to_the_next_stop() {
        assert_eq!(untab("\tpackage() {", &mut 0), "        package() {");
        let mut column = 0;
        assert_eq!(untab("ab", &mut column), "ab");
        assert_eq!(untab("\tc", &mut column), "      c");
    }

    #[test]
    fn the_footer_names_enter_only_for_an_action_at_hand() {
        let mut d = Detail::default();
        let act = |reason: Option<&str>| {
            Act::new("Go", |_| Flow::Stay).unless(reason.map(str::to_string))
        };
        d.set(Vec::new(), vec![act(None)]);
        assert_eq!(d.hints(), [("⏎", Does::Run), ("esc", Does::Back)]);
        d.set(Vec::new(), vec![act(Some("needs reflector"))]);
        assert_eq!(d.hints(), [("esc", Does::Back)]);
    }

    #[test]
    fn facts_longer_than_their_room_scroll_by_wheel_and_page_while_the_actions_stay() {
        let (mut app, _) = crate::ui::app::tests::app();
        let mut d = Detail::default();
        let body = (0..50)
            .map(|i| Block::Text(format!("line {i}"), Tone::Normal))
            .collect();
        d.set(
            body,
            vec![
                Act::new("Go", |_| Flow::Stay),
                Act::new("Other", |_| Flow::Stay),
            ],
        );
        // Seven lines of facts, a blank one, then the two actions.
        let area = Rect::new(2, 0, 30, 10);
        let rows = drawn(&mut d, area, &app.ctx);
        assert!(
            rows[0].contains("line 0") && rows[6].contains("line 6"),
            "{rows:#?}"
        );
        assert!(
            rows[0].ends_with("┃") && rows[6].ends_with("│"),
            "{rows:#?}"
        );
        assert!(d.hints().iter().any(|(k, _)| *k == "⇞⇟"));

        d.key(Key::WheelDown, &mut app.ctx);
        let rows = drawn(&mut d, area, &app.ctx);
        assert!(rows[0].contains("line 1"), "{rows:#?}");
        assert!(
            rows[8].starts_with("▶") && rows[8].contains("Go"),
            "the action stays chosen"
        );
        d.key(Key::PageDown, &mut app.ctx);
        assert!(drawn(&mut d, area, &app.ctx)[0].contains("line 7"));
        d.key(Key::Down, &mut app.ctx);
        let rows = drawn(&mut d, area, &app.ctx);
        assert!(rows[0].contains("line 7") && rows[9].starts_with("▶"));

        d.set(vec![Block::Text("short".into(), Tone::Normal)], Vec::new());
        drawn(&mut d, area, &app.ctx);
        assert_eq!(d.hints(), [("esc", Does::Back)], "nothing to scroll");
    }

    /// With one action there is nothing to choose: the arrows scroll the facts.
    #[test]
    fn with_one_action_the_arrows_scroll() {
        let (mut app, _) = crate::ui::app::tests::app();
        let mut d = Detail::default();
        let body = (0..50)
            .map(|i| Block::Text(format!("line {i}"), Tone::Normal))
            .collect();
        d.set(body, vec![Act::new("Go", |_| Flow::Stay)]);
        let area = Rect::new(2, 0, 30, 10);
        drawn(&mut d, area, &app.ctx);
        d.key(Key::Down, &mut app.ctx);
        assert!(drawn(&mut d, area, &app.ctx)[0].contains("line 1"));
        assert_eq!(
            d.hints(),
            [("↑↓", Does::Scroll), ("⏎", Does::Run), ("esc", Does::Back)]
        );
    }

    #[test]
    fn a_pinned_head_stays_while_the_rest_scrolls() {
        let (mut app, _) = crate::ui::app::tests::app();
        let mut d = Detail::default();
        let mut body = vec![
            Block::Field("Time".into(), "12:00".into(), Tone::Normal),
            Block::Blank,
            Block::Field("Installed".into(), "1.0".into(), Tone::Normal),
        ];
        body.extend((0..30).map(|i| Block::Text(format!("line {i}"), Tone::Normal)));
        d.set(body, Vec::new());
        d.pin_head();
        let area = Rect::new(0, 0, 30, 8);
        let rows = drawn(&mut d, area, &app.ctx);
        assert_eq!(
            rows[0].find("12:00"),
            rows[2].find("1.0"),
            "one column for the head and the rest: {rows:#?}"
        );
        d.key(Key::PageDown, &mut app.ctx);
        let rows = drawn(&mut d, area, &app.ctx);
        assert!(
            rows[0].contains("12:00") && rows[1].trim().is_empty(),
            "{rows:#?}"
        );
        assert!(!rows[2].contains("line 0"), "scrolled: {rows:#?}");
        assert!(
            rows[..2].iter().all(|r| r.ends_with(' '))
                && rows[2..].iter().any(|r| r.ends_with('┃')),
            "the bar spans the rest: {rows:#?}"
        );
    }

    /// A head taller than its room is cut where the actions begin.
    #[test]
    fn a_head_taller_than_its_room_leaves_the_actions_alone() {
        let (app, _) = crate::ui::app::tests::app();
        let mut d = Detail::default();
        let mut body: Vec<Block> = (0..8)
            .map(|i| Block::Field(format!("Field {i}"), format!("value {i}"), Tone::Normal))
            .collect();
        body.push(Block::Blank);
        d.set(body, vec![Act::new("Remove", |_| Flow::Stay)]);
        d.pin_head();
        let rows = drawn(&mut d, Rect::new(0, 0, 30, 5), &app.ctx);
        assert!(rows.last().unwrap().contains("Remove"), "{rows:#?}");
        assert!(!rows.iter().any(|r| r.contains("value 4")), "{rows:#?}");
    }

    #[test]
    fn a_heading_wraps_rather_than_losing_its_end() {
        let (app, _) = crate::ui::app::tests::app();
        let lines = render(
            &[Block::Heading("A manual step before the update".into())],
            16,
            &app.ctx,
        );
        let texts: Vec<String> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Spans(spans) => Some(spans.iter().map(|(t, ..)| t.as_str()).collect()),
                Line::Row(..) => None,
            })
            .collect();
        assert_eq!(texts, ["A manual step", "before the", "update"]);
    }

    /// A label wider than its column stands whole on a line of its own, as a command does.
    #[test]
    fn a_label_wider_than_its_column_takes_a_line_of_its_own() {
        let (app, _) = crate::ui::app::tests::app();
        let body = [
            Block::Field("Time".into(), "12:00".into(), Tone::Normal),
            Block::Field(
                "system-manager check".into(),
                "Lists updates.".into(),
                Tone::Normal,
            ),
        ];
        let texts: Vec<String> = render(&body, 30, &app.ctx)
            .iter()
            .filter_map(|l| match l {
                Line::Spans(spans) => Some(spans.iter().map(|(t, ..)| t.as_str()).collect()),
                Line::Row(..) => None,
            })
            .collect();
        assert_eq!(
            texts,
            [
                "Time        12:00",
                "system-manager check",
                "            Lists updates."
            ]
        );
    }

    #[test]
    fn a_fact_wraps_under_its_value_with_the_lead_once() {
        let (app, _) = crate::ui::app::tests::app();
        let lead = Lead::Icon(icon::DONE, Tone::Muted);
        let lines = render(
            &[Block::Fact(lead, "Pages".into(), "one two three".into())],
            18,
            &app.ctx,
        );
        let rows: Vec<(Lead, String)> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Row(lead, label, _) => {
                    Some((*lead, label.iter().map(|(t, _)| t.as_str()).collect()))
                }
                Line::Spans(_) => None,
            })
            .collect();
        assert_eq!(
            rows,
            [
                (lead, "Pages  one two".to_string()),
                (Lead::None, "       three".to_string())
            ]
        );
    }

    #[test]
    fn a_note_wraps_under_its_own_text_not_under_the_lead() {
        let (app, _) = crate::ui::app::tests::app();
        let lines = render(
            &[Block::Note(
                Lead::Bullet,
                "one two three".into(),
                Tone::Normal,
            )],
            10,
            &app.ctx,
        );
        let leads: Vec<(Lead, &str)> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Row(lead, label, _) => Some((*lead, label[0].0.as_str())),
                Line::Spans(_) => None,
            })
            .collect();
        assert_eq!(leads, [(Lead::Bullet, "one two"), (Lead::None, "three")]);
    }
}
