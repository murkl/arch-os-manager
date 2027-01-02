//! The cell grid as pixels: the embedded fonts, the cells they are drawn in, and which rows of a
//! frame are painted anew.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::thread::JoinHandle;

use fontdue::{Font, FontSettings, Metrics};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier};
use winit::dpi::PhysicalSize;

pub const REGULAR: &[u8] = include_bytes!("../../assets/fonts/FiraCode-6.2-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/FiraCode-6.2-Bold.ttf");
/// The icons src/ui/icon.rs names, cut from the Nerd Fonts symbols: each one cell wide.
const SYMBOLS: &[u8] = include_bytes!("../../assets/fonts/SymbolsNerdFontMono-3.5.1-Icons.ttf");
/// Logical pixels: the font size and the margin around the cells.
const FONT: f32 = 15.0;
pub const MARGIN: f64 = 24.0;

/// A face parsed on a thread of its own, taken over when first drawn with.
struct Face {
    bytes: &'static [u8],
    parsing: Option<JoinHandle<Font>>,
    font: Option<Font>,
}

impl Face {
    fn new(bytes: &'static [u8]) -> Face {
        Face {
            bytes,
            parsing: None,
            font: None,
        }
    }

    fn start(&mut self) {
        if self.parsing.is_none() && self.font.is_none() {
            let bytes = self.bytes;
            // A cell holds one glyph, so no ligature is ever drawn.
            let settings = FontSettings {
                load_substitutions: false,
                ..FontSettings::default()
            };
            self.parsing = Some(std::thread::spawn(move || {
                Font::from_bytes(bytes, settings).expect("embedded font")
            }));
        }
    }

    fn get(&mut self) -> &Font {
        self.start();
        if let Some(parsing) = self.parsing.take() {
            self.font = Some(parsing.join().expect("the font thread"));
        }
        self.font.as_ref().expect("parsed")
    }
}

/// Fira Code parses from the first moment of the start, for the first frame. The icons, which
/// the splash has none of, from `start`, so they hold no frame back.
pub struct Faces {
    regular: Face,
    bold: Face,
    symbols: Face,
}

impl Faces {
    pub fn new() -> Faces {
        let mut faces = Faces {
            regular: Face::new(REGULAR),
            bold: Face::new(BOLD),
            symbols: Face::new(SYMBOLS),
        };
        faces.regular.start();
        faces.bold.start();
        faces
    }

    pub fn start(&mut self) {
        self.symbols.start();
    }
}

/// The faces and the cells they are drawn in, which `rescale` sets with the window, so the
/// start never waits for a face before there is one.
pub struct Fonts {
    pub faces: Faces,
    px: f32,
    pub cell: (u32, u32),
    baseline: f32,
    cache: HashMap<(char, bool), (Metrics, Vec<u8>)>,
}

impl Fonts {
    pub fn new(faces: Faces) -> Fonts {
        Fonts {
            faces,
            px: 0.0,
            cell: (1, 1),
            baseline: 0.0,
            cache: HashMap::new(),
        }
    }

    /// The cells for this scale.
    pub fn rescale(&mut self, scale: f64) {
        let px = (FONT as f64 * scale) as f32;
        let regular = self.faces.regular.get();
        let width = regular.metrics('M', px).advance_width.round().max(1.0) as u32;
        let line = regular
            .horizontal_line_metrics(px)
            .expect("horizontal metrics");
        let glyph_height = line.ascent - line.descent;
        let height = (glyph_height * 1.25).round().max(1.0) as u32;
        self.px = px;
        self.cell = (width, height);
        self.baseline = (height as f32 - glyph_height) / 2.0 + line.ascent;
        self.cache.clear();
    }

    fn glyph(&mut self, c: char, bold: bool) -> &(Metrics, Vec<u8>) {
        let (faces, px, cell_width) = (&mut self.faces, self.px, self.cell.0 as f32);
        self.cache.entry((c, bold)).or_insert_with(|| {
            let regular = faces.regular.get();
            let icon = regular.lookup_glyph_index(c) == 0
                && faces.symbols.get().lookup_glyph_index(c) != 0;
            if icon {
                let symbols = faces.symbols.get();
                // An icon has two cells before its label. One wider is scaled down to them.
                let wide = symbols.metrics(c, px).width as f32;
                let fit = if wide > 2.0 * cell_width {
                    px * 2.0 * cell_width / wide
                } else {
                    px
                };
                symbols.rasterize(c, fit)
            } else if bold {
                faces.bold.get().rasterize(c, px)
            } else {
                regular.rasterize(c, px)
            }
        })
    }
}

/// A frame as painted, with what decides its pixels besides the cells.
#[derive(Clone)]
pub struct Shown {
    pub grid: Buffer,
    pub cursor: Option<Position>,
    /// Window width and height, and the scale of the text as bits.
    pub size: (u32, u32, u64),
    /// The theme's, which also fills the margin around the grid.
    pub background: Color,
}

/// The size a window opens with.
pub const OPENING: (u32, u32) = (1080, 720);

/// The smallest window: the 40 columns and 12 rows every page fits, inside the margin.
pub fn least(fonts: &Fonts, scale: f64) -> PhysicalSize<u32> {
    let margin = 2 * (MARGIN * scale) as u32;
    PhysicalSize::new(40 * fonts.cell.0 + margin, 12 * fonts.cell.1 + margin)
}

/// Where the grid starts inside the margin, centred, and how many cells fit.
pub fn layout(width: u32, height: u32, fonts: &Fonts, scale: f64) -> (u32, u32, Rect) {
    let margin = (MARGIN * scale) as u32;
    let (cw, ch) = fonts.cell;
    let cols = (width.saturating_sub(2 * margin) / cw).clamp(1, u16::MAX as u32);
    let rows = (height.saturating_sub(2 * margin) / ch).clamp(1, u16::MAX as u32);
    (
        (width.saturating_sub(cols * cw)) / 2,
        (height.saturating_sub(rows * ch)) / 2,
        Rect::new(0, 0, cols as u16, rows as u16),
    )
}

/// The rows to paint over a buffer that showed the frame `age` frames back, and to name to the
/// compositor, which takes over only those: what differs from the buffer or from the last frame.
/// None where all of it is painted.
pub fn repaint(shown: &[Option<Shown>; 2], age: u8, now: &Shown) -> Option<Vec<u16>> {
    let buffer = match age {
        1 => shown[0].as_ref(),
        2 => shown[1].as_ref(),
        _ => None,
    }?;
    let mut rows = Vec::new();
    for before in [buffer, shown[0].as_ref()?] {
        if before.size != now.size || before.background != now.background {
            return None;
        }
        rows.extend(changed_rows(
            &before.grid,
            before.cursor,
            &now.grid,
            now.cursor,
        )?);
    }
    rows.sort_unstable();
    rows.dedup();
    Some(rows)
}

/// The rows of `grid` that differ from `before`, each with the rows beside it, which a glyph
/// may reach into. None where the grid has another size and all of it is painted.
fn changed_rows(
    before: &Buffer,
    was: Option<Position>,
    grid: &Buffer,
    cursor: Option<Position>,
) -> Option<Vec<u16>> {
    if before.area != grid.area {
        return None;
    }
    let (w, h) = (grid.area.width as usize, grid.area.height);
    let mut changed: Vec<bool> = (0..h as usize)
        .map(|y| before.content[y * w..(y + 1) * w] != grid.content[y * w..(y + 1) * w])
        .collect();
    if was != cursor {
        for at in [was, cursor].into_iter().flatten() {
            if let Some(row) = changed.get_mut(at.y as usize) {
                *row = true;
            }
        }
    }
    Some(
        (0..h)
            .filter(|&y| (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|n| changed[n as usize]))
            .collect(),
    )
}

/// The rows as bands across the window, neighbours joined, for the compositor.
pub fn damage(rows: &[u16], oy: u32, ch: u32, width: u32) -> Vec<softbuffer::Rect> {
    let mut bands: Vec<(u32, u32)> = Vec::new();
    for &row in rows {
        match bands.last_mut() {
            Some((first, count)) if *first + *count == u32::from(row) => *count += 1,
            _ => bands.push((u32::from(row), 1)),
        }
    }
    bands
        .into_iter()
        .filter_map(|(first, count)| {
            Some(softbuffer::Rect {
                x: 0,
                y: oy + first * ch,
                width: NonZeroU32::new(width)?,
                height: NonZeroU32::new(count * ch)?,
            })
        })
        .collect()
}

/// The grid as pixels, 0RGB: all of it, or only the rows named, over what the pixels showed.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    grid: &Buffer,
    cursor: Option<Position>,
    fonts: &mut Fonts,
    style: &crate::ui::Style,
    (width, height): (u32, u32),
    scale: f64,
    pixels: &mut [u32],
    rows: Option<&[u16]>,
) {
    let (ox, oy, _) = layout(width, height, fonts, scale);
    let (cw, ch) = fonts.cell;
    let (background, text) = (rgb(style.background, 0x2e3440), rgb(style.text, 0xd8dee9));
    let mut canvas = Canvas {
        pixels,
        width,
        height,
    };
    let all: Vec<u16>;
    let rows = match rows {
        Some(rows) => {
            for &y in rows {
                canvas.fill(0, oy + u32::from(y) * ch, width, ch, background);
            }
            rows
        }
        None => {
            canvas.pixels.fill(background);
            all = (0..grid.area.height).collect();
            &all
        }
    };
    let colors = |cell: &ratatui::buffer::Cell| {
        let (fg, bg) = (rgb(cell.fg, text), rgb(cell.bg, background));
        match cell.modifier.contains(Modifier::REVERSED) {
            true => (bg, fg),
            false => (fg, bg),
        }
    };
    // Every background first: an icon reaches into the cell after it, which must not cover it.
    for &y in rows {
        for x in 0..grid.area.width {
            let (_, bg) = colors(&grid[(x, y)]);
            if bg != background {
                canvas.fill(ox + x as u32 * cw, oy + y as u32 * ch, cw, ch, bg);
            }
        }
    }
    for &y in rows {
        for x in 0..grid.area.width {
            let cell = &grid[(x, y)];
            let (fg, bg) = colors(cell);
            let (px, py) = (ox + x as u32 * cw, oy + y as u32 * ch);
            let Some(c) = cell.symbol().chars().next().filter(|c| *c != ' ') else {
                continue;
            };
            let bold = cell.modifier.contains(Modifier::BOLD);
            if !canvas.drawn(c, (px, py, cw, ch), (fg, bg), scale) {
                let baseline = fonts.baseline;
                let (m, coverage) = fonts.glyph(c, bold);
                let gx = px as i32 + m.xmin;
                let gy = py as i32 + baseline.round() as i32 - m.height as i32 - m.ymin;
                canvas.blend((gx, gy), (m.width, m.height), coverage, (fg, bg));
            }
        }
    }
    // The cursor of a text box: a bar at the start of its cell, in the cell's text colour.
    if let Some(at) = cursor.filter(|at| grid.area.contains(*at) && rows.contains(&at.y)) {
        let (fg, _) = colors(&grid[(at.x, at.y)]);
        let thin = (scale.round() as u32).max(1);
        canvas.fill(
            ox + u32::from(at.x) * cw,
            oy + u32::from(at.y) * ch + ch / 8,
            thin.max(cw / 8),
            ch - ch / 4,
            fg,
        );
    }
}

fn rgb(color: Color, default: u32) -> u32 {
    match color {
        Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        _ => default,
    }
}

/// The column and the row of the dot each bit of a Braille character stands for.
const BRAILLE: [(u32, u32); 8] = [
    (0, 0),
    (0, 1),
    (0, 2),
    (1, 0),
    (1, 1),
    (1, 2),
    (0, 3),
    (1, 3),
];

struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: u32,
    height: u32,
}

impl Canvas<'_> {
    fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, color: u32) {
        let (left, right) = (x.min(self.width), (x + w).min(self.width));
        for yy in y..(y + h).min(self.height) {
            let row = (yy * self.width) as usize;
            self.pixels[row + left as usize..row + right as usize].fill(color);
        }
    }

    fn mix(&mut self, x: i32, y: i32, alpha: f32, fg: u32, bg: u32) {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height || alpha <= 0.0 {
            return;
        }
        let a = alpha.min(1.0);
        let channel = |shift: u32| {
            let (f, b) = ((fg >> shift) & 0xff, (bg >> shift) & 0xff);
            ((b as f32 + (f as f32 - b as f32) * a).round() as u32) << shift
        };
        self.pixels[(y as u32 * self.width + x as u32) as usize] =
            channel(16) | channel(8) | channel(0);
    }

    /// A glyph by its coverage, in whole numbers, which round as `mix` does: 255 is odd, so no
    /// blend ends on a half.
    fn blend(
        &mut self,
        (x, y): (i32, i32),
        (w, h): (usize, usize),
        coverage: &[u8],
        (fg, bg): (u32, u32),
    ) {
        // The part of a length that lies on the canvas.
        let inside = |at: i32, len: usize, room: u32| {
            (-at).max(0) as usize..len.min((room as i32 - at).max(0) as usize)
        };
        let (cols, rows) = (inside(x, w, self.width), inside(y, h, self.height));
        if cols.is_empty() {
            return;
        }
        let channel = |a: u32, shift: u32| {
            let (f, b) = ((fg >> shift) & 0xff, (bg >> shift) & 0xff);
            ((b * (255 - a) + f * a + 127) / 255) << shift
        };
        for row in rows {
            let at =
                (y + row as i32) as usize * self.width as usize + (x + cols.start as i32) as usize;
            let alphas = &coverage[row * w + cols.start..row * w + cols.end];
            for (pixel, &a) in self.pixels[at..at + cols.len()].iter_mut().zip(alphas) {
                let a = u32::from(a);
                let mixed = channel(a, 16) | channel(a, 8) | channel(a, 0);
                // Chosen without a branch, so a row is blended several pixels at once.
                *pixel = if a > 0 { mixed } else { *pixel };
            }
        }
    }

    /// Lines, corners and blocks drawn to the pixel, so they meet across cells as a font's do not,
    /// and Braille, which programs draw their progress with and Fira Code has none of.
    fn drawn(
        &mut self,
        c: char,
        (x, y, w, h): (u32, u32, u32, u32),
        (fg, bg): (u32, u32),
        scale: f64,
    ) -> bool {
        let thin = scale.round().max(1.0) as u32;
        let (cx, cy) = (x + w / 2, y + h / 2);
        match c {
            '─' => self.fill(x, cy - thin / 2, w, thin, fg),
            '━' => self.fill(x, cy - thin, w, thin * 2, fg),
            '│' => self.fill(cx - thin / 2, y, thin, h, fg),
            '┃' => self.fill(cx - thin, y, thin * 2, h, fg),
            '█' => self.fill(x, y, w, h, fg),
            '▀' => self.fill(x, y, w, h / 2, fg),
            '▄' => self.fill(x, y + h / 2, w, h - h / 2, fg),
            '╭' | '╮' | '╰' | '╯' => {
                // Toward the sides the corner joins: right or left, down or up.
                let hx = if matches!(c, '╭' | '╰') {
                    1.0
                } else {
                    -1.0
                };
                let vy = if matches!(c, '╭' | '╮') {
                    1.0
                } else {
                    -1.0
                };
                let t = thin as f32;
                // The centre lines of the straight pieces, as '─' and '│' lie in their cells.
                let lx = (cx - thin / 2) as f32 + t / 2.0;
                let ly = (cy - thin / 2) as f32 + t / 2.0;
                let r = (w.min(h) / 2) as f32;
                let (ax, ay) = (lx + hx * r, ly + vy * r);
                for yy in y..y + h {
                    for xx in x..x + w {
                        let (px, py) = (xx as f32 + 0.5, yy as f32 + 0.5);
                        let alpha = if (px - ax) * hx > 0.0 {
                            t / 2.0 + 0.5 - (py - ly).abs()
                        } else if (py - ay) * vy > 0.0 {
                            t / 2.0 + 0.5 - (px - lx).abs()
                        } else {
                            let d = ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
                            t / 2.0 + 0.5 - (d - r).abs()
                        };
                        self.mix(xx as i32, yy as i32, alpha, fg, bg);
                    }
                }
            }
            '\u{2800}'..='\u{28ff}' => {
                let dot = (w / 4).min(h / 8).max(1);
                for (bit, (col, row)) in BRAILLE.into_iter().enumerate() {
                    if c as u32 >> bit & 1 == 1 {
                        let left = x + (2 * col + 1) * w / 4 - dot / 2;
                        let top = y + (2 * row + 1) * h / 8 - dot / 2;
                        self.fill(left, top, dot, dot, fg);
                    }
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A canvas after `blend`, and one after what `mix` gives in float for each pixel of the
    /// glyph.
    fn blended(
        (width, height): (u32, u32),
        (x, y): (i32, i32),
        (w, h): (usize, usize),
        coverage: &[u8],
        (fg, bg): (u32, u32),
    ) -> [Vec<u32>; 2] {
        let mut pixels = [(); 2].map(|()| vec![0xff00_0000; (width * height) as usize]);
        let [whole, float] = &mut pixels;
        let canvas = |pixels| Canvas {
            pixels,
            width,
            height,
        };
        canvas(whole).blend((x, y), (w, h), coverage, (fg, bg));
        let mut float = canvas(float);
        for (i, &a) in coverage.iter().enumerate().filter(|(_, a)| **a > 0) {
            let at = (x + (i % w) as i32, y + (i / w) as i32);
            float.mix(at.0, at.1, a as f32 / 255.0, fg, bg);
        }
        pixels
    }

    #[test]
    fn the_font_holds_the_icons_that_are_named_and_no_other() {
        let source = include_str!("icon.rs").split("\\u{").skip(1);
        // The bounds of `is` stand in single quotes.
        let named = source
            .filter_map(|rest| rest.split_once("}\""))
            .map(|(code, _)| {
                let code = u32::from_str_radix(code, 16).unwrap();
                char::from_u32(code).unwrap()
            });
        let named: BTreeSet<char> = named.collect();
        let font = Font::from_bytes(SYMBOLS, FontSettings::default()).unwrap();
        let held: BTreeSet<char> = font.chars().keys().copied().collect();
        assert_eq!(held, named);
    }

    #[test]
    fn a_glyph_blends_in_whole_numbers_as_in_float() {
        let coverage: Vec<u8> = (0..=255).collect();
        for f in 0..=255 {
            for b in 0..=255 {
                // Every pair of values in each channel.
                let colors = (f << 16 | b << 8 | (255 - f), b << 16 | f << 8 | (255 - b));
                let [whole, float] = blended((256, 1), (0, 0), (256, 1), &coverage, colors);
                assert_eq!(whole, float, "{colors:x?}");
            }
        }
    }

    #[test]
    fn a_glyph_is_cut_at_every_edge() {
        let coverage: Vec<u8> = (0..9).map(|a| a * 31).collect();
        for size in [(1, 1), (4, 3)] {
            for x in -4..=5 {
                for y in -4..=4 {
                    let at = (x, y);
                    let [whole, float] = blended(size, at, (3, 3), &coverage, (0xd8dee9, 0x2e3440));
                    assert_eq!(whole, float, "{size:?} at {at:?}");
                }
            }
        }
    }

    #[test]
    fn braille_shows_its_dots() {
        for (w, h) in [(9, 23), (18, 45)] {
            // Two columns in four rows.
            for (c, dots) in [
                ('⠀', "........"),
                ('⠋', "###....."),
                ('⠙', "##.#...."),
                ('⡇', "#.#.#.#."),
                ('⢸', ".#.#.#.#"),
                ('⣀', "......##"),
                ('⣾', ".#######"),
                ('⣿', "########"),
            ] {
                let mut pixels = vec![0; (w * h) as usize];
                let mut canvas = Canvas {
                    pixels: &mut pixels,
                    width: w,
                    height: h,
                };
                assert!(canvas.drawn(c, (0, 0, w, h), (1, 0), 1.0), "{c}");
                let mut shown = ['.'; 8];
                for at in (0..w * h).filter(|&i| pixels[i as usize] == 1) {
                    shown[(at / w * 4 / h * 2 + at % w * 2 / w) as usize] = '#';
                }
                assert_eq!(shown.iter().collect::<String>(), dots, "{c} in {w}x{h}");
            }
        }
    }

    #[test]
    fn a_fill_is_cut_at_the_edges() {
        let (width, height) = (4, 3);
        for (x, y) in [(0, 0), (1, 1), (3, 2), (4, 0), (6, 1), (0, 3), (6, 5)] {
            for (w, h) in [(0, 0), (1, 1), (2, 3), (4, 3), (9, 9)] {
                let mut pixels = vec![0; (width * height) as usize];
                let mut canvas = Canvas {
                    pixels: &mut pixels,
                    width,
                    height,
                };
                canvas.fill(x, y, w, h, 1);
                let inside =
                    |i: u32| (x..x + w).contains(&(i % width)) && (y..y + h).contains(&(i / width));
                let filled: Vec<u32> = (0..width * height).map(|i| inside(i).into()).collect();
                assert_eq!(pixels, filled, "{w}x{h} at {x} {y}");
            }
        }
    }
}
