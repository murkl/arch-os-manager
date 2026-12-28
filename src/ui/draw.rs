//! The frame every page is drawn in, and the few primitives the pages share.

use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::Rect;
use ratatui::style::Style as Cell;
use ratatui::widgets::{Clear, Widget};
use unicode_segmentation::UnicodeSegmentation;

use super::{Ctx, Does, Tone};

/// The symbols of a text with their columns, as the buffer lays them out: none for a symbol it
/// leaves out.
fn symbols(s: &str) -> impl DoubleEndedIterator<Item = (&str, usize)> {
    s.graphemes(true).map(|symbol| {
        let shown = !symbol.contains(char::is_control);
        (symbol, if shown { symbol.cell_width().into() } else { 0 })
    })
}

pub fn width(s: &str) -> usize {
    symbols(s).map(|(_, columns)| columns).sum()
}

/// The bytes of the symbols that fit in `room` columns, one after the other.
fn fitting<'a>(symbols: impl Iterator<Item = (&'a str, usize)>, room: usize) -> usize {
    let mut used = 0;
    let fits = |(_, columns): &(&str, usize)| {
        used += columns;
        used <= room
    };
    symbols
        .take_while(fits)
        .map(|(symbol, _)| symbol.len())
        .sum()
}

/// Cut to `max` columns at the end, marked.
pub fn cut(s: &str, max: usize, mark: &str) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let kept = fitting(symbols(s), max.saturating_sub(width(mark)));
    s[..kept].to_string() + if max >= width(mark) { mark } else { "" }
}

/// Cut at the front, where a path says least.
pub fn cut_front(s: &str, max: usize, mark: &str) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let kept = fitting(symbols(s).rev(), max.saturating_sub(width(mark)));
    let mark = if max >= width(mark) { mark } else { "" };
    mark.to_string() + &s[s.len() - kept..]
}

/// As many whole `pieces` as fit in `max` columns, joined by `sep`, those left out as `mark`.
pub fn fit(pieces: &[String], sep: &str, max: usize, mark: &str) -> String {
    let all = pieces.join(sep);
    if width(&all) <= max {
        return all;
    }
    let mut kept = String::new();
    for piece in pieces {
        let next = match kept.is_empty() {
            true => piece.clone(),
            false => format!("{kept}{sep}{piece}"),
        };
        if width(&next) + width(sep) + width(mark) > max {
            break;
        }
        kept = next;
    }
    match kept.is_empty() {
        true => cut(&all, max, mark),
        false => format!("{kept}{sep}{mark}"),
    }
}

/// Writes up to `max` columns and returns where it ended. A wide symbol that reaches under the
/// text goes, as ratatui shows no cell after one.
pub fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, style: Cell) -> u16 {
    if max == 0 || y >= buf.area.bottom() {
        return x;
    }
    let end = buf.set_stringn(x, y, s, max as usize, style).0;
    let reaching = (buf.area.x..x)
        .rev()
        .filter(|_| end > x)
        .find(|&at| buf[(at, y)].symbol() != " ");
    if let Some(at) = reaching.filter(|&at| buf[(at, y)].cell_width() > x - at) {
        buf[(at, y)].set_symbol(" ");
    }
    end
}

/// Word wrap. A word wider than the line is broken after its last `/` that fits, else its last
/// `-`, as paths and links read.
pub fn wrap(s: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let mut word = word.to_string();
            while width(&word) > room {
                let mut head: String = cut(&word, room, "");
                let at = head.rfind('/').or_else(|| head.rfind('-'));
                if let Some(at) = at.filter(|&at| at > 0) {
                    head.truncate(at + 1);
                }
                if head.is_empty() {
                    head = word.chars().next().map(String::from).unwrap_or_default();
                }
                word = word[head.len()..].to_string();
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(head);
            }
            if line.is_empty() {
                line = word;
            } else if width(&line) + 1 + width(&word) <= room {
                line.push(' ');
                line.push_str(&word);
            } else {
                lines.push(std::mem::replace(&mut line, word));
            }
        }
        lines.push(line);
    }
    lines
}

/// Space around the content: more where there is room.
fn padding(width: u16) -> u16 {
    match width {
        0..40 => 1,
        40..70 => 2,
        _ => 4,
    }
}

const MAX_WIDTH: u16 = 100;

/// The column the page lives in: left edge, width, header row, footer row.
pub(super) fn geometry(area: Rect) -> Option<(u16, u16, u16, u16)> {
    let pad = padding(area.width);
    let width = area.width.saturating_sub(2 * pad).min(MAX_WIDTH);
    let x = area.x + (area.width - width) / 2;
    if area.height < 6 || width < 10 {
        return None;
    }
    let margin = u16::from(area.height > 16);
    Some((x, width, area.y + margin, area.bottom() - 1 - margin))
}

/// Paints the background and, over a `path`, the header, and returns the area left for the page.
pub fn frame(area: Rect, buf: &mut Buffer, ctx: &Ctx, path: Option<&[String]>) -> Rect {
    let s = &ctx.style;
    buf.set_style(area, s.base());
    let Some((x, w, top, bottom)) = geometry(area) else {
        return area;
    };
    let content_bottom = bottom.saturating_sub(1);
    let below = |y: u16| Rect::new(x, y, w, content_bottom.saturating_sub(y));
    let Some(path) = path else {
        return below(top);
    };

    // Header: where we are on the left, on the right whether something loads, and the machine.
    let busy = if ctx.busy_shown() { s.spinner() } else { "" };
    let mut host = ctx
        .shared
        .system
        .ready()
        .map(|s| s.hostname.clone())
        .unwrap_or_default();
    let sep = format!(" {} ", s.glyphs.path);
    let brand = if s.glyphs.icons {
        format!("{}  System Manager", super::icon::ARCH)
    } else {
        "System Manager".to_string()
    };
    let mut parts = vec![(brand, s.bold(Tone::Accent))];
    for (i, p) in path.iter().enumerate() {
        parts.push((sep.clone(), s.tone(Tone::Muted)));
        let last = i + 1 == path.len();
        parts.push((
            p.clone(),
            if last {
                s.bold(Tone::Normal)
            } else {
                s.tone(Tone::Normal)
            },
        ));
    }
    let full: usize = parts.iter().map(|(t, _)| width(t)).sum();
    let right = |host: &str| {
        [busy, host]
            .iter()
            .filter(|t| !t.is_empty())
            .map(|t| width(t) + 1)
            .sum::<usize>()
            + 2
    };
    // Short of room the machine's name goes first: it says less than where we are.
    if full + right(&host) > w as usize {
        host.clear();
    }
    let room = (w as usize).saturating_sub(right(&host));
    let fixed: usize = parts[..parts.len() - 1].iter().map(|(t, _)| width(t)).sum();
    if full > room && fixed + 4 <= room {
        // A long title, such as a news item's, is cut at its end: its start says what it is.
        let last = parts.len() - 1;
        parts[last].0 = cut(&parts[last].0, room - fixed, s.glyphs.ellipsis);
    } else if full > room {
        // Narrower still, whole parts go from the front, where the path says least.
        let mark = (format!("{}{sep}", s.glyphs.ellipsis), s.tone(Tone::Muted));
        let width_of = |p: &[(String, Cell)]| p.iter().map(|(t, _)| width(t)).sum::<usize>();
        let last = parts.len() - 1;
        let from = (2..last)
            .step_by(2)
            .find(|&i| width(&mark.0) + width_of(&parts[i..]) <= room)
            .unwrap_or(last);
        let mut kept = vec![mark];
        kept.extend(parts.split_off(from));
        let fixed = width_of(&kept[..kept.len() - 1]);
        let end = kept.len() - 1;
        kept[end].0 = cut(&kept[end].0, room.saturating_sub(fixed), s.glyphs.ellipsis);
        parts = kept;
    }
    let mut cx = x;
    for (text, style) in &parts {
        cx = put(buf, cx, top, text, (x + w).saturating_sub(cx), *style);
    }
    let mut rx = x + w;
    if !host.is_empty() {
        rx -= width(&host) as u16;
        put(
            buf,
            rx,
            top,
            &host,
            width(&host) as u16,
            s.tone(Tone::Muted),
        );
        rx -= 1;
    }
    if !busy.is_empty() {
        rx -= width(busy) as u16;
        put(buf, rx, top, busy, width(busy) as u16, s.tone(Tone::Accent));
    }
    put(
        buf,
        x,
        top + 1,
        &s.glyphs.rule.repeat(w as usize),
        w,
        s.tone(Tone::Muted),
    );

    below(top + 3)
}

/// The keys of the page, dimmed under it, with the version on the right, for a moment that text
/// was copied. Drawn after the page, which knows its keys only once it has drawn.
pub fn footer(area: Rect, buf: &mut Buffer, ctx: &Ctx, hints: &[(&'static str, Does)]) {
    let s = &ctx.style;
    let Some((x, w, _, bottom)) = geometry(area) else {
        return;
    };
    let copied = ctx.copied();
    let (side, style) = match copied {
        true => {
            let told = format!("{}  {}", s.glyphs.mark, crate::i18n::t("Copied"));
            (told, s.tone(Tone::Ok))
        }
        false => (crate::version().to_string(), s.tone(Tone::Muted)),
    };
    // The pages name their keys in the glyphs of the window. The console gets them as words.
    let keys: Vec<String> = hints
        .iter()
        .map(|(k, does)| {
            let key = match *k {
                "↑↓" => s.glyphs.up_down,
                "←→" => s.glyphs.left_right,
                "⏎" => s.glyphs.enter,
                "⇞⇟" => s.glyphs.page_keys,
                other => other,
            };
            format!("{key} {}", does.label())
        })
        .collect();
    let sep = format!(" {} ", s.glyphs.separator);
    let room = (w as usize).saturating_sub(width(&side) + 3);
    // Short of room the version goes first, then whole keys from the end.
    let beside = copied || width(&keys.join(&sep)) <= room;
    let max = if beside { room } else { w as usize };
    let shown = fit(&keys, &sep, max, s.glyphs.ellipsis);
    put(buf, x, bottom, &shown, w, s.tone(Tone::Muted));
    if beside {
        let columns = width(&side) as u16;
        let from = (x + w).saturating_sub(columns);
        put(buf, from, bottom, &side, columns, style);
    }
}

/// A bar filled in `tone`. Without a fraction a segment travels along it.
pub fn bar(buf: &mut Buffer, x: u16, y: u16, w: u16, fraction: Option<f64>, tone: Tone, ctx: &Ctx) {
    let s = &ctx.style;
    put(
        buf,
        x,
        y,
        &s.glyphs.track.repeat(w as usize),
        w,
        s.base().fg(s.surface),
    );
    let (from, len) = match fraction {
        Some(f) => (0, ((f.clamp(0.0, 1.0)) * w as f64).round() as u16),
        None => {
            let len = (w / 5).max(1);
            let span = u64::from(w + len);
            let pos = (super::beats(std::time::Instant::now(), super::BEAT) % span) as u16;
            (
                pos.saturating_sub(len),
                pos.min(w) - pos.saturating_sub(len),
            )
        }
    };
    put(
        buf,
        x + from,
        y,
        &s.glyphs.bar.repeat(len as usize),
        len,
        s.tone(tone),
    );
}

/// A scrollbar as it was drawn, for the pointer to drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// What it scrolls, which tells it from another.
    pub area: Rect,
    column: u16,
    thumb: usize,
    /// The rows above the thumb.
    top: usize,
    /// The lines out of sight.
    hidden: usize,
}

impl Bar {
    /// How far below the top of the thumb a press at `x` and `y`, in cells, takes hold of it. Beside
    /// the thumb it takes the middle, which then comes under the pointer. None beside the bar,
    /// whose blank margins count as part of it.
    pub fn grab(&self, x: f64, y: f64) -> Option<f64> {
        let column = f64::from(self.column);
        let rows = f64::from(self.area.top())..f64::from(self.area.bottom());
        if !(column - 1.0..column + 2.0).contains(&x) || !rows.contains(&y) {
            return None;
        }
        let (from, thumb) = (y - rows.start - self.top as f64, self.thumb as f64);
        Some(match (0.0..thumb).contains(&from) {
            true => from,
            false => thumb / 2.0,
        })
    }

    /// The first line in sight with the pointer at `y`, which holds the thumb by `grab`.
    pub fn offset(&self, y: f64, grab: f64) -> usize {
        let way = usize::from(self.area.height) - self.thumb;
        let top = y - f64::from(self.area.top()) - grab;
        let share = (top / way.max(1) as f64).clamp(0.0, 1.0);
        (share * self.hidden as f64).round() as usize
    }
}

/// Where `area` stands in a column of `lines` from `offset`: a track in the right margin, as far
/// out as the cursor stands in the left, and a thumb as long and as far down as what is shown.
/// Nothing where everything shows.
pub fn scrollbar(buf: &mut Buffer, area: Rect, lines: usize, offset: usize, ctx: &Ctx) {
    let s = &ctx.style;
    let shown = usize::from(area.height);
    let Some(x) = [area.right() + 1, area.right()]
        .into_iter()
        .find(|&x| x < buf.area.right())
    else {
        return;
    };
    if lines <= shown || shown == 0 {
        return;
    }
    let thumb = (shown * shown / lines).max(1);
    let hidden = lines - shown;
    let top = ((shown - thumb) * offset.min(hidden) + hidden / 2) / hidden;
    for i in 0..shown {
        let (glyph, style) = match i >= top && i < top + thumb {
            true => (s.glyphs.scroll[1], s.tone(Tone::Muted)),
            false => (s.glyphs.scroll[0], s.base().fg(s.surface)),
        };
        put(buf, x, area.y + i as u16, glyph, 1, style);
    }
    ctx.bar.set(Some(Bar {
        area,
        column: x,
        thumb,
        top,
        hidden,
    }));
}

/// The width of every card.
pub const CARD: u16 = 68;
// Within a run the waiting bar lies behind the password card, which covers it.
const _: () = assert!(CARD >= BAR);

/// A bordered card in the middle of `area`, cleared. Returns its inside.
pub fn card(area: Rect, buf: &mut Buffer, h: u16, ctx: &Ctx) -> Rect {
    let s = &ctx.style;
    let w = CARD.min(area.width);
    let h = h.min(area.height);
    let x = area.x + (area.width - w) / 2;
    let y = area.y + (area.height - h) / 2;
    if w < 2 || h < 2 {
        return Rect::new(x, y, 0, 0);
    }
    let outer = Rect::new(x, y, w, h);
    // What lies under it leaves neither its text nor its inversion.
    Clear.render(outer, buf);
    for row in outer.rows() {
        put(buf, row.x, row.y, &" ".repeat(w as usize), w, s.base());
    }
    let [tl, tr, bl, br, hz, vt] = s.glyphs.border;
    let line = |l: &str, r: &str| format!("{l}{}{r}", hz.repeat(w.saturating_sub(2) as usize));
    put(buf, x, y, &line(tl, tr), w, s.tone(Tone::Muted));
    put(buf, x, y + h - 1, &line(bl, br), w, s.tone(Tone::Muted));
    for yy in y + 1..y + h - 1 {
        put(buf, x, yy, vt, 1, s.tone(Tone::Muted));
        put(buf, x + w - 1, yy, vt, 1, s.tone(Tone::Muted));
    }
    Rect::new(x + 3, y + 1, w.saturating_sub(6), h.saturating_sub(2))
}

/// Writes centred text, cut to the width.
pub fn center(buf: &mut Buffer, area: Rect, y: u16, text: &str, style: Cell, mark: &str) {
    let text = cut(text, area.width as usize, mark);
    let x = area.x + (area.width.saturating_sub(width(&text) as u16)) / 2;
    put(buf, x, y, &text, area.width, style);
}

/// Widest bar of a waiting page.
pub const BAR: u16 = 48;

/// Something that takes a while, in the middle of the page: a spinner, the title, a step under
/// it and a bar, which runs back and forth while the share is unknown. Returns the row under
/// the bar.
pub fn waiting(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    step: Option<&str>,
    fraction: Option<f64>,
    ctx: &Ctx,
) -> u16 {
    let s = &ctx.style;
    let top = area.y + area.height.saturating_sub(8) / 2;
    // Short of room the lower lines go, never onto what is under the area.
    let fits = |y: u16| y < area.bottom();
    center(buf, area, top, s.spinner(), s.bold(Tone::Accent), "");
    if fits(top + 2) {
        let bold = s.bold(Tone::Normal);
        center(buf, area, top + 2, title, bold, s.glyphs.ellipsis);
    }
    if let Some(step) = step.filter(|_| fits(top + 3)) {
        let muted = s.tone(Tone::Muted);
        center(buf, area, top + 3, step, muted, s.glyphs.ellipsis);
    }
    let w = area.width.min(BAR);
    if fits(top + 5) {
        let x = area.x + (area.width - w) / 2;
        bar(buf, x, top + 5, w, fraction, Tone::Accent, ctx);
    }
    top + 6
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row a text takes in a buffer of so many columns, cell by cell.
    fn row(text: &str, columns: u16) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, columns, 1));
        buf.set_string(0, 0, text, Cell::default());
        let cells = buf.content().iter();
        cells.map(|cell| cell.symbol().to_string()).collect()
    }

    #[test]
    fn a_scrollbar_goes_where_the_pointer_holds_it() {
        let ctx = Ctx::detached();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 14));
        let area = Rect::new(2, 2, 10, 10);
        let mut drawn = |lines, offset| {
            ctx.bar.set(None);
            scrollbar(&mut buf, area, lines, offset, &ctx);
            ctx.bar.get()
        };
        assert_eq!(drawn(10, 0), None);
        // Two of ten rows for the thumb, which goes eight rows for forty lines.
        let bar = drawn(50, 0).unwrap();
        assert_eq!((bar.thumb, bar.hidden), (2, 40));
        for (x, y) in [(11.9, 3.0), (15.0, 3.0), (13.5, 1.9), (13.5, 12.0)] {
            assert_eq!(bar.grab(x, y), None, "{x} {y}");
        }
        // Held where it is, it stays. Beside it, its middle comes under the pointer.
        let held = bar.grab(13.5, 3.5).unwrap();
        assert_eq!((held, bar.offset(3.5, held)), (1.5, 0));
        assert_eq!(bar.offset(4.5, held), 5);
        let beside = bar.grab(12.0, 7.0).unwrap();
        assert_eq!((beside, bar.offset(7.0, beside)), (1.0, 20));
        // Beyond its ends the pointer goes on without it.
        assert_eq!((bar.offset(-9.0, held), bar.offset(99.0, held)), (0, 40));
        // What is drawn there is held at the same spot again.
        let bar = drawn(50, 20).unwrap();
        assert_eq!(bar.grab(13.5, 7.0), Some(1.0));
        // A thumb that fills its one row has nowhere to go, and no line is asked for beyond.
        let row = Rect::new(2, 2, 10, 1);
        scrollbar(&mut buf, row, 5, 0, &ctx);
        assert!(ctx.bar.get().unwrap().offset(2.5, 0.5) <= 4);
    }

    #[test]
    fn a_copy_shows_beside_the_keys_for_a_moment() {
        let mut ctx = Ctx::detached();
        let area = Rect::new(0, 0, 40, 12);
        let footer = |ctx: &Ctx| {
            let mut buf = Buffer::empty(area);
            let hints = [("↑↓", Does::Choose), ("⏎", Does::Open), ("esc", Does::Menu)];
            footer(area, &mut buf, ctx, &hints);
            let cells = buf.content().iter();
            cells.map(|cell| cell.symbol()).collect::<String>()
        };
        assert!(!footer(&ctx).contains("Copied"));
        ctx.copied = Some(std::time::Instant::now());
        let shown = footer(&ctx);
        assert!(
            shown.contains("choose") && shown.contains("Copied"),
            "{shown}"
        );
        ctx.copied = std::time::Instant::now().checked_sub(crate::ui::ctx::NOTICE);
        assert!(!footer(&ctx).contains("Copied"));
    }

    #[test]
    fn a_cut_text_keeps_all_that_fits() {
        assert_eq!(cut("abcdef", 4, "…"), "abc…");
        assert_eq!(cut_front("abcdef", 4, "…"), "…def");
        assert_eq!(cut("日本語", 5, "…"), "日本…");
        assert_eq!(cut("abcd", 4, "…"), "abcd");
    }

    #[test]
    fn a_cut_text_shows_its_mark_within_the_columns() {
        let texts = [
            "ｶﾞｷﾞｸﾞｹﾞｺﾞ",
            "ﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ",
            "日本語のテキスト",
            "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}",
        ];
        for text in texts {
            for max in 1..=6 {
                let cells = row(&cut(text, max, "…"), max as u16);
                let last = cells.iter().rfind(|cell| *cell != " ");
                assert_eq!(last.unwrap(), "…", "{text} in {max}: {cells:?}");
                let cells = row(&cut_front(text, max, "…"), max as u16);
                assert_eq!(cells[0], "…", "{text} from the front in {max}: {cells:?}");
                let kept = width(&cut_front(text, max, "…"));
                assert!(kept <= max, "{text} from the front in {max}: {kept}");
            }
        }
    }

    #[test]
    fn a_word_with_a_symbol_the_buffer_leaves_out_wraps_whole() {
        let word = "\u{1b}日本語のテキスト";
        assert_eq!(wrap(word, 4).concat(), word);
    }

    #[test]
    fn a_text_is_as_wide_as_the_buffer_lays_it_out() {
        for text in ["plain", "ｶﾞ", "ﾊﾟﾊﾟ", "日本", "e\u{301}", "a\tb", "👍🏽", "لا"]
        {
            let cells = row(&format!("{text}|"), 12);
            let end = cells.iter().position(|cell| cell == "|").unwrap();
            assert_eq!(width(text), end, "{text}: {cells:?}");
        }
    }
}
