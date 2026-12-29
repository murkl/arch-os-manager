//! The list every page selects from: headings, a cursor in the margin, a column for an icon
//! or a state, a filter, marks.

use std::collections::BTreeSet;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style as Cell;

use super::input::Input;
use crate::i18n::t;
use crate::ui::draw::{card, cut, cut_front, put, width, wrap};
use crate::ui::{Ctx, Does, Flow, Key, Nav, Tone};

/// What stands in the column before a label: every row has it, so labels line up on every page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Lead {
    #[default]
    None,
    Icon(&'static str, Tone),
    /// A state: a filled dot in its tone, a ring when muted.
    Dot(Tone),
    /// Whether something is there: a check, else a ring.
    Check(bool),
    /// An item of running text.
    Bullet,
    /// A marked row.
    Mark,
}

impl Lead {
    /// Whether anything is drawn for it: an icon only where the font has icons.
    pub fn shows(self, s: &crate::ui::Style) -> bool {
        match self {
            Lead::None => false,
            Lead::Icon(..) => s.glyphs.icons,
            Lead::Dot(_) | Lead::Check(_) | Lead::Bullet | Lead::Mark => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row<I> {
    /// What choosing the row means to its page. A heading means nothing.
    pub id: Option<I>,
    pub label: String,
    /// Right-aligned: a count, a state, a version.
    pub detail: String,
    pub tone: Tone,
    pub lead: Lead,
    /// Shown, but its action is not available here.
    pub dim: bool,
    pub heading: bool,
    /// Lines under the label, wrapped where it starts. The cursor steps over them with the row.
    pub note: String,
    /// Below the list while the row has the cursor.
    pub about: String,
    /// What the filter finds the row by, besides what it shows.
    pub found_by: String,
}

impl<I> Row<I> {
    pub fn new(id: I, label: impl Into<String>) -> Row<I> {
        Row {
            id: Some(id),
            ..Row::blank(label)
        }
    }

    pub fn heading(label: impl Into<String>) -> Row<I> {
        Row {
            heading: true,
            ..Row::blank(label)
        }
    }

    fn blank(label: impl Into<String>) -> Row<I> {
        Row {
            id: None,
            label: label.into(),
            detail: String::new(),
            tone: Tone::Muted,
            lead: Lead::None,
            dim: false,
            heading: false,
            note: String::new(),
            about: String::new(),
            found_by: String::new(),
        }
    }

    pub fn detail(mut self, detail: impl Into<String>, tone: Tone) -> Row<I> {
        self.detail = detail.into();
        self.tone = tone;
        self
    }

    pub fn icon(mut self, icon: &'static str, tone: Tone) -> Row<I> {
        self.lead = Lead::Icon(icon, tone);
        self
    }

    pub fn dot(mut self, tone: Tone) -> Row<I> {
        self.lead = Lead::Dot(tone);
        self
    }

    /// Whether it is there, by its lead alone.
    pub fn check(mut self, there: bool) -> Row<I> {
        self.lead = Lead::Check(there);
        self
    }

    pub fn dim(mut self, dim: bool) -> Row<I> {
        self.dim = dim;
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Row<I> {
        self.note = note.into();
        self
    }

    pub fn about(mut self, about: impl Into<String>) -> Row<I> {
        self.about = about.into();
        self
    }

    pub fn found_by(mut self, names: impl Into<String>) -> Row<I> {
        self.found_by = names.into();
        self
    }
}

/// A line a list draws: a row, a line of the note under it, or the space before a heading.
enum Line {
    Row(usize),
    Note(String),
    Blank,
}

/// The columns of a row, as a list and a page of facts both draw it: the lead where the page
/// has a column for it, the label and the detail, each in pieces of their own style. The detail
/// gives way at its end, or at its front where it is a change `old → new`.
pub fn draw_row(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    (lead, column): (Lead, bool),
    label: &[(&str, Cell)],
    (detail, front): (&[(&str, Cell)], bool),
    ctx: &Ctx,
) {
    let s = &ctx.style;
    let (glyph, tone) = match lead {
        Lead::None => ("", Tone::Muted),
        Lead::Icon(_, _) if !s.glyphs.icons => ("", Tone::Muted),
        Lead::Icon(icon, tone) => (icon, tone),
        Lead::Dot(Tone::Muted) => (s.glyphs.ring, Tone::Muted),
        Lead::Dot(tone) => (s.glyphs.dot, tone),
        Lead::Check(true) => (s.glyphs.mark, Tone::Ok),
        Lead::Check(false) => (s.glyphs.ring, Tone::Muted),
        Lead::Bullet => (s.glyphs.bullet, Tone::Accent),
        Lead::Mark => (s.glyphs.mark, Tone::Accent),
    };
    put(buf, area.x, y, glyph, 1, s.tone(tone));
    // Room for an icon a font draws wider than its cell, as Nerd Fonts without Mono do.
    let x = area.x + if column { 3 } else { 0 };
    let room = area.right().saturating_sub(x) as usize;
    // Pieces cut to a width across the pieces, from the first at their end or from the last at
    // their front. The detail gets what the label leaves, at least half the row.
    let fit = |pieces: &[(&str, Cell)], mut left: usize, front: bool| {
        let mut pieces = pieces.to_vec();
        if front {
            pieces.reverse();
        }
        let mut out = Vec::new();
        for (text, style) in pieces {
            let piece = match front {
                false => cut(text, left, s.glyphs.ellipsis),
                true if width(text) <= left => text.to_string(),
                // Padding gives way first, without a mark.
                true => cut_front(text.trim_start(), left, s.glyphs.ellipsis),
            };
            left = left.saturating_sub(width(&piece));
            let whole = piece == text;
            out.push((piece, style));
            if !whole {
                break;
            }
        }
        if front {
            out.reverse();
        }
        (out, left)
    };
    let label_width: usize = label.iter().map(|(t, _)| width(t)).sum();
    let budget = (room / 2).max(room.saturating_sub(label_width + 2));
    let (pieces, left) = fit(detail, budget, front);
    let detail_width = budget - left;
    let label_room = room.saturating_sub(if detail_width == 0 {
        0
    } else {
        detail_width + 2
    });
    let (name, _) = fit(label, label_room, false);
    let mut lx = x;
    for (piece, style) in &name {
        lx = put(
            buf,
            lx,
            y,
            piece,
            (x + label_room as u16).saturating_sub(lx),
            *style,
        );
    }
    let mut x = area.right() - detail_width as u16;
    for (piece, style) in &pieces {
        x = put(buf, x, y, piece, width(piece) as u16, *style);
    }
}

/// Each `old → new` padded to the widest, so the arrows stand in one column, a new value without an
/// old one under the other new ones. Each comes as the part up to the new value, and the new value.
pub fn changes(pairs: &[(&str, &str)], arrow: &str) -> Vec<(String, String)> {
    let old = pairs.iter().map(|(o, _)| width(o)).max().unwrap_or(0);
    let new = pairs.iter().map(|(_, n)| width(n)).max().unwrap_or(0);
    let pad = |s: &str, to: usize| " ".repeat(to - width(s));
    pairs
        .iter()
        .map(|(o, n)| {
            let head = match (old, o.is_empty()) {
                (0, _) => String::new(),
                (_, true) => pad("", old + width(arrow) + 4),
                (_, false) => format!("{}{o}  {arrow}  ", pad(o, old)),
            };
            (head, format!("{n}{}", pad(n, new)))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Picked<I> {
    Used,
    Open(I),
    Ignored,
}

impl<I> Picked<I> {
    /// What a page answers the key with: `open` for the row chosen, else it stays, or hands on a
    /// key the list ignored.
    pub fn flow(self, open: impl FnOnce(I) -> Flow) -> Flow {
        match self {
            Picked::Open(id) => open(id),
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }
}

pub struct List<I> {
    rows: Vec<Row<I>>,
    cursor: usize,
    offset: usize,
    pub filter: Option<Input>,
    /// Marked rows, where the page allows marking.
    pub marked: BTreeSet<I>,
    /// The page marks rows, so the column for the mark stays, marked or not.
    pub markable: bool,
    /// Marks outlast their rows, as on a page whose rows follow a search.
    pub marks_stay: bool,
    /// The page names f in its keys. Elsewhere, as under a question, f is no filter.
    filterable: bool,
    /// The filter is there from the start, and esc clears it before it goes back.
    always: bool,
    height: usize,
}

impl<I> Default for List<I> {
    fn default() -> Self {
        List {
            rows: Vec::new(),
            cursor: 0,
            offset: 0,
            filter: None,
            marked: BTreeSet::new(),
            markable: false,
            marks_stay: false,
            filterable: false,
            always: false,
            height: 0,
        }
    }
}

/// The answers to a yes or no question side by side as buttons of one width, no first, the one
/// chosen filled. The arrows to the side and h, l choose, so up and down stay free to scroll.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoYes {
    yes: bool,
}

/// The space inside a button on each side of its label, and between the buttons.
const PAD: usize = 2;

impl NoYes {
    /// The cursor on the answer given, as a program's default.
    pub fn on(yes: bool) -> NoYes {
        NoYes { yes }
    }

    pub fn key(&mut self, key: Key) -> Picked<bool> {
        match key {
            Key::Left | Key::Char('h') => self.yes = false,
            Key::Right | Key::Char('l') => self.yes = true,
            Key::Enter => return Picked::Open(self.yes),
            _ => return Picked::Ignored,
        }
        Picked::Used
    }

    /// The keys of the question in a card.
    pub fn hints() -> Vec<(&'static str, Does)> {
        vec![
            ("←→", Does::Choose),
            ("⏎", Does::Answer),
            ("esc", Does::Close),
        ]
    }

    /// The question in a card over the page: what is asked, what follows and how bad that is,
    /// then the answers.
    pub fn ask(
        &self,
        area: Rect,
        buf: &mut Buffer,
        question: &str,
        (follows, tone): (&str, Tone),
        ctx: &Ctx,
    ) {
        let s = &ctx.style;
        let inner = card(area, buf, 8, ctx);
        let room = usize::from(inner.width);
        let asked = cut(question, room, s.glyphs.ellipsis);
        put(
            buf,
            inner.x,
            inner.y + 1,
            &asked,
            inner.width,
            s.bold(Tone::Normal),
        );
        // Two rows are free above the answers.
        for (y, text) in (inner.y + 2..).zip(wrap(follows, room).iter().take(2)) {
            put(buf, inner.x, y, text, inner.width, s.tone(tone));
        }
        self.draw(buf, inner.x, inner.y + 4, ctx);
    }

    /// Inverted, so the fill takes the accent and the label the background in every theme and
    /// on the console.
    pub fn draw(&self, buf: &mut Buffer, x: u16, y: u16, ctx: &Ctx) {
        use crate::i18n::t;
        use ratatui::style::Modifier;
        let s = &ctx.style;
        let answers = [(false, t("No")), (true, t("Yes"))];
        let inner = answers.iter().map(|(_, l)| width(l)).max().unwrap_or(0) + 2 * PAD;
        // The first button starts where the text above does.
        let mut at = x;
        for (yes, label) in answers {
            let left = (inner - width(label)) / 2;
            let button = format!(
                "{}{label}{}",
                " ".repeat(left),
                " ".repeat(inner - left - width(label))
            );
            let style = match yes == self.yes {
                true => s.bold(Tone::Accent).add_modifier(Modifier::REVERSED),
                false => s.tone(Tone::Normal),
            };
            let room = buf.area.right().saturating_sub(at);
            at = put(buf, at, y, &button, room, style) + PAD as u16;
        }
    }
}

impl<I: Clone + Ord> List<I> {
    pub fn new(rows: Vec<Row<I>>) -> List<I> {
        let mut l = List::default();
        l.set(rows);
        l
    }

    /// A list of a page that offers its filter on f.
    pub fn filterable() -> List<I> {
        List {
            filterable: true,
            ..List::default()
        }
    }

    /// A list with its filter open from the start, which keeps the letters.
    pub fn searchable() -> List<I> {
        List {
            filter: Some(Input::new(t("Filter"))),
            always: true,
            ..List::default()
        }
    }

    /// Replaces the rows. The cursor stays on its row, or where its row was when it is gone,
    /// so taking a row out does not send the cursor back to the top.
    pub fn set(&mut self, rows: Vec<Row<I>>) {
        let query = self.query();
        let id = self.selected().and_then(|r| r.id.clone());
        let at = match id {
            Some(_) => (0..self.cursor).filter(|&i| self.passes(i, &query)).count(),
            None => 0,
        };
        self.rows = rows;
        if !self.marks_stay && !self.marked.is_empty() {
            let ids: BTreeSet<&I> = self.rows.iter().filter_map(|r| r.id.as_ref()).collect();
            let gone = |m: &I| !ids.contains(m);
            if self.marked.iter().any(gone) {
                self.marked = self.marked.iter().filter(|m| !gone(m)).cloned().collect();
            }
        }
        if id.as_ref().is_some_and(|id| self.focus(id)) {
            return;
        }
        let shown = self.shown();
        self.cursor = shown
            .get(at.min(shown.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0);
    }

    pub fn focus(&mut self, id: &I) -> bool {
        let query = self.query();
        match (0..self.rows.len())
            .find(|&i| self.rows[i].id.as_ref() == Some(id) && self.passes(i, &query))
        {
            Some(i) => {
                self.cursor = i;
                true
            }
            None => false,
        }
    }

    pub fn rows(&self) -> &[Row<I>] {
        &self.rows
    }

    /// What the filter looks for, empty without one.
    fn query(&self) -> String {
        self.filter
            .as_ref()
            .map(|f| f.text.to_lowercase())
            .unwrap_or_default()
    }

    /// Whether a row can be selected and the filter lets it through, by any of its texts.
    fn passes(&self, i: usize, query: &str) -> bool {
        let Some(r) = self.rows.get(i).filter(|r| !r.heading) else {
            return false;
        };
        query.is_empty()
            || [&r.label, &r.detail, &r.note, &r.found_by]
                .iter()
                .any(|text| text.to_lowercase().contains(query))
    }

    /// Indices of the selectable rows the filter lets through, in order.
    fn shown(&self) -> Vec<usize> {
        let query = self.query();
        (0..self.rows.len())
            .filter(|&i| self.passes(i, &query))
            .collect()
    }

    pub fn selected(&self) -> Option<&Row<I>> {
        self.passes(self.cursor, &self.query())
            .then(|| &self.rows[self.cursor])
    }

    pub fn typing(&self) -> bool {
        self.filter.is_some()
    }

    fn open_filter(&mut self) {
        if self.filter.is_none() {
            self.filter = Some(Input::new(t("Filter")));
        }
    }

    fn step(&mut self, by: isize) {
        let shown = self.shown();
        if shown.is_empty() {
            return;
        }
        let at = shown.iter().position(|&i| i == self.cursor).unwrap_or(0) as isize;
        let next = (at + by).clamp(0, shown.len() as isize - 1);
        self.cursor = shown[next as usize];
    }

    pub fn key(&mut self, key: Key) -> Picked<I> {
        let typing = self.filter.is_some();
        match key.nav(typing) {
            Some(Nav::Up) => self.step(-1),
            Some(Nav::Down) => self.step(1),
            Some(Nav::PageUp) => self.step(-(self.height.max(2) as isize - 1)),
            Some(Nav::PageDown) => self.step(self.height.max(2) as isize - 1),
            Some(Nav::Top) => self.step(isize::MIN / 2),
            Some(Nav::Bottom) => self.step(isize::MAX / 2),
            Some(Nav::Open) => {
                return self
                    .selected()
                    .and_then(|r| r.id.clone())
                    .map_or(Picked::Used, Picked::Open);
            }
            Some(Nav::Filter) if self.filterable && !self.rows.is_empty() => self.open_filter(),
            Some(Nav::Back) if typing && self.always => match self.filter.as_mut() {
                Some(f) if !f.text.is_empty() => f.text.clear(),
                _ => return Picked::Ignored,
            },
            Some(Nav::Back) if typing => self.filter = None,
            _ => {
                let Some(filter) = self.filter.as_mut() else {
                    return Picked::Ignored;
                };
                if !filter.key(key) {
                    return Picked::Ignored;
                }
                if self.selected().is_none() {
                    self.cursor = self.shown().first().copied().unwrap_or(self.cursor);
                }
            }
        }
        Picked::Used
    }

    pub fn toggle_mark(&mut self) {
        if let Some(id) = self.selected().and_then(|r| r.id.clone())
            && !self.marked.remove(&id)
        {
            self.marked.insert(id);
        }
    }

    /// Returns the rows it drew on.
    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) -> u16 {
        let s = &ctx.style;
        // The longest text about a row keeps its place, so the list stays as the cursor moves.
        let about = |row: &Row<I>| match row.about.is_empty() {
            true => Vec::new(),
            false => wrap(&row.about, area.width.into()),
        };
        let foot = self.rows.iter().map(|row| about(row).len()).max();
        // It gives way where no row would be left.
        let foot = foot.filter(|&n| n > 0 && n + 1 < area.height.into());
        let foot = foot.map_or(0, |lines| lines as u16 + 1);
        let (whole, mut area) = (area, area);
        area.height -= foot;
        let mut y = area.y;
        if let Some(filter) = &self.filter {
            filter.draw(buf, area.x, y, area.width, ctx);
            y += 2;
        }
        let height = area.bottom().saturating_sub(y) as usize;
        self.height = height;
        let query = self.query();
        let shown: Vec<bool> = (0..self.rows.len())
            .map(|i| self.passes(i, &query))
            .collect();
        let query_active = !query.is_empty();
        // A heading stays while a filter is empty, and while one of its rows is let through.
        let under = |i: usize| {
            (i + 1..self.rows.len())
                .take_while(|&j| !self.rows[j].heading)
                .any(|j| shown[j])
        };
        let visible: Vec<usize> = (0..self.rows.len())
            .filter(|&i| shown[i] || (self.rows[i].heading && (!query_active || under(i))))
            .collect();
        // Without a filter the headings still stand, which may say why there is no row.
        if !shown.contains(&true) && (query_active || !self.rows.iter().any(|r| r.heading)) {
            if query_active && y < area.bottom() {
                put(
                    buf,
                    area.x,
                    y,
                    t("No matches"),
                    area.width,
                    s.tone(Tone::Muted),
                );
            }
            return y - area.y + u16::from(query_active);
        }
        // A column for the leads only where one shows. The console has no icons.
        let column = self.markable || self.rows.iter().any(|r| r.lead.shows(s));
        let indent = if column { 3 } else { 0 };
        // Each heading after the first gets a blank line before it. An empty one is only that.
        let mut lines: Vec<Line> = Vec::new();
        for &i in &visible {
            let row = &self.rows[i];
            if row.heading && !lines.is_empty() {
                lines.push(Line::Blank);
            }
            if !(row.heading && row.label.is_empty()) {
                lines.push(Line::Row(i));
            }
            if !row.note.is_empty() {
                let room = area.width.saturating_sub(indent) as usize;
                lines.extend(wrap(&row.note, room).into_iter().map(Line::Note));
            }
        }
        let rows = Rect::new(area.x, y, area.width, height as u16);
        let mut at = lines
            .iter()
            .position(|l| matches!(l, Line::Row(i) if *i == self.cursor))
            .unwrap_or(0);
        let notes = |at: usize| {
            let below = lines.get(at + 1..).unwrap_or_default().iter();
            below.take_while(|l| matches!(l, Line::Note(_))).count()
        };
        if let Some(to) = ctx.dragged(rows) {
            self.offset = to;
            // The cursor comes along, to the nearest row in sight, best with its note.
            let near = (to..lines.len().min(to + height))
                .filter_map(|n| match lines[n] {
                    Line::Row(i) if !self.rows[i].heading => Some((n, i)),
                    _ => None,
                })
                .min_by_key(|(n, _)| (n + 1 + notes(*n) > to + height, n.abs_diff(at)));
            if let Some((n, i)) = near {
                (at, self.cursor) = (n, i);
            }
        }
        // The row under the cursor comes into sight with its note, as far as there is room.
        let notes = notes(at);
        if at < self.offset {
            self.offset = at.saturating_sub(usize::from(
                at > 0 && matches!(lines[at - 1], Line::Row(i) if self.rows[i].heading),
            ));
        } else if at + 1 + notes > self.offset + height {
            self.offset = (at + 1 + notes - height).min(at);
        }
        self.offset = self.offset.min(lines.len().saturating_sub(height.max(1)));
        crate::ui::draw::scrollbar(buf, rows, lines.len(), self.offset, ctx);
        for (n, line) in lines.iter().skip(self.offset).take(height).enumerate() {
            let ly = y + n as u16;
            let i = match line {
                Line::Row(i) => *i,
                Line::Note(text) => {
                    let room = area.width.saturating_sub(indent);
                    put(buf, area.x + indent, ly, text, room, s.tone(Tone::Muted));
                    continue;
                }
                Line::Blank => continue,
            };
            let row = &self.rows[i];
            if row.heading {
                put(
                    buf,
                    area.x,
                    ly,
                    &cut(&row.label, area.width as usize, s.glyphs.ellipsis),
                    area.width,
                    s.bold(Tone::Muted),
                );
                continue;
            }
            let current = i == self.cursor;
            if current && area.x >= 2 {
                put(
                    buf,
                    area.x - 2,
                    ly,
                    s.glyphs.cursor,
                    1,
                    s.tone(Tone::Accent),
                );
            }
            let lead = if row.id.as_ref().is_some_and(|id| self.marked.contains(id)) {
                Lead::Mark
            } else {
                match row.lead {
                    Lead::Icon(icon, _) if current => Lead::Icon(icon, Tone::Accent),
                    Lead::Icon(icon, _) if row.dim => Lead::Icon(icon, Tone::Muted),
                    other => other,
                }
            };
            let style = match (current, row.dim) {
                (true, _) => s.bold(Tone::Accent),
                (false, true) => s.tone(Tone::Muted),
                (false, false) => s.tone(Tone::Normal),
            };
            // Muted reads badly on the selection. The row under the cursor is the one being read.
            let detail_tone = match (current, row.tone) {
                (true, Tone::Muted) => Tone::Normal,
                (_, tone) => tone,
            };
            draw_row(
                buf,
                area,
                ly,
                (lead, column),
                &[(&row.label, style)],
                (&[(&row.detail, s.tone(detail_tone))], false),
                ctx,
            );
            if current {
                // The whole row on the selection, from the cursor in the margin to the right
                // edge, so the eye finds its value.
                let from = area.x.saturating_sub(2);
                buf.set_style(
                    Rect::new(from, ly, area.right() - from, 1),
                    Cell::new().bg(s.selection),
                );
            }
        }
        let said = self.selected().map(about).unwrap_or_default();
        let top = whole.bottom().saturating_sub(said.len() as u16);
        for (ly, line) in (top..whole.bottom()).zip(&said).filter(|_| foot > 0) {
            put(buf, area.x, ly, line, area.width, s.tone(Tone::Normal));
        }
        y - area.y + lines.len().saturating_sub(self.offset).min(height) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_heading_alone_draws_nothing() {
        let ctx = Ctx::detached();
        let mut list: List<String> = List::new(vec![Row::heading("")]);
        let mut buf = Buffer::empty(Rect::new(0, 0, 24, 5));
        assert_eq!(list.draw(buf.area, &mut buf, &ctx), 0);
    }
}
