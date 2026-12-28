//! Winit-owned UI, input routing, and core supervision.

use nvide_ipc::schema::{self, EditorView, KeyCode, KeyRequest, Mode, Pane, Style, ViewSize};
use nvide_render::{Block, Color, Highlight, TextColor};
use std::{
    collections::VecDeque,
    env,
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, Ime, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Window, WindowId},
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 3;
const UNHEALTHY_MISSES: u8 = 3;
const CURSOR_COLOR: Color = [130, 170, 255, 160];
const SELECTION_COLOR: Color = [70, 90, 150, 160];
const STATUS_COLOR: Color = [40, 46, 64, 255];
const HEADER_COLOR: Color = [30, 34, 48, 255];
const ACTIVE_TAB_COLOR: Color = [62, 72, 104, 255];
const EDIT_STABILIZATION: Duration = Duration::from_secs(1);
const EDIT_FINALIZER_DELAY: Duration = Duration::from_millis(50);
const EDIT_SENTINELS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Debug)]
pub struct UiError(String);

impl fmt::Display for UiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for UiError {}

pub fn run() -> Result<(), UiError> {
    let options = RunOptions::parse(env::args().skip(1))?;
    let event_loop = EventLoop::new().map_err(display_error)?;
    event_loop.set_control_flow(idle_control_flow(
        options.benchmark.is_some(),
        Instant::now() + HEARTBEAT_INTERVAL,
    ));
    let mut app = App::new(options);
    event_loop.run_app(&mut app).map_err(display_error)?;
    match app.failure.take() {
        Some(failure) => Err(UiError(failure)),
        None => Ok(()),
    }
}

fn idle_control_flow(benchmark: bool, next_heartbeat: Instant) -> ControlFlow {
    if benchmark {
        ControlFlow::Poll
    } else {
        ControlFlow::WaitUntil(next_heartbeat)
    }
}

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<nvide_render::Renderer>,
    core: Option<CoreSupervisor>,
    /// The file named on the command line.
    path: Option<String>,
    /// What the core last showed. The UI never edits it.
    view: Option<EditorView>,
    /// Set when a request went unanswered, so `view` may be behind the core.
    view_is_stale: bool,
    /// When to ask the core for a changed view.
    next_view: Option<Instant>,
    /// A notice from the UI itself, shown before the core's own message.
    status: Option<String>,
    modifiers: ModifiersState,
    /// Text an input method is still composing. The core does not know it yet.
    preedit: String,
    ime_allowed: bool,
    retry_redraw: bool,
    /// The Phase 0 benchmark's mirror of its buffer.
    text: String,
    version: u64,
    trace_id: u64,
    heartbeat_sequence: u64,
    last_heartbeat: Instant,
    failure: Option<String>,
    benchmark: Option<Benchmark>,
}

impl App {
    fn new(options: RunOptions) -> Self {
        Self {
            window: None,
            renderer: None,
            core: None,
            path: options.path,
            view: None,
            view_is_stale: false,
            next_view: None,
            status: None,
            modifiers: ModifiersState::empty(),
            preedit: String::new(),
            ime_allowed: false,
            retry_redraw: false,
            text: String::new(),
            version: 0,
            trace_id: 0,
            heartbeat_sequence: 0,
            last_heartbeat: Instant::now(),
            failure: None,
            benchmark: options.benchmark,
        }
    }

    /// A minimized window has no drawable surface; benchmark runs keep their approved path.
    fn is_minimized(&self) -> bool {
        self.benchmark.is_none()
            && self.window.as_ref().is_some_and(|window| {
                let size = window.inner_size();
                size.width == 0 || size.height == 0
            })
    }
}

/// The key to send to the core, or `None` for keys it does not handle.
fn core_key(key: &Key, modifiers: ModifiersState) -> Option<(KeyCode, String, bool)> {
    // AltGr is reported as Ctrl+Alt on Windows and still types text.
    let ctrl = modifiers.control_key() && !modifiers.alt_key();
    if modifiers.super_key() {
        // The usual key for the palette there.
        let palette = cfg!(target_os = "macos")
            && modifiers == ModifiersState::SUPER | ModifiersState::SHIFT
            && matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("p"));
        return palette.then(|| (KeyCode::Text, "P".to_owned(), true));
    }
    let code = match key {
        Key::Character(text) if !text.chars().any(char::is_control) => {
            return Some((KeyCode::Text, text.to_string(), ctrl));
        }
        Key::Named(NamedKey::Space) => return Some((KeyCode::Text, " ".to_owned(), ctrl)),
        Key::Named(NamedKey::Enter) => KeyCode::Enter,
        Key::Named(NamedKey::Tab) => KeyCode::Tab,
        Key::Named(NamedKey::Backspace) => KeyCode::Backspace,
        Key::Named(NamedKey::Delete) => KeyCode::Delete,
        Key::Named(NamedKey::Escape) => KeyCode::Escape,
        Key::Named(NamedKey::ArrowLeft) => KeyCode::Left,
        Key::Named(NamedKey::ArrowRight) => KeyCode::Right,
        Key::Named(NamedKey::ArrowUp) => KeyCode::Up,
        Key::Named(NamedKey::ArrowDown) => KeyCode::Down,
        Key::Named(NamedKey::Home) => KeyCode::Home,
        Key::Named(NamedKey::End) => KeyCode::End,
        Key::Named(NamedKey::PageUp) => KeyCode::PageUp,
        Key::Named(NamedKey::PageDown) => KeyCode::PageDown,
        _ => return None,
    };
    Some((code, String::new(), ctrl))
}

/// Why the UI asks for a view.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Reason {
    Action,
    Poll,
}

/// Whether two answers draw the same screen.
fn shows_same(old: &EditorView, new: &EditorView) -> bool {
    (&old.panes, old.mode, &old.title, old.dirty, &old.message)
        == (&new.panes, new.mode, &new.title, new.dirty, &new.message)
        && (&old.command_line, old.line, old.column, old.exit)
            == (&new.command_line, new.line, new.column, new.exit)
}

/// Text rows and columns that remain once the status line has its row.
fn text_size((rows, columns): (usize, usize)) -> ViewSize {
    ViewSize {
        rows: u16::try_from(rows.saturating_sub(1).max(1)).unwrap_or(u16::MAX),
        columns: u16::try_from(columns).unwrap_or(u16::MAX),
    }
}

fn style_color(style: Style) -> Color {
    match style {
        Style::Attribute => [214, 170, 120, 255],
        Style::Comment => [128, 138, 158, 255],
        Style::Constant => [240, 160, 120, 255],
        Style::Function => [130, 190, 255, 255],
        Style::Keyword => [200, 150, 250, 255],
        Style::Property => [150, 215, 225, 255],
        Style::String => [165, 215, 140, 255],
        Style::Type => [240, 205, 120, 255],
    }
}

fn fill(row: usize, start: usize, end: usize, color: Color) -> Highlight {
    Highlight {
        row,
        start,
        end,
        color,
        caret: false,
    }
}

/// Whether an input method may compose here. Telex would turn `dd` into `đ` and `:w` into `:ư`, so
/// commands stay plain keys. Searches are text.
fn composes(view: &EditorView) -> bool {
    match view.mode {
        Mode::Insert | Mode::Terminal => true,
        Mode::Command => !view.command_line.starts_with(':'),
        Mode::Normal | Mode::Visual | Mode::VisualLine => false,
    }
}

/// Shows text that is still being composed where it will go.
fn with_preedit(view: &EditorView, preedit: &str) -> EditorView {
    let mut view = view.clone();
    let length = u16::try_from(preedit.chars().count()).unwrap_or(u16::MAX);
    if view.mode == Mode::Command {
        view.command_line.push_str(preedit);
        return view;
    }
    for pane in &mut view.panes {
        let Some(&caret) = pane.cursors.first() else {
            continue;
        };
        if let Some(line) = pane.lines.get_mut(usize::from(caret.row)) {
            let start = usize::from(caret.start);
            // A terminal line can end before the caret.
            let before = line.chars().chain(std::iter::repeat(' ')).take(start);
            let mut composed: String = before.collect();
            composed.push_str(preedit);
            composed.extend(line.chars().skip(start));
            *line = composed;
        }
        let shift = |span: &mut schema::Span| {
            if span.row == caret.row && span.start >= caret.start {
                span.start = span.start.saturating_add(length);
            }
            if span.row == caret.row && span.end > caret.start {
                span.end = span.end.saturating_add(length);
            }
        };
        pane.cursors.iter_mut().for_each(shift);
        pane.selections.iter_mut().for_each(shift);
        pane.styles.iter_mut().for_each(|(span, _)| shift(span));
        pane.colors
            .iter_mut()
            .for_each(|color| shift(&mut color.span));
        pane.selections.push(schema::Span {
            end: caret.start.saturating_add(length),
            ..caret
        });
    }
    view
}

/// Lays out the panes above a status line on the last row.
fn scene(
    view: Option<&EditorView>,
    status: Option<&str>,
    (rows, columns): (usize, usize),
) -> Vec<Block> {
    let mut blocks = Vec::new();
    if let Some(view) = view {
        for pane in &view.panes {
            pane_blocks(pane, view.mode, &mut blocks);
        }
    }
    let mut status_block = status_line(view, status, columns);
    status_block.row = rows.saturating_sub(1);
    blocks.push(status_block);
    blocks
}

fn pane_blocks(pane: &Pane, mode: Mode, blocks: &mut Vec<Block>) {
    let (row, column) = (usize::from(pane.row), usize::from(pane.column));
    let (rows, columns) = (usize::from(pane.rows), usize::from(pane.columns));
    let tab = pane.active_tab;
    blocks.push(Block {
        row,
        column,
        columns,
        lines: vec![pane.header.clone()],
        highlights: vec![
            fill(0, 0, columns, HEADER_COLOR),
            fill(0, tab.start.into(), tab.end.into(), ACTIVE_TAB_COLOR),
        ],
        colors: Vec::new(),
    });
    if column > 0 {
        blocks.push(Block {
            row,
            column: column - 1,
            columns: 1,
            lines: Vec::new(),
            highlights: (0..rows).map(|row| fill(row, 0, 1, HEADER_COLOR)).collect(),
            colors: Vec::new(),
        });
    }
    let spans = |spans: &[schema::Span], color, caret| {
        spans
            .iter()
            .map(|span| Highlight {
                caret,
                ..fill(span.row.into(), span.start.into(), span.end.into(), color)
            })
            .collect::<Vec<_>>()
    };
    let mut highlights: Vec<Highlight> = pane
        .colors
        .iter()
        .filter(|color| color.background != 0)
        .map(|color| {
            let span = color.span;
            let [_, r, g, b] = color.background.to_be_bytes();
            let background = [r, g, b, 255];
            fill(
                span.row.into(),
                span.start.into(),
                span.end.into(),
                background,
            )
        })
        .collect();
    highlights.extend(spans(&pane.selections, SELECTION_COLOR, false));
    // While a command is typed, the caret is on the status line.
    if mode != Mode::Command {
        highlights.extend(spans(&pane.cursors, CURSOR_COLOR, mode == Mode::Insert));
    }
    blocks.push(Block {
        row: row + 1,
        column,
        columns,
        lines: pane.lines.clone(),
        highlights,
        colors: text_colors(pane),
    });
}

fn text_colors(pane: &Pane) -> Vec<TextColor> {
    let color = |span: schema::Span, color| TextColor {
        row: span.row.into(),
        start: span.start.into(),
        end: span.end.into(),
        color,
    };
    let styles = pane.styles.iter();
    let styles = styles.map(|(span, style)| color(*span, style_color(*style)));
    let terminal = pane.colors.iter().filter(|c| c.foreground != 0).map(|c| {
        let [_, r, g, b] = c.foreground.to_be_bytes();
        color(c.span, [r, g, b, 255])
    });
    // A pane shows either a file or a terminal, so the two never overlap.
    styles.chain(terminal).collect()
}

fn status_line(view: Option<&EditorView>, status: Option<&str>, columns: usize) -> Block {
    let mut highlights = vec![fill(0, 0, columns + 1, STATUS_COLOR)];
    let line = match view {
        Some(view) if view.mode == Mode::Command => {
            // Keep the end of a long command visible, with room for the caret.
            let length = view.command_line.chars().count();
            let hidden = (length + 1).saturating_sub(columns);
            let end = length - hidden;
            highlights.push(Highlight {
                caret: true,
                ..fill(0, end, end + 1, CURSOR_COLOR)
            });
            view.command_line.chars().skip(hidden).collect()
        }
        Some(view) if view.mode == Mode::Terminal => {
            let notice = status.unwrap_or(&view.message);
            format!("TERMINAL  Ctrl-T returns to the text  {notice}")
        }
        Some(view) => {
            let mode = match view.mode {
                Mode::Normal | Mode::Command | Mode::Terminal => "NORMAL",
                Mode::Insert => "INSERT",
                Mode::Visual => "VISUAL",
                Mode::VisualLine => "V-LINE",
            };
            let dirty = if view.dirty { " [+]" } else { "" };
            let notice = status.unwrap_or(&view.message);
            format!(
                "{mode}  {}{dirty}  {}:{}  {notice}",
                view.title, view.line, view.column
            )
        }
        None => status.unwrap_or_default().to_owned(),
    };
    Block {
        row: 0,
        column: 0,
        columns: columns + 1,
        lines: vec![line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(columns)
            .collect()],
        highlights,
        colors: Vec::new(),
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Keep the native window alive until its GPU surface is gone.
        drop(self.renderer.take());
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let benchmark = self.benchmark.is_some();
        let attributes = Window::default_attributes()
            .with_title("NVide")
            .with_inner_size(if benchmark {
                winit::dpi::Size::from(winit::dpi::PhysicalSize::new(1920, 1080))
            } else {
                winit::dpi::LogicalSize::new(960, 600).into()
            });
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => return self.fail(event_loop, error),
        };
        let size = window.inner_size();
        let mut renderer =
            match nvide_render::Renderer::new(window.clone(), size.width, size.height) {
                Ok(renderer) => renderer,
                Err(error) => return self.fail(event_loop, error),
            };
        if !benchmark {
            renderer.set_scale(window.scale_factor());
        }
        let needs_core = !matches!(self.benchmark, Some(Benchmark::Clear { .. }));
        if needs_core {
            match core_executable().and_then(CoreSupervisor::start) {
                Ok(core) => self.core = Some(core),
                Err(error) => self.status = Some(format!("Core unavailable: {error}")),
            }
        }
        if let Some(benchmark) = self.benchmark.as_mut() {
            if let Err(error) = benchmark.start() {
                return self.fail(event_loop, error);
            }
            if let Err(error) =
                benchmark.write_renderer_manifest(&renderer.benchmark_adapter_manifest())
            {
                return self.fail(event_loop, error);
            }
        }
        self.renderer = Some(renderer);
        self.window = Some(window.clone());
        if !benchmark {
            self.open_first_view(event_loop);
        }
        window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window.as_ref().map(|window| window.id()) != Some(window_id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.close(event_loop),
            WindowEvent::Resized(_) if self.is_minimized() => {}
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    if let Err(error) = renderer.resize(size.width, size.height) {
                        self.handle_render_error(event_loop, error);
                    }
                }
                if self.benchmark.is_none() {
                    self.refresh_view(event_loop, false);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } if self.benchmark.is_none() => {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.set_scale(scale_factor);
                }
                self.refresh_view(event_loop, false);
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if let Some((code, text, ctrl)) = core_key(&event.logical_key, self.modifiers) {
                    self.send_key(event_loop, code, text, ctrl);
                }
            }
            WindowEvent::Ime(event) if self.benchmark.is_none() => self.compose(event_loop, event),
            WindowEvent::RedrawRequested if self.is_minimized() => {}
            WindowEvent::RedrawRequested => {
                let capture_deadline = self
                    .benchmark
                    .as_ref()
                    .and_then(Benchmark::readback_deadline);
                if let Some(renderer) = self.renderer.as_mut() {
                    match renderer.render(capture_deadline) {
                        Ok(frame) => self.after_present(event_loop, frame),
                        Err(error) => self.handle_render_error(event_loop, error),
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let acknowledged = self
            .benchmark
            .as_mut()
            .map(Benchmark::display_acknowledged)
            .transpose();
        match acknowledged {
            Ok(Some(Some(action))) => {
                self.handle_benchmark_action(event_loop, action);
                return;
            }
            Ok(Some(None) | None) => {}
            Err(error) => {
                self.fail(event_loop, error);
                return;
            }
        }
        if self
            .benchmark
            .as_ref()
            .is_some_and(Benchmark::pending_timed_out)
        {
            self.fail(event_loop, "benchmark edit timed out after five seconds");
            return;
        }
        if self.next_view.is_some_and(|at| at <= Instant::now()) {
            self.poll_view(event_loop);
        }
        if self.last_heartbeat.elapsed() < HEARTBEAT_INTERVAL {
            event_loop.set_control_flow(idle_control_flow(
                self.benchmark.is_some(),
                self.next_wake(),
            ));
            return;
        }
        self.last_heartbeat = Instant::now();
        if std::mem::take(&mut self.retry_redraw) {
            self.request_redraw();
        }
        self.heartbeat_sequence = self.heartbeat_sequence.saturating_add(1);
        let health = self
            .core
            .as_mut()
            .map(|core| core.heartbeat(self.heartbeat_sequence));
        match health {
            Some(CoreHealth::Unhealthy(error)) => {
                self.set_status(Some(format!("Core degraded: {error}")));
            }
            Some(CoreHealth::Recovered) => {
                self.status = None;
                self.refresh_view(event_loop, false);
            }
            Some(CoreHealth::Healthy) if self.view_is_stale => {
                self.refresh_view(event_loop, false);
            }
            Some(CoreHealth::RestartRequired(error)) => {
                match self.core.as_mut().map(CoreSupervisor::restart) {
                    Some(Err(restart_error)) => {
                        let status = format!("Core disabled: {restart_error}");
                        self.set_status(Some(status));
                    }
                    _ => {
                        self.version = 0;
                        self.text.clear();
                        self.open_first_view(event_loop);
                        let report = self.view.as_ref().map(|view| view.message.as_str());
                        let status = match report.filter(|report| !report.is_empty()) {
                            Some(report) => format!("Core restarted: {report}"),
                            None => format!("Core restarted: {error}"),
                        };
                        self.set_status(Some(status));
                    }
                }
            }
            Some(CoreHealth::Healthy | CoreHealth::Missed) | None => {}
        }
        event_loop.set_control_flow(idle_control_flow(
            self.benchmark.is_some(),
            self.next_wake(),
        ));
    }
}

impl App {
    fn next_wake(&self) -> Instant {
        let heartbeat = self.last_heartbeat + HEARTBEAT_INTERVAL;
        self.next_view.map_or(heartbeat, |at| at.min(heartbeat))
    }

    fn request_redraw(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    fn set_status(&mut self, status: Option<String>) {
        if self.status != status {
            self.status = status;
            self.refresh_scene();
        }
    }

    fn refresh_scene(&mut self) {
        // A benchmark draws its own text.
        if self.benchmark.is_none() {
            if let Some(renderer) = self.renderer.as_mut() {
                let composed = match &self.view {
                    Some(view) if !self.preedit.is_empty() => {
                        Some(with_preedit(view, &self.preedit))
                    }
                    _ => None,
                };
                let view = composed.as_ref().or(self.view.as_ref());
                let scene = scene(view, self.status.as_deref(), renderer.grid());
                renderer.set_scene(scene);
            }
        }
        self.request_redraw();
    }

    fn text_size(&self) -> ViewSize {
        text_size(self.renderer.as_ref().map_or((1, 1), |r| r.grid()))
    }

    /// Sends one request and shows its view. Returns false when there was no answer.
    fn show(
        &mut self,
        event_loop: &ActiveEventLoop,
        reason: Reason,
        request: impl FnOnce(
            &mut nvide_ipc::Client<nvide_ipc::LocalStream>,
            u64,
            ViewSize,
        ) -> Result<EditorView, nvide_ipc::ProtocolError>,
    ) -> bool {
        self.trace_id = self.trace_id.saturating_add(1);
        let size = self.text_size();
        self.next_view = None;
        let Some(core) = self.core.as_mut() else {
            self.refresh_scene();
            return false;
        };
        match request(&mut core.client, self.trace_id, size) {
            Ok(view) => {
                self.view_is_stale = false;
                if view.refresh_ms > 0 {
                    let wait = Duration::from_millis(view.refresh_ms.into());
                    self.next_view = Some(Instant::now() + wait);
                }
                if reason == Reason::Poll {
                    if self.view.as_ref().is_some_and(|old| shows_same(old, &view)) {
                        return true;
                    }
                } else {
                    self.status = None;
                }
                let exit = view.exit;
                if let Some(window) = self.window.as_ref() {
                    let dirty = if view.dirty { "* " } else { "" };
                    window.set_title(&format!("{dirty}{} - NVide", view.title));
                }
                self.view = Some(view);
                self.follow_input_method();
                self.refresh_scene();
                if exit {
                    event_loop.exit();
                }
                true
            }
            Err(error) => {
                self.view_is_stale = true;
                self.set_status(Some(format!("Core did not answer: {error}")));
                false
            }
        }
    }

    /// Lets an input method compose text only where text is typed, so normal-mode keys stay keys.
    fn follow_input_method(&mut self) {
        let (Some(window), Some(view), Some(renderer)) = (&self.window, &self.view, &self.renderer)
        else {
            return;
        };
        let allowed = composes(view);
        if allowed != self.ime_allowed {
            self.ime_allowed = allowed;
            self.preedit.clear();
            window.set_ime_allowed(allowed);
        }
        let caret = if view.mode == Mode::Command {
            let status_row = renderer.grid().0.saturating_sub(1);
            Some((status_row, view.command_line.chars().count()))
        } else {
            view.panes.iter().find_map(|pane| {
                let caret = pane.cursors.first()?;
                let (row, column) = (pane.row + 1 + caret.row, pane.column + caret.start);
                Some((row.into(), column.into()))
            })
        };
        if let (true, Some((row, column))) = (allowed, caret) {
            // Candidate lists open beside this cell.
            let (width, height) = renderer.cell_size();
            window.set_ime_cursor_area(
                winit::dpi::PhysicalPosition::new(column as f32 * width, row as f32 * height),
                winit::dpi::PhysicalSize::new(width, height),
            );
        }
    }

    fn compose(&mut self, event_loop: &ActiveEventLoop, event: Ime) {
        match event {
            Ime::Commit(text) => {
                self.preedit.clear();
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                if !text.is_empty() {
                    self.send_key(event_loop, KeyCode::Text, text, false);
                }
            }
            Ime::Preedit(text, _) => {
                self.preedit = text;
                self.refresh_scene();
            }
            Ime::Enabled | Ime::Disabled => {
                self.preedit.clear();
                self.refresh_scene();
            }
        }
    }

    fn send_key(&mut self, event_loop: &ActiveEventLoop, code: KeyCode, text: String, ctrl: bool) {
        self.show(event_loop, Reason::Action, |client, trace_id, size| {
            client.key(&KeyRequest {
                trace_id,
                size,
                code,
                text,
                ctrl,
            })
        });
    }

    fn refresh_view(&mut self, event_loop: &ActiveEventLoop, close: bool) -> bool {
        self.show(event_loop, Reason::Action, |client, trace_id, size| {
            client.view(&schema::ViewRequest {
                trace_id,
                size,
                close,
            })
        })
    }

    /// Asks for what changed without the user. Notices stay until the user does something.
    fn poll_view(&mut self, event_loop: &ActiveEventLoop) {
        self.show(event_loop, Reason::Poll, |client, trace_id, size| {
            client.view(&schema::ViewRequest {
                trace_id,
                size,
                close: false,
            })
        });
    }

    fn open_first_view(&mut self, event_loop: &ActiveEventLoop) {
        match self.path.clone() {
            Some(path) => {
                self.show(event_loop, Reason::Action, |client, trace_id, size| {
                    client.open(&schema::OpenRequest {
                        trace_id,
                        size,
                        path,
                    })
                });
            }
            None => {
                self.refresh_view(event_loop, false);
            }
        }
    }

    /// Closes at once unless the core reports unsaved changes.
    fn close(&mut self, event_loop: &ActiveEventLoop) {
        if self.benchmark.is_some() || !self.refresh_view(event_loop, true) {
            event_loop.exit();
        }
    }

    fn after_present(&mut self, event_loop: &ActiveEventLoop, frame: nvide_render::PresentedFrame) {
        let action = self
            .benchmark
            .as_mut()
            .map(|benchmark| benchmark.presented(frame));
        if let Some(action) = action {
            self.handle_benchmark_action(event_loop, action);
        }
    }

    fn handle_benchmark_action(&mut self, event_loop: &ActiveEventLoop, action: BenchmarkAction) {
        match action {
            BenchmarkAction::Continue => {
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            BenchmarkAction::FinalizeDisplay => {
                std::thread::sleep(EDIT_FINALIZER_DELAY);
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            BenchmarkAction::AwaitDisplay => {}
            BenchmarkAction::DispatchEdit => {
                self.dispatch_benchmark_edit(event_loop);
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            BenchmarkAction::Finish => {
                if let Some(benchmark) = self.benchmark.as_ref() {
                    if let Err(error) = benchmark.write_artifact() {
                        self.failure = Some(error.to_string());
                    } else if let Some(failure) = benchmark.failure_message() {
                        self.failure = Some(failure.to_owned());
                    }
                }
                event_loop.exit();
            }
        }
    }

    fn dispatch_benchmark_edit(&mut self, event_loop: &ActiveEventLoop) {
        let Some((trace_id, character, measured)) =
            self.benchmark.as_mut().and_then(Benchmark::next_edit)
        else {
            return;
        };
        let dispatch_ns = match nvide_platform::monotonic_ns() {
            Ok(timestamp) => timestamp,
            Err(error) => return self.fail(event_loop, error),
        };
        if let Some(benchmark) = self.benchmark.as_mut() {
            benchmark.edit_dispatched(trace_id, character, measured, dispatch_ns);
        }
        let Some(core) = self.core.as_mut() else {
            return self.fail(event_loop, "benchmark edit requires the core process");
        };
        let request = schema::EditRequest {
            trace_id,
            expected_version: self.version,
            char_offset: self.text.chars().count() as u64,
            text: character.to_string(),
            dispatch_ns,
        };
        let Some(deadline) = self
            .benchmark
            .as_ref()
            .and_then(Benchmark::pending_deadline)
        else {
            return self.fail(event_loop, "benchmark edit has no trace deadline");
        };
        match core.edit_before(&request, deadline) {
            Ok(viewport)
                if viewport.trace_id == trace_id && viewport.version == self.version + 1 =>
            {
                self.version = viewport.version;
                let viewport_receive_ns = match nvide_platform::monotonic_ns() {
                    Ok(timestamp) => timestamp,
                    Err(error) => return self.fail(event_loop, error),
                };
                if let Some(benchmark) = self.benchmark.as_mut() {
                    benchmark.edit_received(trace_id, self.version, &viewport, viewport_receive_ns);
                }
                self.text = viewport.text;
                if let Some(renderer) = self.renderer.as_mut() {
                    match renderer.set_benchmark_text(&self.text) {
                        Ok(expected_frame) => {
                            if let Some(benchmark) = self.benchmark.as_mut() {
                                benchmark.shaped(
                                    trace_id,
                                    renderer.first_line_glyph_count(),
                                    &self.text,
                                    expected_frame,
                                );
                            }
                        }
                        Err(error) => self.handle_render_error(event_loop, error),
                    }
                }
            }
            Ok(_) => self.fail(event_loop, "benchmark received a stale viewport"),
            Err(error) => self.fail(event_loop, error),
        }
    }

    fn handle_render_error(
        &mut self,
        event_loop: &ActiveEventLoop,
        error: nvide_render::RenderError,
    ) {
        match error {
            nvide_render::RenderError::Timeout if self.benchmark.is_some() => {
                self.fail(event_loop, "benchmark render surface timed out");
            }
            // Retried on the next heartbeat: an occluded surface can time out repeatedly.
            nvide_render::RenderError::Timeout => self.retry_redraw = true,
            // The text is intact in the core, so only this viewport is replaced by the notice.
            nvide_render::RenderError::AtlasFull if self.benchmark.is_none() => {
                if let Some(renderer) = self.renderer.as_mut() {
                    let notice = format!("Cannot display text: {error}");
                    renderer.set_scene(scene(None, Some(&notice), renderer.grid()));
                }
                self.request_redraw();
            }
            nvide_render::RenderError::SurfaceLost => {
                if let Some(window) = self.window.as_ref() {
                    let size = window.inner_size();
                    if let Some(renderer) = self.renderer.as_mut() {
                        if let Err(error) = renderer.resize(size.width, size.height) {
                            self.fail(event_loop, error);
                        }
                    }
                }
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            fatal => self.fail(event_loop, fatal),
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: impl fmt::Display) {
        let message = error.to_string();
        if let Some(benchmark) = self.benchmark.as_mut() {
            benchmark.record_failure(&message);
            if let Err(write_error) = benchmark.write_artifact() {
                self.failure = Some(format!("{message}; artifact write failed: {write_error}"));
                event_loop.exit();
                return;
            }
        }
        self.failure = Some(message);
        event_loop.exit();
    }
}

struct RunOptions {
    benchmark: Option<Benchmark>,
    path: Option<String>,
}

impl RunOptions {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self, UiError> {
        let args = args.collect::<Vec<_>>();
        let Some(index) = args
            .iter()
            .position(|argument| argument == "--phase0-benchmark")
        else {
            return match args.as_slice() {
                [] => Ok(Self {
                    benchmark: None,
                    path: None,
                }),
                [path] if !path.starts_with('-') => Ok(Self {
                    benchmark: None,
                    path: Some(path.clone()),
                }),
                _ => Err(UiError("usage: nvide [file]".to_owned())),
            };
        };
        let kind = args
            .get(index + 1)
            .ok_or_else(|| UiError("missing benchmark kind".to_owned()))?;
        let run_id = value(&args, "--run-id")?;
        let output = PathBuf::from(value(&args, "--output")?);
        let unbound = args
            .iter()
            .any(|argument| argument == "--unbound-diagnostic");
        let benchmark = match kind.as_str() {
            "clear" => Benchmark::Clear {
                run_id,
                output,
                started: None,
                started_ns: None,
                warmup: Duration::from_secs(number(&args, "--warmup-seconds")?),
                measure: Duration::from_secs(number(&args, "--measure-seconds")?),
                frames: Vec::new(),
                failure: None,
                unbound,
            },
            "edit" => {
                let warmup_edits = count(&args, "--warmup-edits")?;
                let measure_edits = count(&args, "--measure-edits")?;
                if warmup_edits.saturating_add(measure_edits) > EDIT_SENTINELS.len() {
                    return Err(UiError(format!(
                        "edit benchmark supports at most {} unique sentinels",
                        EDIT_SENTINELS.len()
                    )));
                }
                Benchmark::Edit {
                    run_id,
                    output,
                    started: None,
                    started_ns: None,
                    warmup_edits,
                    measure_edits,
                    dispatched: 0,
                    pending: None,
                    traces: Vec::new(),
                    failure: None,
                    unbound,
                    last_readback: None,
                }
            }
            _ => return Err(UiError(format!("unknown benchmark kind {kind}"))),
        };
        Ok(Self {
            benchmark: Some(benchmark),
            path: None,
        })
    }
}

enum Benchmark {
    Clear {
        run_id: String,
        output: PathBuf,
        started: Option<Instant>,
        started_ns: Option<u64>,
        warmup: Duration,
        measure: Duration,
        frames: Vec<ClearFrame>,
        failure: Option<String>,
        unbound: bool,
    },
    Edit {
        run_id: String,
        output: PathBuf,
        started: Option<Instant>,
        started_ns: Option<u64>,
        warmup_edits: usize,
        measure_edits: usize,
        dispatched: usize,
        pending: Option<Box<Trace>>,
        traces: Vec<Trace>,
        failure: Option<String>,
        unbound: bool,
        last_readback: Option<Vec<u8>>,
    },
}

struct ClearFrame {
    sequence: u64,
    present_ns: u64,
}

struct Trace {
    started: Instant,
    trace_id: u64,
    version: Option<u64>,
    measured: bool,
    sentinel: char,
    dispatch_ns: u64,
    core_received_ns: Option<u64>,
    version_increment_ns: Option<u64>,
    viewport_emit_ns: Option<u64>,
    viewport_receive_ns: Option<u64>,
    shaped_glyphs: Option<usize>,
    sentinel_shaped: bool,
    expected_frame_sequence: Option<u64>,
    frame_sequence: Option<u64>,
    present_ns: Option<u64>,
    displayed_ns: Option<u64>,
    sentinel_pixels: bool,
    request_published: bool,
    finalizer_presented: bool,
    readback: Option<nvide_render::FrameReadback>,
}

#[derive(Clone, Copy)]
enum BenchmarkAction {
    Continue,
    FinalizeDisplay,
    AwaitDisplay,
    DispatchEdit,
    Finish,
}

impl Benchmark {
    fn start(&mut self) -> Result<(), UiError> {
        let output = match self {
            Self::Clear { output, .. } | Self::Edit { output, .. } => output,
        };
        fs::create_dir_all(output).map_err(display_error)?;
        let started_ns = nvide_platform::monotonic_ns().map_err(display_error)?;
        match self {
            Self::Clear {
                started,
                started_ns: timestamp,
                ..
            }
            | Self::Edit {
                started,
                started_ns: timestamp,
                ..
            } => {
                *started = Some(Instant::now());
                *timestamp = Some(started_ns);
            }
        }
        Ok(())
    }

    fn write_renderer_manifest(&self, contents: &str) -> Result<(), UiError> {
        let output = match self {
            Self::Clear { output, .. } | Self::Edit { output, .. } => output,
        };
        fs::write(output.join("renderer.txt"), contents).map_err(display_error)
    }

    fn pending_deadline(&self) -> Option<Instant> {
        match self {
            Self::Edit {
                pending: Some(trace),
                ..
            } => Some(trace.started + Duration::from_secs(5)),
            _ => None,
        }
    }

    fn readback_deadline(&self) -> Option<Instant> {
        match self {
            Self::Edit {
                pending: Some(trace),
                ..
            } if trace.frame_sequence.is_none() => Some(trace.started + Duration::from_secs(5)),
            _ => None,
        }
    }

    fn pending_timed_out(&self) -> bool {
        matches!(self, Self::Edit { pending: Some(trace), .. } if trace.started.elapsed() >= Duration::from_secs(5))
    }

    fn presented(&mut self, mut frame: nvide_render::PresentedFrame) -> BenchmarkAction {
        match self {
            Self::Clear {
                started,
                warmup,
                measure,
                frames,
                ..
            } => {
                let elapsed = started.map(|start| start.elapsed()).unwrap_or_default();
                if elapsed >= *warmup && elapsed < *warmup + *measure {
                    frames.push(ClearFrame {
                        sequence: frame.sequence,
                        present_ns: frame.present_ns,
                    });
                }
                if elapsed >= *warmup + *measure {
                    BenchmarkAction::Finish
                } else {
                    BenchmarkAction::Continue
                }
            }
            Self::Edit {
                started,
                warmup_edits,
                measure_edits,
                dispatched,
                pending,
                traces,
                failure,
                unbound,
                last_readback,
                ..
            } => {
                if pending.is_none() {
                    if *dispatched == 0
                        && started.is_some_and(|start| start.elapsed() < EDIT_STABILIZATION)
                    {
                        return BenchmarkAction::Continue;
                    }
                    return if *dispatched < *warmup_edits + *measure_edits {
                        BenchmarkAction::DispatchEdit
                    } else {
                        BenchmarkAction::Finish
                    };
                }
                if let Some(trace) = pending
                    .as_mut()
                    .filter(|trace| trace.frame_sequence.is_some())
                {
                    trace.finalizer_presented = true;
                    return BenchmarkAction::AwaitDisplay;
                }
                if let Some(trace) = pending.as_mut() {
                    trace.frame_sequence = Some(frame.sequence);
                    trace.present_ns = Some(frame.present_ns);
                    trace.readback = frame.readback.take();
                    trace.sentinel_pixels = trace.readback.as_ref().is_some_and(|readback| {
                        readback_changed(readback, last_readback.as_deref())
                    });
                    if let Some(readback) = trace.readback.as_ref() {
                        *last_readback = Some(readback.rgba.clone());
                    }
                    if !trace.sentinel_shaped
                        || !trace.sentinel_pixels
                        || trace.expected_frame_sequence != Some(frame.sequence)
                    {
                        *failure = Some(format!(
                            "trace {} lacks verifiable sentinel pixels or frame marker",
                            trace.trace_id
                        ));
                    }
                }
                if *unbound {
                    finish_edit(pending, traces, *dispatched, *warmup_edits + *measure_edits)
                } else {
                    BenchmarkAction::FinalizeDisplay
                }
            }
        }
    }

    fn next_edit(&mut self) -> Option<(u64, char, bool)> {
        let Self::Edit {
            warmup_edits,
            measure_edits,
            dispatched,
            ..
        } = self
        else {
            return None;
        };
        if *dispatched >= *warmup_edits + *measure_edits {
            return None;
        }
        let index = *dispatched;
        *dispatched += 1;
        let character = char::from(EDIT_SENTINELS[index]);
        Some((*dispatched as u64, character, index >= *warmup_edits))
    }

    fn edit_dispatched(&mut self, trace_id: u64, sentinel: char, measured: bool, dispatch_ns: u64) {
        if let Self::Edit { pending, .. } = self {
            *pending = Some(Box::new(Trace {
                started: Instant::now(),
                trace_id,
                version: None,
                measured,
                sentinel,
                dispatch_ns,
                core_received_ns: None,
                version_increment_ns: None,
                viewport_emit_ns: None,
                viewport_receive_ns: None,
                shaped_glyphs: None,
                sentinel_shaped: false,
                expected_frame_sequence: None,
                frame_sequence: None,
                present_ns: None,
                displayed_ns: None,
                sentinel_pixels: false,
                request_published: false,
                finalizer_presented: false,
                readback: None,
            }));
        }
    }

    fn edit_received(
        &mut self,
        trace_id: u64,
        version: u64,
        viewport: &schema::ViewportSnapshot,
        viewport_receive_ns: u64,
    ) {
        if let Self::Edit {
            pending, failure, ..
        } = self
        {
            let Some(trace) = pending.as_mut().filter(|trace| trace.trace_id == trace_id) else {
                *failure = Some(format!("trace {trace_id} has no matching dispatch"));
                return;
            };
            trace.version = Some(version);
            trace.core_received_ns = Some(viewport.core_received_ns);
            trace.version_increment_ns = Some(viewport.version_increment_ns);
            trace.viewport_emit_ns = Some(viewport.viewport_emit_ns);
            trace.viewport_receive_ns = Some(viewport_receive_ns);
            if !(trace.dispatch_ns <= viewport.core_received_ns
                && viewport.core_received_ns <= viewport.version_increment_ns
                && viewport.version_increment_ns <= viewport.viewport_emit_ns
                && viewport.viewport_emit_ns <= viewport_receive_ns)
            {
                *failure = Some(format!("trace {trace_id} has unordered timestamps"));
            }
        }
    }

    fn shaped(&mut self, trace_id: u64, glyphs: usize, text: &str, expected_frame_sequence: u64) {
        if let Self::Edit { pending, .. } = self {
            if let Some(trace) = pending.as_mut().filter(|trace| trace.trace_id == trace_id) {
                trace.shaped_glyphs = Some(glyphs);
                trace.sentinel_shaped =
                    glyphs == text.chars().count() && text.contains(trace.sentinel);
                trace.expected_frame_sequence = Some(expected_frame_sequence);
            }
        }
    }

    fn display_acknowledged(&mut self) -> Result<Option<BenchmarkAction>, UiError> {
        let Self::Edit {
            output,
            unbound,
            pending,
            traces,
            dispatched,
            warmup_edits,
            measure_edits,
            ..
        } = self
        else {
            return Ok(None);
        };
        if *unbound {
            return Ok(None);
        }
        if pending
            .as_ref()
            .is_some_and(|trace| trace.started.elapsed() >= Duration::from_secs(5))
        {
            return Err(UiError(
                "benchmark edit timed out after five seconds".to_owned(),
            ));
        }
        let Some((sequence, present_ns)) = pending
            .as_ref()
            .and_then(|trace| trace.frame_sequence.zip(trace.present_ns))
        else {
            return Ok(None);
        };
        if let Some(trace) = pending.as_mut() {
            publish_display_request(output, trace)?;
        }
        if pending
            .as_ref()
            .is_some_and(|trace| !trace.finalizer_presented)
        {
            return Ok(None);
        }
        let acknowledgements = match fs::read_to_string(output.join("displayed-ack.csv")) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(display_error(error)),
        };
        if pending
            .as_ref()
            .is_some_and(|trace| trace.started.elapsed() >= Duration::from_secs(5))
        {
            return Err(UiError(
                "benchmark edit timed out after five seconds".to_owned(),
            ));
        }
        let received_ns = nvide_platform::monotonic_ns().map_err(display_error)?;
        let Some(displayed_ns) = parse_displayed_ack(
            &acknowledgements,
            std::process::id(),
            sequence,
            present_ns,
            received_ns,
        )?
        else {
            return Ok(None);
        };
        if let Some(trace) = pending.as_mut() {
            trace.displayed_ns = Some(displayed_ns);
        }
        Ok(Some(finish_edit(
            pending,
            traces,
            *dispatched,
            *warmup_edits + *measure_edits,
        )))
    }

    fn record_failure(&mut self, message: &str) {
        let failure = match self {
            Self::Clear { failure, .. } | Self::Edit { failure, .. } => failure,
        };
        *failure = Some(message.replace(['\n', '\r'], " "));
    }

    fn failure_message(&self) -> Option<&str> {
        match self {
            Self::Clear { failure, .. } | Self::Edit { failure, .. } => failure.as_deref(),
        }
    }

    fn write_artifact(&self) -> Result<(), UiError> {
        let (run_id, output_directory) = match self {
            Self::Clear { run_id, output, .. } | Self::Edit { run_id, output, .. } => {
                (run_id, output)
            }
        };
        fs::create_dir_all(output_directory).map_err(display_error)?;
        let failure = match self {
            Self::Clear { failure, .. } | Self::Edit { failure, .. } => failure,
        };
        let unbound = match self {
            Self::Clear { unbound, .. } | Self::Edit { unbound, .. } => *unbound,
        };
        let mut manifest = format!(
            "format=nvide-phase0-runtime-v3\nrun_id={run_id}\nstatus={}\npid={}\n",
            if failure.is_some() {
                "FAILED_DIAGNOSTIC"
            } else if unbound {
                "UNBOUND_DIAGNOSTIC"
            } else {
                "BINDING_CANDIDATE_RUNTIME"
            },
            std::process::id()
        );
        if let Some(failure) = failure {
            manifest.push_str(&format!("failure={failure}\n"));
        }
        let runtime = match self {
            Self::Clear {
                frames,
                started_ns,
                warmup,
                measure,
                ..
            } => {
                manifest.push_str("kind=clear\n");
                if let Some(started_ns) = started_ns {
                    let warmup_ns = warmup.as_nanos().min(u128::from(u64::MAX)) as u64;
                    let measure_ns = measure.as_nanos().min(u128::from(u64::MAX)) as u64;
                    let measurement_start = started_ns.saturating_add(warmup_ns);
                    manifest.push_str(&format!(
                        "measurement_start_ns={measurement_start}\nmeasurement_end_ns={}\n",
                        measurement_start.saturating_add(measure_ns)
                    ));
                }
                let mut output = "frame_sequence,present_call_ns\n".to_owned();
                for frame in frames {
                    output.push_str(&format!("{},{}\n", frame.sequence, frame.present_ns));
                }
                output
            }
            Self::Edit {
                traces,
                pending,
                started_ns,
                ..
            } => {
                manifest.push_str("kind=edit\n");
                if let Some(started_ns) = started_ns {
                    manifest.push_str(&format!("run_start_ns={started_ns}\n"));
                }
                let mut output = "trace_id,version,measured,sentinel,dispatch_ns,core_received_ns,version_increment_ns,viewport_emit_ns,viewport_receive_ns,shaped_glyphs,sentinel_shaped,expected_frame_sequence,frame_sequence,present_call_ns,displayed_ns,sentinel_pixels,readback\n".to_owned();
                for trace in traces.iter().chain(pending.iter().map(Box::as_ref)) {
                    let readback_name = trace
                        .frame_sequence
                        .filter(|_| trace.readback.is_some())
                        .map(|sequence| format!("frame-{sequence}.rgba"))
                        .unwrap_or_default();
                    output.push_str(&format!(
                        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                        trace.trace_id,
                        optional(trace.version),
                        trace.measured,
                        trace.sentinel,
                        trace.dispatch_ns,
                        optional(trace.core_received_ns),
                        optional(trace.version_increment_ns),
                        optional(trace.viewport_emit_ns),
                        optional(trace.viewport_receive_ns),
                        optional(trace.shaped_glyphs),
                        trace.sentinel_shaped,
                        optional(trace.expected_frame_sequence),
                        optional(trace.frame_sequence),
                        optional(trace.present_ns),
                        optional(trace.displayed_ns),
                        trace.sentinel_pixels,
                        readback_name
                    ));
                    if let (Some(readback), Some(sequence)) =
                        (trace.readback.as_ref(), trace.frame_sequence)
                    {
                        fs::write(
                            output_directory.join(format!("frame-{sequence}.rgba")),
                            &readback.rgba,
                        )
                        .map_err(display_error)?;
                        manifest.push_str(&format!(
                            "frame_{sequence}_readback={}x{}-rgba8\n",
                            readback.width, readback.height
                        ));
                    }
                }
                output
            }
        };
        fs::write(output_directory.join("manifest.txt"), manifest).map_err(display_error)?;
        fs::write(output_directory.join("runtime.csv"), runtime).map_err(display_error)?;
        Ok(())
    }
}

fn publish_display_request(output: &Path, trace: &mut Trace) -> Result<(), UiError> {
    if trace.request_published {
        return Ok(());
    }
    let (Some(sequence), Some(present_ns)) = (trace.frame_sequence, trace.present_ns) else {
        return Ok(());
    };
    let destination = output.join(format!("displayed-request-{sequence}.csv"));
    let temporary = output.join(format!(
        ".displayed-request-{}-{sequence}.tmp",
        std::process::id()
    ));
    fs::write(
        &temporary,
        format!(
            "pid,trace_id,frame_sequence,present_ns\n{},{},{sequence},{present_ns}\n",
            std::process::id(),
            trace.trace_id
        ),
    )
    .map_err(display_error)?;
    fs::rename(temporary, destination).map_err(display_error)?;
    trace.request_published = true;
    Ok(())
}

fn finish_edit(
    pending: &mut Option<Box<Trace>>,
    traces: &mut Vec<Trace>,
    dispatched: usize,
    total: usize,
) -> BenchmarkAction {
    if let Some(trace) = pending.take() {
        if trace.measured {
            traces.push(*trace);
        }
    }
    if dispatched < total {
        BenchmarkAction::DispatchEdit
    } else {
        BenchmarkAction::Finish
    }
}

fn readback_changed(readback: &nvide_render::FrameReadback, previous: Option<&[u8]>) -> bool {
    let row_bytes = readback.width as usize * 4;
    let sentinel_bytes = row_bytes * readback.height.min(22) as usize;
    let Some(sentinel_rows) = readback.rgba.get(..sentinel_bytes) else {
        return false;
    };
    let Some(background) = sentinel_rows.get(..4) else {
        return false;
    };
    let nonuniform = sentinel_rows
        .chunks_exact(4)
        .any(|pixel| pixel != background);
    let changed = match previous {
        Some(previous) => previous.get(..sentinel_bytes) != Some(sentinel_rows),
        None => true,
    };
    nonuniform && changed
}

fn parse_displayed_ack(
    contents: &str,
    pid: u32,
    sequence: u64,
    present_ns: u64,
    received_ns: u64,
) -> Result<Option<u64>, UiError> {
    let mut lines = contents.lines();
    if lines.next() != Some("pid,frame_sequence,displayed_ns") {
        return Err(UiError(
            "invalid compositor acknowledgement header".to_owned(),
        ));
    }
    let Some(row) = lines.next() else {
        return Ok(None);
    };
    if row.is_empty() || lines.next().is_some() {
        return Err(UiError(
            "duplicate or malformed compositor acknowledgement".to_owned(),
        ));
    }
    let fields = row.split(',').collect::<Vec<_>>();
    if fields.len() != 3 {
        return Err(UiError("malformed compositor acknowledgement".to_owned()));
    }
    let acknowledged_pid = fields[0]
        .parse::<u32>()
        .map_err(|_| UiError("invalid acknowledgement PID".to_owned()))?;
    let acknowledged_sequence = fields[1]
        .parse::<u64>()
        .map_err(|_| UiError("invalid acknowledged frame sequence".to_owned()))?;
    let displayed_ns = fields[2]
        .parse::<u64>()
        .map_err(|_| UiError("invalid displayed timestamp".to_owned()))?;
    if acknowledged_pid != pid {
        return Err(UiError(
            "acknowledgement PID does not match NVide".to_owned(),
        ));
    }
    if displayed_ns > received_ns {
        return Err(UiError(
            "displayed timestamp is later than acknowledgement receipt".to_owned(),
        ));
    }
    if acknowledged_sequence < sequence {
        return Ok(None);
    }
    if acknowledged_sequence > sequence {
        return Err(UiError("acknowledgement frame is out of order".to_owned()));
    }
    if displayed_ns < present_ns {
        return Err(UiError(
            "displayed timestamp precedes the present call".to_owned(),
        ));
    }
    Ok(Some(displayed_ns))
}

fn optional(value: Option<impl fmt::Display>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

fn value(args: &[String], flag: &str) -> Result<String, UiError> {
    let index = args
        .iter()
        .position(|argument| argument == flag)
        .ok_or_else(|| UiError(format!("missing {flag}")))?;
    args.get(index + 1)
        .cloned()
        .ok_or_else(|| UiError(format!("missing value for {flag}")))
}

fn number(args: &[String], flag: &str) -> Result<u64, UiError> {
    value(args, flag)?
        .parse()
        .map_err(|_| UiError(format!("invalid integer for {flag}")))
}

fn count(args: &[String], flag: &str) -> Result<usize, UiError> {
    usize::try_from(number(args, flag)?).map_err(|_| UiError(format!("{flag} is too large")))
}

struct CoreSupervisor {
    command: CoreCommand,
    endpoint: String,
    listener: nvide_ipc::LocalListener,
    child: Child,
    client: nvide_ipc::Client<nvide_ipc::LocalStream>,
    restart_budget: RestartBudget,
    missed_heartbeats: u8,
    last_healthy: Instant,
}

impl CoreSupervisor {
    fn start(command: CoreCommand) -> Result<Self, UiError> {
        let endpoint = nvide_platform::local_endpoint().map_err(display_error)?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint).map_err(display_error)?;
        let (child, client) = spawn_core(&command, &endpoint, &listener)?;
        Ok(Self {
            command,
            endpoint,
            listener,
            child,
            client,
            restart_budget: RestartBudget::default(),
            missed_heartbeats: 0,
            last_healthy: Instant::now(),
        })
    }

    fn edit_before(
        &mut self,
        request: &schema::EditRequest,
        deadline: Instant,
    ) -> Result<schema::ViewportSnapshot, nvide_ipc::ProtocolError> {
        self.client.edit_before(request, deadline)
    }

    fn heartbeat(&mut self, sequence: u64) -> CoreHealth {
        let result = match self.child.try_wait() {
            Ok(Some(_)) => Err(UiError("core process exited".to_owned())),
            Ok(None) => self
                .client
                .heartbeat_before(sequence, Instant::now() + HEARTBEAT_INTERVAL)
                .map_err(display_error),
            Err(error) => Err(display_error(error)),
        };
        match result {
            Ok(()) => {
                let recovered = self.missed_heartbeats >= UNHEALTHY_MISSES;
                self.missed_heartbeats = 0;
                self.last_healthy = Instant::now();
                if recovered {
                    CoreHealth::Recovered
                } else {
                    CoreHealth::Healthy
                }
            }
            Err(error) => {
                self.missed_heartbeats = self.missed_heartbeats.saturating_add(1);
                failed_core_health(
                    self.missed_heartbeats,
                    self.last_healthy.elapsed(),
                    error.to_string(),
                )
            }
        }
    }

    fn restart(&mut self) -> Result<(), UiError> {
        let now = Instant::now();
        let backoff = self.restart_budget.record(now)?;
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::thread::sleep(backoff);
        let (child, client) = spawn_core(&self.command, &self.endpoint, &self.listener)?;
        self.child = child;
        self.client = client;
        self.missed_heartbeats = 0;
        self.last_healthy = Instant::now();
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
enum CoreHealth {
    Healthy,
    Recovered,
    Missed,
    Unhealthy(String),
    RestartRequired(String),
}

fn failed_core_health(missed: u8, elapsed: Duration, error: String) -> CoreHealth {
    if elapsed >= Duration::from_secs(5) {
        CoreHealth::RestartRequired(error)
    } else if missed >= UNHEALTHY_MISSES {
        CoreHealth::Unhealthy(error)
    } else {
        CoreHealth::Missed
    }
}

#[derive(Default)]
struct RestartBudget {
    crashes: VecDeque<Instant>,
}

impl RestartBudget {
    fn record(&mut self, now: Instant) -> Result<Duration, UiError> {
        while self
            .crashes
            .front()
            .is_some_and(|restart| now.duration_since(*restart) > RESTART_WINDOW)
        {
            self.crashes.pop_front();
        }
        if self.crashes.len() >= MAX_RESTARTS {
            return Err(UiError(format!(
                "restart budget exhausted ({MAX_RESTARTS} crashes in {}s)",
                RESTART_WINDOW.as_secs()
            )));
        }
        let backoff = Duration::from_millis(100 * (1_u64 << self.crashes.len().min(4)));
        self.crashes.push_back(now);
        Ok(backoff)
    }
}

impl Drop for CoreSupervisor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_core(
    command: &CoreCommand,
    endpoint: &str,
    listener: &nvide_ipc::LocalListener,
) -> Result<(Child, nvide_ipc::Client<nvide_ipc::LocalStream>), UiError> {
    let mut process = Command::new(&command.executable);
    process.args(&command.arguments);
    if command.endpoint_via_env {
        process.env(nvide_platform::NRPC_ENDPOINT_ENV, endpoint);
    } else {
        process.arg("--endpoint").arg(endpoint);
    }
    let mut child = process
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(display_error)?;
    let stream = match listener.accept() {
        Ok(stream) => stream,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(display_error(error));
        }
    };
    let client = match nvide_ipc::Client::connect(stream, schema::Role::Ui) {
        Ok(client) => client,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(display_error(error));
        }
    };
    Ok((child, client))
}

#[derive(Clone)]
struct CoreCommand {
    executable: PathBuf,
    arguments: Vec<String>,
    endpoint_via_env: bool,
}

fn core_executable() -> Result<CoreCommand, UiError> {
    if let Some(path) = env::var_os("NVIDE_CORE_BIN") {
        return Ok(CoreCommand {
            executable: path.into(),
            arguments: Vec::new(),
            endpoint_via_env: false,
        });
    }
    Ok(CoreCommand {
        executable: nvide_platform::sibling_executable("nvide-core").map_err(display_error)?,
        arguments: Vec::new(),
        endpoint_via_env: false,
    })
}

fn display_error(error: impl fmt::Display) -> UiError {
    UiError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_command(test_name: &str, ignored: bool) -> Result<CoreCommand, UiError> {
        let mut arguments = Vec::new();
        if ignored {
            arguments.push("--ignored".to_owned());
        }
        arguments.extend([
            "--exact".to_owned(),
            test_name.to_owned(),
            "--nocapture".to_owned(),
        ]);
        Ok(CoreCommand {
            executable: env::current_exe().map_err(display_error)?,
            arguments,
            endpoint_via_env: true,
        })
    }

    #[test]
    #[ignore]
    fn phase0_supervisor_core_fixture() -> Result<(), Box<dyn Error>> {
        let endpoint = env::var(nvide_platform::NRPC_ENDPOINT_ENV)?;
        let stream = nvide_ipc::LocalStream::connect(&endpoint)?;
        let mut version = 0_u64;
        let mut text = String::new();
        nvide_ipc::serve(stream, schema::Role::Core, move |request| {
            let nvide_ipc::Request::Edit(request) = request else {
                return Err(schema::RpcError {
                    code: schema::ErrorCode::UnknownMethod,
                    message: "the fixture only edits".to_owned(),
                });
            };
            let core_received_ns =
                nvide_ipc::platform_monotonic_ns().map_err(|error| schema::RpcError {
                    code: schema::ErrorCode::Internal,
                    message: error.to_string(),
                })?;
            if request.expected_version != version {
                return Err(schema::RpcError {
                    code: schema::ErrorCode::InvalidArgument,
                    message: "stale fixture version".to_owned(),
                });
            }
            version = version.saturating_add(1);
            text.push_str(&request.text);
            let version_increment_ns =
                nvide_ipc::platform_monotonic_ns().map_err(|error| schema::RpcError {
                    code: schema::ErrorCode::Internal,
                    message: error.to_string(),
                })?;
            Ok(nvide_ipc::Response::Viewport(schema::ViewportSnapshot {
                trace_id: request.trace_id,
                version,
                text: text.clone(),
                core_received_ns,
                version_increment_ns,
                viewport_emit_ns: nvide_ipc::platform_monotonic_ns().map_err(|error| {
                    schema::RpcError {
                        code: schema::ErrorCode::Internal,
                        message: error.to_string(),
                    }
                })?,
            }))
        })?;
        Ok(())
    }

    #[test]
    #[ignore]
    fn phase0_hung_core_fixture() -> Result<(), Box<dyn Error>> {
        use std::io::Write;

        let endpoint = env::var(nvide_platform::NRPC_ENDPOINT_ENV)?;
        let mut stream = nvide_ipc::LocalStream::connect(&endpoint)?;
        let mut session = nvide_ipc::Session::new(
            nvide_ipc::Side::Listener,
            schema::Role::Core,
            nvide_ipc::MAX_PAYLOAD,
        );
        let hello = nvide_ipc::read_frame(&mut stream, nvide_ipc::MAX_PAYLOAD)?
            .ok_or("hung fixture received no handshake")?;
        session.accept_hello(hello)?.write_to(&mut stream)?;
        stream.flush()?;
        std::thread::sleep(Duration::from_secs(10));
        Ok(())
    }

    #[test]
    fn restart_budget_exhausts_and_drops_old_crashes() -> Result<(), UiError> {
        let now = Instant::now();
        let mut budget = RestartBudget::default();
        for second in 0..MAX_RESTARTS {
            budget.record(now + Duration::from_secs(second as u64))?;
        }
        assert!(budget.record(now + Duration::from_secs(4)).is_err());
        budget.record(now + RESTART_WINDOW + Duration::from_secs(MAX_RESTARTS as u64))?;
        assert_eq!(budget.crashes.len(), 1);
        Ok(())
    }

    #[test]
    fn heartbeat_policy_degrades_then_restarts() {
        assert_eq!(
            failed_core_health(2, Duration::from_secs(2), "missed".to_owned()),
            CoreHealth::Missed
        );
        assert_eq!(
            failed_core_health(3, Duration::from_secs(3), "missed".to_owned()),
            CoreHealth::Unhealthy("missed".to_owned())
        );
        assert_eq!(
            failed_core_health(5, Duration::from_secs(5), "missed".to_owned()),
            CoreHealth::RestartRequired("missed".to_owned())
        );
    }

    #[test]
    fn idle_ui_schedules_heartbeat_wakeup() {
        assert!(matches!(
            idle_control_flow(false, Instant::now() + HEARTBEAT_INTERVAL),
            ControlFlow::WaitUntil(_)
        ));
        assert_eq!(idle_control_flow(true, Instant::now()), ControlFlow::Poll);
    }

    #[test]
    fn displayed_ack_gates_the_next_edit_and_readback_must_change() -> Result<(), UiError> {
        let output = env::temp_dir().join(format!(
            "nvide-display-ack-test-{}-{}",
            std::process::id(),
            nvide_platform::monotonic_ns().map_err(display_error)?
        ));
        fs::create_dir_all(&output).map_err(display_error)?;
        let mut benchmark = Benchmark::Edit {
            run_id: "ack-test".to_owned(),
            output: output.clone(),
            started: Some(Instant::now()),
            started_ns: Some(1),
            warmup_edits: 0,
            measure_edits: 1,
            dispatched: 1,
            pending: None,
            traces: Vec::new(),
            failure: None,
            unbound: false,
            last_readback: None,
        };
        benchmark.edit_dispatched(1, 'A', true, 1);
        assert_eq!(benchmark.pending_deadline(), benchmark.readback_deadline());
        benchmark.shaped(1, 1, "A", 2);
        assert!(matches!(
            benchmark.presented(nvide_render::PresentedFrame {
                sequence: 2,
                present_ns: 100,
                readback: Some(nvide_render::FrameReadback {
                    width: 2,
                    height: 1,
                    rgba: vec![1, 2, 3, 4, 9, 8, 7, 6],
                }),
            }),
            BenchmarkAction::FinalizeDisplay
        ));
        assert!(benchmark.display_acknowledged()?.is_none());
        assert_eq!(
            fs::read_to_string(output.join("displayed-request-2.csv")).map_err(display_error)?,
            format!(
                "pid,trace_id,frame_sequence,present_ns\n{},1,2,100\n",
                std::process::id()
            )
        );
        fs::write(
            output.join("displayed-ack.csv"),
            format!(
                "pid,frame_sequence,displayed_ns\n{},2,101\n",
                std::process::id()
            ),
        )
        .map_err(display_error)?;
        assert!(benchmark.display_acknowledged()?.is_none());
        assert!(matches!(
            benchmark.presented(nvide_render::PresentedFrame {
                sequence: 3,
                present_ns: 110,
                readback: None,
            }),
            BenchmarkAction::AwaitDisplay
        ));
        if let Benchmark::Edit {
            pending: Some(trace),
            ..
        } = &benchmark
        {
            assert_eq!(
                (
                    trace.frame_sequence,
                    trace.present_ns,
                    trace.finalizer_presented
                ),
                (Some(2), Some(100), true)
            );
        }
        if let Benchmark::Edit {
            pending: Some(trace),
            ..
        } = &mut benchmark
        {
            trace.started = Instant::now() - Duration::from_secs(5);
        }
        assert!(benchmark.display_acknowledged().is_err());
        if let Benchmark::Edit {
            pending: Some(trace),
            ..
        } = &mut benchmark
        {
            trace.started = Instant::now();
        }
        assert!(matches!(
            benchmark.display_acknowledged()?,
            Some(BenchmarkAction::Finish)
        ));
        if let Benchmark::Edit { traces, .. } = benchmark {
            assert_eq!(
                traces.first().and_then(|trace| trace.displayed_ns),
                Some(101)
            );
        }

        let changed = nvide_render::FrameReadback {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 9, 8, 7, 6],
        };
        assert!(readback_changed(&changed, None));
        assert!(!readback_changed(&changed, Some(&changed.rgba)));
        assert!(
            parse_displayed_ack("pid,frame_sequence,displayed_ns\n1,3,101\n", 1, 2, 100, 101)
                .is_err()
        );
        assert!(
            parse_displayed_ack("pid,frame_sequence,displayed_ns\n1,2,102\n", 1, 2, 100, 101)
                .is_err()
        );
        assert_eq!(
            parse_displayed_ack("pid,frame_sequence,displayed_ns\n1,1,101\n", 1, 2, 100, 101)?,
            None
        );
        fs::remove_dir_all(output).map_err(display_error)?;
        Ok(())
    }

    #[test]
    fn edit_benchmark_stabilizes_before_first_dispatch() {
        let mut benchmark = Benchmark::Edit {
            run_id: "stabilization-test".to_owned(),
            output: PathBuf::new(),
            started: Some(Instant::now()),
            started_ns: Some(1),
            warmup_edits: 1,
            measure_edits: 0,
            dispatched: 0,
            pending: None,
            traces: Vec::new(),
            failure: None,
            unbound: false,
            last_readback: None,
        };
        let frame = || nvide_render::PresentedFrame {
            sequence: 1,
            present_ns: 1,
            readback: None,
        };
        assert!(matches!(
            benchmark.presented(frame()),
            BenchmarkAction::Continue
        ));
        if let Benchmark::Edit { started, .. } = &mut benchmark {
            *started = Some(Instant::now() - EDIT_STABILIZATION);
        }
        assert!(matches!(
            benchmark.presented(frame()),
            BenchmarkAction::DispatchEdit
        ));
    }

    #[test]
    fn supervisor_restarts_rebinds_and_exhausts_real_budget() -> Result<(), Box<dyn Error>> {
        let command = fixture_command("tests::phase0_supervisor_core_fixture", true)?;
        let mut supervisor = CoreSupervisor::start(command)?;
        assert_eq!(supervisor.heartbeat(1), CoreHealth::Healthy);

        supervisor.child.kill()?;
        supervisor.child.wait()?;
        supervisor.last_healthy = Instant::now() - Duration::from_secs(3);
        assert_eq!(supervisor.heartbeat(2), CoreHealth::Missed);
        assert_eq!(supervisor.heartbeat(3), CoreHealth::Missed);
        assert!(matches!(supervisor.heartbeat(4), CoreHealth::Unhealthy(_)));
        supervisor.last_healthy = Instant::now() - Duration::from_secs(5);
        assert!(matches!(
            supervisor.heartbeat(5),
            CoreHealth::RestartRequired(_)
        ));
        supervisor.restart()?;
        assert_eq!(supervisor.heartbeat(6), CoreHealth::Healthy);

        let dispatch_ns = nvide_ipc::platform_monotonic_ns()?;
        let viewport = supervisor.client.edit(&schema::EditRequest {
            trace_id: 9,
            expected_version: 0,
            char_offset: 0,
            text: "restart-ok".to_owned(),
            dispatch_ns,
        })?;
        assert_eq!(
            (viewport.version, viewport.text.as_str()),
            (1, "restart-ok")
        );

        for _ in 0..2 {
            supervisor.child.kill()?;
            supervisor.child.wait()?;
            supervisor.restart()?;
        }
        supervisor.child.kill()?;
        supervisor.child.wait()?;
        assert!(supervisor.restart().is_err());
        Ok(())
    }

    #[test]
    fn hung_core_misses_three_heartbeats_before_restart() -> Result<(), Box<dyn Error>> {
        let command = fixture_command("tests::phase0_hung_core_fixture", true)?;
        let mut supervisor = CoreSupervisor::start(command)?;
        assert_eq!(supervisor.heartbeat(1), CoreHealth::Missed);
        assert_eq!(supervisor.heartbeat(2), CoreHealth::Missed);
        assert!(matches!(supervisor.heartbeat(3), CoreHealth::Unhealthy(_)));
        assert!(matches!(supervisor.heartbeat(4), CoreHealth::Unhealthy(_)));
        assert!(matches!(
            supervisor.heartbeat(5),
            CoreHealth::RestartRequired(_)
        ));
        Ok(())
    }

    #[cfg(unix)]
    fn signal(supervisor: &CoreSupervisor, name: &str) -> Result<(), Box<dyn Error>> {
        let status = Command::new("kill")
            .args([name, &supervisor.child.id().to_string()])
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("kill {name} failed").into())
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_core_recovers_without_a_restart() -> Result<(), Box<dyn Error>> {
        let command = fixture_command("tests::phase0_supervisor_core_fixture", true)?;
        let mut supervisor = CoreSupervisor::start(command)?;
        let pid = supervisor.child.id();
        assert_eq!(supervisor.heartbeat(1), CoreHealth::Healthy);

        signal(&supervisor, "-STOP")?;
        assert_eq!(supervisor.heartbeat(2), CoreHealth::Missed);
        signal(&supervisor, "-CONT")?;
        assert_eq!(supervisor.heartbeat(3), CoreHealth::Healthy);

        signal(&supervisor, "-STOP")?;
        assert_eq!(supervisor.heartbeat(4), CoreHealth::Missed);
        assert_eq!(supervisor.heartbeat(5), CoreHealth::Missed);
        assert!(matches!(supervisor.heartbeat(6), CoreHealth::Unhealthy(_)));
        signal(&supervisor, "-CONT")?;
        assert_eq!(supervisor.heartbeat(7), CoreHealth::Recovered);
        assert_eq!(supervisor.child.id(), pid);
        Ok(())
    }

    #[test]
    fn keys_map_to_the_core_and_system_shortcuts_do_not() {
        let letter = Key::Character("c".into());
        let none = ModifiersState::empty();
        let text = |text: &str, ctrl| Some((KeyCode::Text, text.to_owned(), ctrl));
        assert_eq!(core_key(&letter, none), text("c", false));
        assert_eq!(core_key(&letter, ModifiersState::CONTROL), text("c", true));
        assert_eq!(
            core_key(&Key::Named(NamedKey::Space), none),
            text(" ", false)
        );
        assert_eq!(
            core_key(&Key::Named(NamedKey::Enter), none),
            Some((KeyCode::Enter, String::new(), false))
        );
        assert_eq!(core_key(&Key::Named(NamedKey::F1), none), None);
        assert_eq!(core_key(&letter, ModifiersState::SUPER), None);
        let palette = core_key(
            &Key::Character("p".into()),
            ModifiersState::SUPER | ModifiersState::SHIFT,
        );
        let expected = text("P", true).filter(|_| cfg!(target_os = "macos"));
        assert_eq!(palette, expected);
        assert_eq!(
            core_key(&letter, ModifiersState::CONTROL | ModifiersState::ALT),
            text("c", false)
        );
    }

    fn view(mode: Mode) -> EditorView {
        let span = |start| schema::Span {
            row: 0,
            start,
            end: start + 1,
        };
        EditorView {
            trace_id: 1,
            version: 1,
            panes: vec![Pane {
                row: 0,
                column: 31,
                rows: 3,
                columns: 8,
                header: " a.rs + ".to_owned(),
                active_tab: span(1),
                lines: vec!["one".to_owned(), "two".to_owned()],
                cursors: vec![span(0)],
                selections: vec![span(1)],
                styles: vec![(span(2), Style::String)],
                colors: Vec::new(),
            }],
            mode,
            title: "a.rs".to_owned(),
            dirty: true,
            message: "saved".to_owned(),
            command_line: ":w long".to_owned(),
            line: 3,
            column: 4,
            exit: false,
            refresh_ms: 0,
        }
    }

    #[test]
    fn panes_sit_above_the_status_line() {
        let shown = scene(Some(&view(Mode::Normal)), None, (4, 40));
        let [header, separator, text, status] = shown.as_slice() else {
            unreachable!("one pane needs four blocks: {shown:?}");
        };
        assert_eq!((header.row, header.column, header.columns), (0, 31, 8));
        assert_eq!((separator.column, separator.highlights.len()), (30, 3));
        assert_eq!((text.row, text.column), (1, 31));
        assert_eq!(text.lines, ["one", "two"]);
        let colors: Vec<_> = text.colors.iter().map(|c| (c.start, c.color)).collect();
        assert_eq!(colors, [(2, style_color(Style::String))]);
        assert_eq!(
            text.highlights,
            [fill(0, 1, 2, SELECTION_COLOR), fill(0, 0, 1, CURSOR_COLOR)]
        );
        assert_eq!(status.row, 3);
        assert_eq!(status.lines, ["NORMAL  a.rs [+]  3:4  saved"]);

        let insert = scene(Some(&view(Mode::Insert)), Some("Core\ndegraded"), (4, 80));
        assert!(insert[2].highlights[1].caret);
        // A UI notice replaces the core's message but not the text.
        assert_eq!(insert[2].lines, ["one", "two"]);
        assert_eq!(insert[3].lines, ["INSERT  a.rs [+]  3:4  Core degraded"]);
    }

    #[test]
    fn composed_text_shows_at_the_caret_before_it_is_typed() {
        let mut typed = view(Mode::Insert);
        typed.panes[0].cursors[0].start = 1;
        typed.panes[0].cursors[0].end = 2;
        let shown = with_preedit(&typed, "vi\u{1ec7}");
        let pane = &shown.panes[0];
        let columns = |span: &schema::Span| (span.row, span.start, span.end);
        assert_eq!(pane.lines, ["ovi\u{1ec7}ne", "two"]);
        assert_eq!(columns(&pane.cursors[0]), (0, 4, 5));
        assert_eq!(columns(&pane.styles[0].0), (0, 5, 6));
        let selections: Vec<_> = pane.selections.iter().map(columns).collect();
        assert_eq!(selections, [(0, 4, 5), (0, 1, 4)]);

        // Past the end of a line, as in a terminal.
        typed.panes[0].cursors[0].start = 5;
        assert_eq!(with_preedit(&typed, "a").panes[0].lines[0], "one  a");
        typed.mode = Mode::Command;
        let shown = with_preedit(&typed, "a");
        assert_eq!(shown.command_line, ":w longa");
        assert_eq!(shown.panes, typed.panes);

        assert!(!composes(&typed) && !composes(&view(Mode::Normal)));
        typed.command_line = "/long".to_owned();
        assert!(composes(&typed) && composes(&view(Mode::Insert)));
    }

    #[test]
    fn a_terminal_brings_its_own_colors() {
        let mut shown = view(Mode::Terminal);
        let mut colored = schema::ColoredSpan {
            span: shown.panes[0].cursors[0],
            foreground: 0xFF01_0203,
            background: 0,
        };
        shown.panes[0].styles.clear();
        shown.panes[0].selections.clear();
        shown.panes[0].colors.push(colored);
        colored.span.row = 1;
        (colored.foreground, colored.background) = (0, 0xFF04_0506);
        shown.panes[0].colors.push(colored);
        let blocks = scene(Some(&shown), None, (4, 80));
        let color = |c: &TextColor| (c.row, c.color);
        assert_eq!(
            blocks[2].colors.iter().map(color).collect::<Vec<_>>(),
            [(0, [1, 2, 3, 255])]
        );
        assert_eq!(blocks[2].highlights[0].color, [4, 5, 6, 255]);
        assert!(blocks[3].lines[0].starts_with("TERMINAL  Ctrl-T"));

        let mut later = shown.clone();
        (later.trace_id, later.refresh_ms, later.version) = (99, 100, 7);
        assert!(shows_same(&shown, &later));
        later.panes[0].lines[0].push('!');
        assert!(!shows_same(&shown, &later));
    }

    #[test]
    fn a_long_command_keeps_its_caret_visible() {
        let shown = scene(Some(&view(Mode::Command)), None, (4, 5));
        assert_eq!(shown[2].highlights.len(), 1, "only the selection");
        assert_eq!(shown[3].lines, ["long"]);
        assert_eq!(shown[3].highlights[1].start, 4);
        // Nothing here may depend on the window being large enough.
        assert_eq!(scene(None, Some("x"), (1, 1))[0].lines, ["x"]);
        let tiny = status_line(Some(&view(Mode::Command)), None, 1);
        assert_eq!(tiny.lines, [""]);
    }

    #[test]
    fn one_file_may_be_named() -> Result<(), UiError> {
        let parse = |args: &[&str]| RunOptions::parse(args.iter().map(|a| (*a).to_owned()));
        assert_eq!(parse(&[])?.path, None);
        assert_eq!(parse(&["a.rs"])?.path.as_deref(), Some("a.rs"));
        assert!(parse(&["a.rs", "b.rs"]).is_err());
        assert!(parse(&["--nope"]).is_err());
        Ok(())
    }

    #[test]
    fn child_exit_before_connect_is_reported() -> Result<(), UiError> {
        let command = fixture_command("tests::no_such_test", false)?;
        let started = Instant::now();
        let error = CoreSupervisor::start(command)
            .err()
            .ok_or_else(|| UiError("fixture unexpectedly connected".to_owned()))?;
        assert!(error.to_string().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(7));
        Ok(())
    }
}
