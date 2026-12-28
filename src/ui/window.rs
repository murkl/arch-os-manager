//! The interface in a window of its own: the same cells as in a terminal, drawn with an
//! embedded font. The display libraries are loaded only here, so the binary starts without them.

use std::io;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell, CellWidth};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::Modifier;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key as Named, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use winit::window::{
    CursorIcon, ResizeDirection, UserAttentionType, Window, WindowAttributes, WindowId,
};

use super::raster::{
    Faces, Fonts, MARGIN, OPENING, Shown, damage, layout, least, opening_rows, paint, repaint,
};
use crate::target::Target;
use crate::ui::{App, FRAME, Host, Key, Msg, beats, next_beat};

/// The cursor of a text box shows and hides on this beat, as a terminal's does.
const BLINK: Duration = Duration::from_millis(500);
/// The band that resizes, in logical pixels.
const EDGE: f64 = 6.0;

/// Whether a window can open here. winit takes Wayland only, at the display WAYLAND_DISPLAY
/// names, and the name outlives the session that made it.
pub fn can_open() -> bool {
    use std::env::var_os;
    reachable(var_os("WAYLAND_DISPLAY"), var_os("XDG_RUNTIME_DIR"))
}

/// The socket a display name points at, in the runtime folder unless it is a path, as libwayland
/// finds it.
fn reachable(display: Option<std::ffi::OsString>, runtime: Option<std::ffi::OsString>) -> bool {
    let Some(display) = display.filter(|d| !d.is_empty()) else {
        return false;
    };
    let path = runtime.map_or_else(
        || std::path::PathBuf::from(&display),
        |r| std::path::Path::new(&r).join(&display),
    );
    path.is_absolute() && path.exists()
}

pub fn run(start: Option<Target>) -> io::Result<()> {
    let faces = Faces::new();
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .map_err(|e| io::Error::other(format!("no display: {e}")))?;
    let proxy = Mutex::new(event_loop.create_proxy());
    let (tx, rx) = mpsc::sync_channel(crate::run::QUEUE);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = proxy.lock().unwrap().send_event(());
    });
    let send = || {
        let (to, awake) = (tx.clone(), wake.clone());
        move |msg| {
            let _ = to.send(msg);
            awake();
        }
    };
    if crate::ui::instance::handed(start, send()) {
        return Ok(());
    }
    crate::ui::end_on_signals(tx.clone(), wake.clone());
    let app = App::new(tx, wake, Host::Window, start);
    let mut win = Win::new(app, rx, faces);
    let ended = event_loop.run_app(&mut win).map_err(io::Error::other);
    win.app.attend(win.rx);
    ended?;
    win.error.map_or(Ok(()), Err)
}

/// The cell grid ratatui draws into. The window shows it once it changed, so a frame that looks
/// as the one before costs nothing more.
struct Grid {
    buffer: Buffer,
    /// Where ratatui put the cursor of a text box, none while no box is typed into.
    cursor: Option<Position>,
    /// A cell, the cursor or the size changed since the grid was last shown.
    changed: bool,
}

impl Grid {
    /// A grid to draw into, which nothing has shown yet.
    fn terminal() -> Terminal<Grid> {
        Terminal::new(Grid {
            buffer: Buffer::empty(Rect::new(0, 0, 80, 24)),
            cursor: None,
            changed: true,
        })
        .expect("an in-memory grid")
    }

    /// Takes the size of `area`, and returns whether it had another.
    fn fit(&mut self, area: Rect) -> bool {
        let other = self.buffer.area != area;
        if other {
            self.buffer = Buffer::empty(area);
            self.changed = true;
        }
        other
    }
}

impl Backend for Grid {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        for (x, y, cell) in content {
            if let Some(c) = self.buffer.cell_mut((x, y)) {
                *c = cell.clone();
                self.changed = true;
            }
            // A wide character covers the cells after it, which ratatui leaves out, as a
            // terminal overwrites them by itself.
            for covered in 1..cell.cell_width() {
                if let Some(c) = self.buffer.cell_mut((x + covered, y)) {
                    *c = cell.clone();
                    c.set_symbol(" ");
                }
            }
        }
        Ok(())
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.changed |= self.cursor.take().is_some();
        Ok(())
    }
    // Shown wherever ratatui put it, so this has nothing left to do.
    fn show_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(self.cursor.unwrap_or(Position::ORIGIN))
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, at: P) -> io::Result<()> {
        let at = Some(at.into());
        self.changed |= self.cursor != at;
        self.cursor = at;
        Ok(())
    }
    fn clear(&mut self) -> io::Result<()> {
        self.buffer.reset();
        self.changed = true;
        Ok(())
    }
    fn clear_region(&mut self, _: ClearType) -> io::Result<()> {
        self.clear()
    }
    fn size(&self) -> io::Result<Size> {
        Ok(self.buffer.area.as_size())
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: self.buffer.area.as_size(),
            pixels: Size::default(),
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Text marked with the mouse, row by row as in a terminal, between two gaps: the one before
/// the cell a position names.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Selection {
    from: Position,
    to: Position,
    /// The button is still down.
    held: bool,
}

impl Selection {
    fn is_empty(&self) -> bool {
        self.from == self.to
    }

    /// The marked cells as rows with their columns, in a grid of `width`.
    fn rows(&self, width: u16) -> impl Iterator<Item = (u16, std::ops::Range<u16>)> {
        let (mut start, mut end) = (self.from, self.to);
        if (end.y, end.x) < (start.y, start.x) {
            std::mem::swap(&mut start, &mut end);
        }
        (start.y..=end.y).map(move |y| {
            let left = if y == start.y { start.x } else { 0 };
            let right = if y == end.y { end.x } else { width };
            (y, left..right)
        })
    }

    /// The marked text, without icons and the blanks that fill a row.
    fn text(&self, grid: &Buffer) -> String {
        let row = |(y, columns): (u16, std::ops::Range<u16>)| {
            let mut text = String::new();
            let mut covered = 0;
            for x in columns {
                if x < covered {
                    continue;
                }
                let cell = &grid[(x, y)];
                covered = x + cell.cell_width();
                if !cell.symbol().starts_with(crate::ui::icon::is) {
                    text.push_str(cell.symbol());
                }
            }
            text.trim_end().to_string()
        };
        let rows: Vec<String> = self.rows(grid.area.width).map(row).collect();
        rows.join("\n")
    }

    fn mark(&self, grid: &mut Buffer, style: &crate::ui::Style) {
        for (y, columns) in self.rows(grid.area.width) {
            for x in columns {
                let cell = &mut grid[(x, y)];
                (cell.fg, cell.bg) = (style.background, style.text);
                cell.modifier.remove(Modifier::REVERSED);
            }
        }
    }
}

/// The desktop's clipboard with the display it reads. A paste that still waits for its text
/// holds both past the window.
struct Clipboard {
    board: smithay_clipboard::Clipboard,
    /// Dropped after the clipboard, in the order of the fields.
    _display: OwnedDisplayHandle,
}

struct Win {
    app: App,
    rx: Receiver<Msg>,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    terminal: Terminal<Grid>,
    fonts: Fonts,
    /// How many times as large the cells show text.
    text: f64,
    /// The size of the window before it grew for the text alone, and the one it grew to.
    grown: Option<(PhysicalSize<u32>, PhysicalSize<u32>)>,
    modifiers: ModifiersState,
    pointer: PhysicalPosition<f64>,
    selection: Option<Selection>,
    /// Where the pointer holds the thumb of the scrollbar it drags, and what that scrolls.
    grabbed: Option<(Rect, f64)>,
    /// When the next tick is due.
    wake: Instant,
    /// The cursor was shown, not hidden, when the window was last painted.
    blinked: bool,
    error: Option<io::Error>,
    /// The first frame is on the screen and the reading has begun.
    started: bool,
    /// What the last two frames showed: a buffer the compositor hands back shows one of them,
    /// so only the rows that changed since are painted.
    shown: [Option<Shown>; 2],
    /// A touchpad scrolls a little at a time: what is short of a line waits for more.
    wheel: f64,
    /// A message arrived since the grid was last composed.
    dirty: bool,
    /// The cells of a frame that dropped out of `shown`, kept for the next one.
    spare: Option<Buffer>,
    /// The desktop's clipboard. None where the display hands none out.
    clipboard: Option<Arc<Mutex<Clipboard>>>,
    /// Until when this turn of the loop takes messages, so a flood of them still gets drawn.
    due: Instant,
    /// Messages were left when the turn's time ran out, with no wake-up of their own to come.
    left: bool,
}

impl Win {
    fn new(app: App, rx: Receiver<Msg>, faces: Faces) -> Win {
        Win {
            app,
            rx,
            window: None,
            surface: None,
            terminal: Grid::terminal(),
            fonts: Fonts::new(faces),
            text: 1.0,
            grown: None,
            modifiers: ModifiersState::empty(),
            pointer: PhysicalPosition::new(0.0, 0.0),
            selection: None,
            grabbed: None,
            wake: Instant::now(),
            blinked: false,
            error: None,
            started: false,
            shown: [None, None],
            wheel: 0.0,
            dirty: true,
            spare: None,
            clipboard: None,
            due: Instant::now(),
            left: false,
        }
    }

    /// Takes the messages that wait, for as long as this turn of the loop has time.
    fn drain(&mut self, event_loop: &ActiveEventLoop) {
        loop {
            if Instant::now() >= self.due {
                self.left = true;
                return;
            }
            match self.rx.try_recv() {
                Ok(msg) => self.handle(msg, event_loop),
                Err(_) => {
                    self.left = false;
                    return;
                }
            }
        }
    }

    /// The clipboard's text as pasted, none where it holds none. Read beside the window: the
    /// program that holds the text hands it over, and one that hangs would hold the window.
    fn paste(&self) {
        let Some(clipboard) = self.clipboard.clone() else {
            return;
        };
        let send = self.app.ctx.sender();
        std::thread::spawn(move || {
            // One read at a time: behind one that hangs, every further paste would wait too.
            let Some(clipboard) = unlocked(&clipboard) else {
                return;
            };
            match clipboard.board.load() {
                Ok(text) => {
                    send(Msg::Paste(text));
                }
                Err(e) => crate::info!("nothing to paste: {e}"),
            }
        });
    }

    /// The marked text to the clipboard, which hands it out on a thread of its own.
    fn copy(&mut self, event_loop: &ActiveEventLoop) {
        let text = self.marked().filter(|text| !text.is_empty());
        let (Some(text), Some(clipboard)) = (text, self.clipboard.clone()) else {
            return;
        };
        match unlocked(&clipboard) {
            Some(clipboard) => clipboard.board.store(text),
            None => {
                crate::warn!("not copied: a paste still waits for its text");
                return;
            }
        }
        self.handle(Msg::Copied, event_loop);
    }

    fn marked(&self) -> Option<String> {
        let grid = &self.terminal.backend().buffer;
        self.selection.map(|selection| selection.text(grid))
    }

    fn select(&mut self, selection: Option<Selection>) {
        if self.selection != selection {
            self.selection = selection;
            self.terminal.backend_mut().changed = true;
            self.dirty = true;
        }
    }

    /// The pointer in cells, and the grid they lie in.
    fn pointed(&self) -> Option<(f64, f64, Rect)> {
        let window = self.window.as_ref()?;
        let size = window.inner_size();
        let (ox, oy, area) = layout(size.width, size.height, &self.fonts, window.scale_factor());
        let (cw, ch) = self.fonts.cell;
        let x = (self.pointer.x - f64::from(ox)) / f64::from(cw);
        let y = (self.pointer.y - f64::from(oy)) / f64::from(ch);
        Some((x, y, area))
    }

    /// The gap between two cells nearest to the pointer.
    fn gap(&self) -> Option<Position> {
        let (x, y, area) = self.pointed()?;
        // A float saturates as it becomes a cell, so left and above end at 0.
        let (x, y) = (x.round() as u16, y as u16);
        Some(Position::new(x.min(area.width), y.min(area.height - 1)))
    }

    /// Takes hold of the scrollbar under the pointer, where there is one.
    fn grab(&mut self) -> bool {
        let bar = self.app.ctx.bar.get();
        self.grabbed = bar.zip(self.pointed()).and_then(|(bar, (x, y, _))| {
            let grab = bar.grab(x, y)?;
            Some((bar.area, grab))
        });
        self.drag();
        self.grabbed.is_some()
    }

    /// Scrolls to where the pointer holds the thumb, as long as its scrollbar is there.
    fn drag(&mut self) {
        let Some((area, grab)) = self.grabbed else {
            return;
        };
        let bar = self.app.ctx.bar.get().filter(|bar| bar.area == area);
        if let Some((bar, (_, y, _))) = bar.zip(self.pointed()) {
            let to = bar.offset(y, grab);
            self.app.ctx.drag.set(Some((area, to)));
            self.dirty = true;
        }
    }

    fn handle(&mut self, msg: Msg, event_loop: &ActiveEventLoop) {
        if matches!(msg, Msg::Key(_) | Msg::Held(_)) {
            self.select(None);
        }
        if let Msg::Show(_, took) = &msg {
            // Refused by letting go of it: this window closes, or the other start gave up.
            if self.app.done() || took.send(()).is_err() {
                return;
            }
            if let Some(window) = &self.window {
                window.request_user_attention(Some(UserAttentionType::Informational));
            }
        }
        self.dirty = true;
        self.app.handle(msg);
        if self.app.done() {
            event_loop.exit();
        }
    }

    /// Lays the cells out anew for the size of text on this monitor. The smallest window goes
    /// with them, and so does a window that is no larger.
    fn rescale(&mut self) {
        self.text = self.app.ctx.text_scale();
        let Some(window) = &self.window else {
            return;
        };
        let scale = window.scale_factor();
        self.fonts.rescale(scale * self.text);
        self.app.ctx.rows = opening_rows(&self.fonts, scale);
        let least = least(&self.fonts, scale);
        window.set_min_inner_size(Some(least));
        let now = window.inner_size();
        let (own, next) = resized(now, self.grown, least);
        let to = match next == now {
            true => now,
            false => window.request_inner_size(next).unwrap_or(next),
        };
        self.grown = (next != own).then_some((own, to));
        window.request_redraw();
    }

    /// Draws the app into the grid, sized to the window, and returns whether a cell changed since
    /// it was last shown. Cheap, so it runs after every batch of events and the window paints only
    /// then.
    fn compose(&mut self) -> Result<bool, String> {
        if self.app.ctx.text_scale() != self.text {
            self.rescale();
        }
        let Some(window) = &self.window else {
            return Ok(false);
        };
        let size = window.inner_size();
        let (_, _, area) = layout(size.width, size.height, &self.fonts, window.scale_factor());
        if self.terminal.backend_mut().fit(area) {
            self.selection = None;
        }
        // While text is being marked the grid stands still, so it does not move away.
        if self.selection.is_some_and(|s| s.held && !s.is_empty()) {
            return Ok(self.terminal.backend().changed);
        }
        let marked = self.marked();
        let dragged = self.app.ctx.drag.get().is_some();
        let app = &mut self.app;
        self.terminal
            .draw(|f| app.draw(f))
            .map_err(|e| e.to_string())?;
        if self.marked() != marked {
            self.selection = None;
        }
        // The cursor came along as the page was drawn, and what it previews shows from then on.
        if dragged {
            return self.compose();
        }
        Ok(self.terminal.backend().changed)
    }

    /// Whether the grid has the size the window gives it now.
    fn fits(&self) -> bool {
        self.window.as_ref().is_none_or(|window| {
            let size = window.inner_size();
            let (_, _, area) = layout(size.width, size.height, &self.fonts, window.scale_factor());
            self.terminal.backend().buffer.area == area
        })
    }

    fn redraw(&mut self) -> Result<(), String> {
        // Composed already unless a message or another size came since.
        if self.dirty || !self.fits() {
            self.dirty = false;
            self.compose()?;
        }
        let (Some(window), Some(surface)) = (&self.window, self.surface.as_mut()) else {
            return Ok(());
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut pixels = surface.buffer_mut().map_err(|e| e.to_string())?;
        let cursor = self
            .terminal
            .backend()
            .cursor
            .filter(|_| blink_on(Instant::now()));
        self.blinked = cursor.is_some();
        let scale = window.scale_factor();
        let key = (size.width, size.height, (scale * self.text).to_bits());
        let mut grid = self.spare.take().unwrap_or_default();
        let composed = &self.terminal.backend().buffer;
        grid.area = composed.area;
        grid.content.clone_from(&composed.content);
        if let Some(selection) = &self.selection {
            selection.mark(&mut grid, &self.app.ctx.style);
        }
        let shown = Shown {
            grid,
            cursor,
            size: key,
            background: self.app.ctx.style.background,
        };
        let rows = repaint(&self.shown, pixels.age(), &shown);
        paint(
            &shown.grid,
            cursor,
            &mut self.fonts,
            &self.app.ctx.style,
            (size.width, size.height),
            scale,
            &mut pixels,
            rows.as_deref(),
        );
        let damage = rows.as_deref().map(|rows| {
            let (_, oy, _) = layout(size.width, size.height, &self.fonts, scale);
            damage(rows, oy, self.fonts.cell.1, size.width)
        });
        // The frame no buffer shows any more gives its cells to the next one.
        let [last, oldest] = std::mem::take(&mut self.shown);
        self.spare = oldest.map(|old| old.grid);
        self.shown = [Some(shown), last];
        self.terminal.backend_mut().changed = false;
        // Lets winit hold the next redraw for the compositor's frame on Wayland.
        window.pre_present_notify();
        match damage {
            Some(damage) => pixels.present_with_damage(&damage),
            None => pixels.present(),
        }
        .map_err(|e| e.to_string())?;
        if !self.started {
            self.app.start();
            self.fonts.faces.start();
            self.started = true;
        }
        Ok(())
    }

    /// The edge the pointer is on, for resizing a window without decorations.
    fn edge(&self) -> Option<ResizeDirection> {
        let window = self.window.as_ref()?;
        let size = window.inner_size();
        let band = EDGE * window.scale_factor();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let (w, h) = (size.width as f64, size.height as f64);
        let (left, right, top, bottom) = (x < band, x > w - band, y < band, y > h - band);
        Some(match (left, right, top, bottom) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (_, true, true, _) => ResizeDirection::NorthEast,
            (true, _, _, true) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            (true, ..) => ResizeDirection::West,
            (_, true, ..) => ResizeDirection::East,
            (_, _, true, _) => ResizeDirection::North,
            (_, _, _, true) => ResizeDirection::South,
            _ => return None,
        })
    }
}

impl ApplicationHandler<()> for Win {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = WindowAttributes::default()
            .with_title("System Manager")
            .with_decorations(false)
            .with_inner_size(LogicalSize::<u32>::from(OPENING));
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes,
            "system-manager",
            "system-manager",
        );
        let created = event_loop
            .create_window(attributes)
            .map_err(|e| e.to_string())
            .and_then(|w| {
                let w = Rc::new(w);
                let context = softbuffer::Context::new(w.clone()).map_err(|e| e.to_string())?;
                let surface =
                    softbuffer::Surface::new(&context, w.clone()).map_err(|e| e.to_string())?;
                Ok((w, surface))
            });
        match created {
            Ok((w, surface)) => {
                let display = event_loop.owned_display_handle();
                self.clipboard = match display.display_handle().map(|h| h.as_raw()) {
                    Ok(RawDisplayHandle::Wayland(raw)) => {
                        // SAFETY: the pointer is the display `display` holds open, and
                        // `Clipboard` drops it after the clipboard.
                        let board =
                            unsafe { smithay_clipboard::Clipboard::new(raw.display.as_ptr()) };
                        let clipboard = Clipboard {
                            board,
                            _display: display,
                        };
                        Some(Arc::new(Mutex::new(clipboard)))
                    }
                    _ => None,
                };
                self.window = Some(w);
                self.surface = Some(surface);
                self.rescale();
            }
            Err(e) => {
                self.error = Some(io::Error::other(format!("no window: {e}")));
                event_loop.exit();
            }
        }
    }

    // Due by the clock rather than by the cause: a stream of events, such as the pointer
    // moving, wakes the loop before the deadline every time.
    fn new_events(&mut self, event_loop: &ActiveEventLoop, _: StartCause) {
        self.due = Instant::now() + FRAME;
        if self.left {
            self.drain(event_loop);
        }
        if Instant::now() >= self.wake {
            self.handle(Msg::Tick, event_loop);
        }
    }

    // Every wake-up of a turn comes before its frame, so they share the turn's time: each on
    // its own would hold the frame and the keys back for as long as messages keep coming.
    fn user_event(&mut self, event_loop: &ActiveEventLoop, (): ()) {
        self.drain(event_loop);
    }

    // A window kept stays on the screen with nothing answering the desktop: the loop has ended,
    // and a run the interface left may still be waited for.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.surface = None;
        self.window = None;
        self.clipboard = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.handle(Msg::Close, event_loop),
            WindowEvent::Focused(focused) => self.app.focus(focused),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw() {
                    crate::error!("drawing the window: {e}");
                }
            }
            WindowEvent::Resized(_) => {
                self.handle(Msg::Resize, event_loop);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.rescale();
                self.handle(Msg::Resize, event_loop);
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && pastes(&event.logical_key, event.physical_key, self.modifiers) =>
            {
                self.paste();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && copies(&event.logical_key, event.physical_key, self.modifiers) =>
            {
                self.copy(event_loop);
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let (logical, physical) = (&event.logical_key, event.physical_key);
                for key in keys(logical, physical, event.text.as_deref(), self.modifiers) {
                    let msg = if event.repeat {
                        Msg::Held(key)
                    } else {
                        Msg::Key(key)
                    };
                    self.handle(msg, event_loop);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = position;
                self.drag();
                if let Some(selection) = self.selection.filter(|s| s.held)
                    && let Some(to) = self.gap()
                {
                    self.select(Some(Selection { to, ..selection }));
                }
                let icon = match self.edge() {
                    Some(ResizeDirection::East | ResizeDirection::West) => CursorIcon::EwResize,
                    Some(ResizeDirection::North | ResizeDirection::South) => CursorIcon::NsResize,
                    Some(ResizeDirection::NorthWest | ResizeDirection::SouthEast) => {
                        CursorIcon::NwseResize
                    }
                    Some(_) => CursorIcon::NeswResize,
                    None => CursorIcon::Default,
                };
                if let Some(w) = &self.window {
                    w.set_cursor(icon);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let Some(w) = self.window.clone() else { return };
                let header = MARGIN * w.scale_factor() + 2.0 * self.fonts.cell.1 as f64;
                // Without decorations the window moves by its header and resizes at its edges.
                let _ = match self.edge() {
                    Some(direction) => w.drag_resize_window(direction),
                    None if self.pointer.y < header => w.drag_window(),
                    None if self.grab() => {
                        self.select(None);
                        Ok(())
                    }
                    None => {
                        self.select(self.gap().map(|at| Selection {
                            from: at,
                            to: at,
                            held: true,
                        }));
                        Ok(())
                    }
                };
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.grabbed = None;
                let marked = self.selection.filter(|s| !s.is_empty());
                self.select(marked.map(|s| Selection { held: false, ..s }));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.wheel += match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    MouseScrollDelta::PixelDelta(p) => p.y / f64::from(self.fonts.cell.1),
                };
                let lines = self.wheel.trunc();
                self.wheel -= lines;
                let key = if lines > 0.0 {
                    Key::WheelUp
                } else {
                    Key::WheelDown
                };
                for _ in 0..lines.abs() as u32 {
                    self.handle(Msg::Key(key), event_loop);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let cursor = self.terminal.backend().cursor.is_some();
        // The pointer moving changes nothing drawn.
        let composed = match self.dirty && self.window.is_some() {
            true => {
                self.dirty = false;
                self.compose()
            }
            false => Ok(false),
        };
        match composed {
            // A cursor that is shown blinks: its beat redraws without a cell changing.
            Ok(changed) => {
                if (changed || (cursor && blink_on(now) != self.blinked))
                    && let Some(w) = &self.window
                {
                    w.request_redraw();
                }
            }
            Err(e) => crate::error!("drawing the window: {e}"),
        }
        self.wake = self.app.wake(now);
        if cursor {
            self.wake = self.wake.min(next_beat(now, BLINK));
        }
        // Messages left over bring no wake-up: the next turn takes them at once.
        event_loop.set_control_flow(match self.left {
            true => ControlFlow::Poll,
            false => ControlFlow::WaitUntil(self.wake),
        });
    }
}

/// The size a window has by itself, and the one it takes where `least` is the smallest. One that
/// grew for the text alone goes back, unless the person has sized it since.
fn resized(
    now: PhysicalSize<u32>,
    grown: Option<(PhysicalSize<u32>, PhysicalSize<u32>)>,
    least: PhysicalSize<u32>,
) -> (PhysicalSize<u32>, PhysicalSize<u32>) {
    let own = match grown {
        Some((before, to)) if to == now => before,
        _ => now,
    };
    let next = PhysicalSize::new(own.width.max(least.width), own.height.max(least.height));
    (own, next)
}

/// Whether the cursor is in the shown half of its beat.
fn blink_on(now: Instant) -> bool {
    beats(now, BLINK).is_multiple_of(2)
}

/// The letter a shortcut with ctrl means: the one the layout types, or where that is no Latin
/// letter the one of the key's place, as terminals read it.
fn letter(key: &Named, physical: PhysicalKey) -> Option<char> {
    use KeyCode::*;
    const PLACES: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    let Named::Character(typed) = key else {
        return None;
    };
    let typed = typed.chars().next()?;
    let place = match physical {
        PhysicalKey::Code(code) if !typed.is_ascii() => PLACES.iter().position(|k| *k == code),
        _ => None,
    };
    Some(match place {
        Some(i) => char::from(b'a' + i as u8),
        None => typed.to_ascii_lowercase(),
    })
}

/// The clipboard, none while another thread reads it.
fn unlocked(clipboard: &Mutex<Clipboard>) -> Option<MutexGuard<'_, Clipboard>> {
    match clipboard.try_lock() {
        Ok(clipboard) => Some(clipboard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Whether a key press copies, as in a terminal: ctrl+shift+c or ctrl+insert.
fn copies(key: &Named, physical: PhysicalKey, modifiers: ModifiersState) -> bool {
    let (ctrl, shift) = (modifiers.control_key(), modifiers.shift_key());
    match key {
        Named::Character(_) => ctrl && shift && letter(key, physical) == Some('c'),
        Named::Named(NamedKey::Insert) => ctrl && !shift,
        _ => false,
    }
}

/// Whether a key press pastes, as in a terminal: ctrl+shift+v or shift+insert.
fn pastes(key: &Named, physical: PhysicalKey, modifiers: ModifiersState) -> bool {
    let (ctrl, shift) = (modifiers.control_key(), modifiers.shift_key());
    match key {
        Named::Character(_) => ctrl && shift && letter(key, physical) == Some('v'),
        Named::Named(NamedKey::Insert) => shift && !ctrl,
        _ => false,
    }
}

/// The interface keys of a key the window got, with the letters it typed.
fn keys(
    key: &Named,
    physical: PhysicalKey,
    text: Option<&str>,
    modifiers: ModifiersState,
) -> Vec<Key> {
    let ctrl = modifiers.control_key();
    let shift = modifiers.shift_key();
    let named = match key {
        Named::Named(n) => Some(match n {
            NamedKey::Enter => Key::Enter,
            NamedKey::Escape => Key::Esc,
            NamedKey::Backspace if ctrl => Key::CtrlBackspace,
            NamedKey::Backspace => Key::Backspace,
            NamedKey::Delete => Key::Delete,
            NamedKey::Tab if shift => Key::BackTab,
            NamedKey::Tab => Key::Tab,
            NamedKey::ArrowUp => Key::Up,
            NamedKey::ArrowDown => Key::Down,
            NamedKey::ArrowLeft if ctrl => Key::CtrlLeft,
            NamedKey::ArrowLeft => Key::Left,
            NamedKey::ArrowRight if ctrl => Key::CtrlRight,
            NamedKey::ArrowRight => Key::Right,
            NamedKey::PageUp => Key::PageUp,
            NamedKey::PageDown => Key::PageDown,
            NamedKey::Home => Key::Home,
            NamedKey::End => Key::End,
            NamedKey::Space if ctrl => Key::Ctrl(' '),
            NamedKey::Space => Key::Char(' '),
            _ => return Vec::new(),
        }),
        Named::Character(_) if ctrl => letter(key, physical).map(Key::Ctrl),
        Named::Character(_) => None,
        _ => return Vec::new(),
    };
    match named {
        Some(k) => vec![k],
        None => text
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .map(Key::Char)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Style;

    use super::*;

    fn marked(from: (u16, u16), to: (u16, u16)) -> Selection {
        Selection {
            from: from.into(),
            to: to.into(),
            held: false,
        }
    }

    #[test]
    fn a_window_that_grew_for_the_text_goes_back_with_it() {
        let size = |(w, h)| PhysicalSize::<u32>::new(w, h);
        let (small, large) = (size((408, 324)), size((528, 396)));
        let own = size((420, 330));
        assert_eq!(resized(own, None, large), (own, large));
        assert_eq!(resized(large, Some((own, large)), small), (own, own));
        // Only the side that is short grows, and one large enough stays.
        let wide = size((900, 330));
        assert_eq!(resized(wide, None, large), (wide, size((900, 396))));
        let roomy = size((1080, 720));
        assert_eq!(resized(roomy, None, large), (roomy, roomy));
        // Sized by hand meanwhile.
        assert_eq!(resized(roomy, Some((own, large)), small), (roomy, roomy));
    }

    #[test]
    fn a_selection_takes_the_text_between_its_ends() {
        let icon = crate::ui::icon::LOG;
        let grid = Buffer::with_lines(["one two   ", "日本 x    ", &format!("{icon}  Log    ")]);
        let text = |from, to| marked(from, to).text(&grid);
        assert_eq!(text((4, 0), (7, 0)), "two");
        assert_eq!(text((7, 0), (4, 0)), "two");
        assert_eq!(text((4, 0), (4, 1)), "two\n日本");
        assert_eq!(text((0, 2), (10, 2)), "  Log");
        assert_eq!(text((8, 0), (10, 0)), "");
    }

    #[test]
    fn a_selection_shows_on_the_cells_it_takes() {
        let mut grid = Buffer::empty(Rect::new(0, 0, 3, 3));
        let style = crate::ui::Ctx::detached().style;
        marked((2, 0), (1, 2)).mark(&mut grid, &style);
        let cells = grid.content().iter();
        let shown: Vec<bool> = cells.map(|cell| cell.bg == style.text).collect();
        let (on, off) = (true, false);
        assert_eq!(shown, [off, off, on, on, on, on, on, off, off]);
    }

    #[test]
    fn copy_and_paste_have_the_keys_of_a_terminal() {
        let c = Named::Character("C".into());
        let insert = Named::Named(NamedKey::Insert);
        let place = PhysicalKey::Code(KeyCode::KeyC);
        let (ctrl, shift) = (ModifiersState::CONTROL, ModifiersState::SHIFT);
        assert!(copies(&c, place, ctrl | shift));
        assert!(!copies(&c, place, ctrl));
        assert!(copies(&insert, place, ctrl) && !pastes(&insert, place, ctrl));
        assert!(pastes(&insert, place, shift) && !copies(&insert, place, shift));
    }

    #[test]
    fn a_grid_changes_only_with_what_it_shows() {
        let mut grid = Grid::terminal();
        let mut frame = |text: &str, cursor: Option<(u16, u16)>, width| {
            grid.backend_mut().fit(Rect::new(0, 0, width, 1));
            let draw = |frame: &mut ratatui::Frame| {
                frame.buffer_mut().set_string(0, 0, text, Style::default());
                if let Some(at) = cursor {
                    frame.set_cursor_position(at);
                }
            };
            grid.draw(draw).unwrap();
            std::mem::take(&mut grid.backend_mut().changed)
        };
        assert!(frame("one", None, 4));
        assert!(!frame("one", None, 4));
        assert!(frame("two", None, 4));
        assert!(frame("two", Some((1, 0)), 4));
        assert!(!frame("two", Some((1, 0)), 4));
        assert!(frame("two", None, 4));
        assert!(frame("two", None, 5));
        assert!(!frame("two", None, 5));
    }

    #[test]
    fn a_symbol_covers_the_cells_the_buffer_gives_it() {
        let grid = Grid {
            buffer: Buffer::empty(Rect::new(0, 0, 4, 1)),
            cursor: None,
            changed: false,
        };
        let mut terminal = Terminal::new(grid).unwrap();
        for text in ["XXXX", "ｶﾞ"] {
            let draw = |frame: &mut ratatui::Frame| {
                frame.buffer_mut().set_string(0, 0, text, Style::default());
            };
            terminal.draw(draw).unwrap();
        }
        let cells = terminal.backend().buffer.content().iter();
        assert_eq!(cells.map(Cell::symbol).collect::<String>(), "ｶﾞ   ");
    }

    #[test]
    fn a_card_over_a_wide_symbol_shows_its_border() {
        let ctx = crate::ui::Ctx::detached();
        let area = Rect::new(0, 0, 72, 3);
        let grid = Grid {
            buffer: Buffer::empty(area),
            cursor: None,
            changed: false,
        };
        let mut terminal = Terminal::new(grid).unwrap();
        let rows = |buffer: &Buffer| -> Vec<String> {
            let row = |y| (0..3).map(|x| buffer[(x, y)].symbol()).collect();
            (1..3).map(row).collect()
        };
        let mut drawn = Vec::new();
        for asked in [false, true] {
            let draw = |frame: &mut ratatui::Frame| {
                let buf = frame.buffer_mut();
                for (y, text) in ["aaaa", "a日aa", "ｶﾞaa"].into_iter().enumerate() {
                    buf.set_string(0, y as u16, text, Style::default());
                }
                if asked {
                    crate::ui::card(area, buf, 3, &ctx);
                }
            };
            drawn = rows(terminal.draw(draw).unwrap().buffer);
        }
        let [_, _, corner, _, _, side] = ctx.style.glyphs.border;
        assert_eq!(drawn, [format!("a {side}"), format!("  {corner}")]);
        assert_eq!(rows(&terminal.backend().buffer), drawn);
    }
}
