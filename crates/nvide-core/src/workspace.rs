//! The open documents, the windows showing them, and the answers to NRPC 1.1 requests.

use crate::{
    config::{Action, Config, Event, Lookup, Output, Raised},
    document::Document,
    editor::{Editor, Effect, Key, Register, Visible},
    explorer::{Choice, Explorer},
    layout::{neighbour, Direction, Layout, Rect, WindowId},
    terminal::{Screen, Terminal},
};
use nvide_buffer::Buffer;
use nvide_ipc::schema::{
    EditorView, KeyCode, KeyRequest, Mode, OpenRequest, Pane, Span, Style, ViewRequest, ViewSize,
};
use nvide_syntax::{Highlighter, Language, Styler};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

type DocumentId = usize;

/// Bounds one view message well below the NRPC payload limit.
const MAX_ROWS: u16 = 1_000;
const MAX_COLUMNS: u16 = 2_000;
/// How long one answer may wait for highlighting before it goes out without colors.
const HIGHLIGHT_PATIENCE: Duration = Duration::from_millis(8);
/// How far one request can go through events that raise more events (P1.2).
const MAX_EVENT_DEPTH: usize = 8;
const MAX_EVENTS: usize = 64;
/// How soon a view that waits for something is worth asking for again.
const REFRESH_MS: u16 = 16;
const EXPLORER_COLUMNS: usize = 30;
/// The smallest window a split may leave, including its header.
const MIN_ROWS: usize = 3;
const MIN_COLUMNS: usize = 10;

#[derive(Default)]
struct Tab {
    document: DocumentId,
    editor: Editor,
}

/// `tabs` is never empty and `active` is always a valid index.
struct Window {
    tabs: Vec<Tab>,
    active: usize,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            tabs: vec![Tab::default()],
            active: 0,
        }
    }
}

pub struct Workspace {
    documents: BTreeMap<DocumentId, Document>,
    windows: BTreeMap<WindowId, Window>,
    layout: Layout,
    focused: WindowId,
    explorer: Option<Explorer>,
    in_explorer: bool,
    terminal: Option<Terminal>,
    /// A hidden terminal keeps running.
    terminal_shown: bool,
    in_terminal: bool,
    /// `Ctrl-W` was pressed and its direction has not arrived.
    choosing_window: bool,
    register: Register,
    config: Config,
    /// Keys that began a mapping.
    held: Vec<Key>,
    event_depth: usize,
    events: usize,
    highlighter: Highlighter,
    styler: Styler,
    message: String,
    area: Rect,
    next_id: usize,
    exit: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        let mut workspace = Self {
            documents: BTreeMap::new(),
            windows: BTreeMap::new(),
            layout: Layout::Window(0),
            focused: 0,
            explorer: None,
            in_explorer: false,
            terminal: None,
            terminal_shown: false,
            in_terminal: false,
            choosing_window: false,
            register: Register::default(),
            config: Config::default(),
            held: Vec::new(),
            event_depth: 0,
            events: 0,
            highlighter: Highlighter::default(),
            styler: Styler::default(),
            message: String::new(),
            area: Rect::default(),
            next_id: 1,
            exit: false,
        };
        workspace.reset();
        workspace
    }
}

impl Workspace {
    pub fn new(config: Config) -> Self {
        let mut workspace = Self::default();
        workspace.use_config(config);
        workspace
    }

    pub fn key(&mut self, request: &KeyRequest) -> EditorView {
        self.begin(request.size);
        let leaves = request.code == KeyCode::Text && request.ctrl && request.text == "t";
        if self.in_terminal && !leaves {
            self.message.clear();
            let size = self.terminal_size();
            if let Some(terminal) = &mut self.terminal {
                terminal.key(KeyRequest {
                    size,
                    ..request.clone()
                });
            }
            return self.answer(request.trace_id);
        }
        for key in keys(request) {
            self.message.clear();
            self.press(key);
        }
        self.answer(request.trace_id)
    }

    pub fn view(&mut self, request: &ViewRequest) -> EditorView {
        self.begin(request.size);
        if request.close {
            self.close_all(false);
        }
        self.answer(request.trace_id)
    }

    pub fn open(&mut self, request: &OpenRequest) -> EditorView {
        self.begin(request.size);
        let path = Path::new(&request.path);
        if path.is_dir() {
            self.show_explorer(path);
        } else {
            self.open_path(path);
        }
        self.answer(request.trace_id)
    }

    // Input

    /// Applies mappings. Keys that began one are used as typed when it does not complete.
    fn press(&mut self, key: Key) {
        let editor = &self.tab().editor;
        let mode = editor.mode();
        let elsewhere = self.choosing_window || self.in_explorer || self.in_terminal;
        if elsewhere || editor.is_mid_command() {
            return self.press_unmapped(key);
        }
        self.held.push(key);
        match self.config.lookup(mode, &self.held) {
            Lookup::Partial => {}
            Lookup::Found(Action::Keys(keys)) => {
                self.held.clear();
                for key in keys {
                    self.press_unmapped(key);
                }
            }
            Lookup::Found(Action::Call(function)) => {
                self.held.clear();
                self.config.call(&function);
                self.apply_outputs();
            }
            Lookup::None => {
                let keys = std::mem::take(&mut self.held);
                self.press_unmapped(keys[0]);
                for &key in &keys[1..] {
                    self.press(key);
                }
            }
        }
    }

    fn press_unmapped(&mut self, key: Key) {
        if std::mem::take(&mut self.choosing_window) {
            self.choose_window(key);
            return;
        }
        let mode = self.tab().editor.mode();
        let normal = self.in_explorer || mode == Mode::Normal;
        match key {
            Key::Ctrl('w') if normal => self.choosing_window = true,
            Key::Ctrl('e') if normal => self.toggle_explorer(),
            Key::Ctrl('t') if self.in_terminal => self.in_terminal = false,
            Key::Ctrl('t') if normal => self.enter_terminal(),
            _ if self.in_explorer => self.explorer_key(key),
            _ => {
                let effect = self.edit(|editor, register| editor.handle(key, register));
                self.finish(mode, effect);
            }
        }
    }

    /// Does what an editor asked for and reports a mode change.
    fn finish(&mut self, before: Mode, effect: Effect) {
        self.run(effect);
        let tab = self.tab();
        let (after, buffer) = (tab.editor.mode(), Some(tab.document));
        if before != after {
            self.raise(Raised {
                event: Event::ModeChanged,
                buffer,
                path: None,
                modes: Some((before, after)),
            });
        }
    }

    fn run(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Open(path) => {
                self.open_path(&path);
            }
            Effect::Reload => self.reload(),
            Effect::Close { force } => self.close_tab(force),
            Effect::CloseAll { force } => self.close_all(force),
            Effect::Save {
                path,
                force,
                then_close,
            } => match self.save(path.as_deref(), force) {
                Ok(()) if then_close => self.close_tab(false),
                Ok(()) => {
                    let id = self.tab().document;
                    let path = self.documents.get(&id).and_then(Document::path);
                    let path = path.map(|path| path.display().to_string());
                    let message = format!("saved {}", path.unwrap_or_default());
                    self.edit(|editor, _| editor.set_message(message));
                }
                Err(problem) => self.report(&format!("not saved: {problem}")),
            },
            Effect::SaveAll => self.save_all(),
            Effect::ReloadConfig => {
                if self.may_continue() {
                    self.use_config(self.config.reload());
                }
            }
            Effect::Terminal if self.terminal_shown => {
                self.terminal_shown = false;
                self.in_terminal = false;
            }
            Effect::Terminal => self.enter_terminal(),
            Effect::Split { vertical, path } => self.split(vertical, path.as_deref()),
            Effect::Tab(step) => {
                let window = self.window_mut();
                let count = window.tabs.len() as isize;
                window.active = (window.active as isize + step).rem_euclid(count) as usize;
            }
        }
    }

    fn choose_window(&mut self, key: Key) {
        let direction = match key {
            Key::Char('h') | Key::Left => Direction::Left,
            Key::Char('j') | Key::Down => Direction::Down,
            Key::Char('k') | Key::Up => Direction::Up,
            Key::Char('l') | Key::Right => Direction::Right,
            Key::Char('w') | Key::Ctrl('w') => {
                let placed = self.place();
                let at = placed.iter().position(|(id, _)| *id == self.focused);
                self.focused = placed[at.map_or(0, |at| (at + 1) % placed.len())].0;
                self.in_explorer = false;
                return;
            }
            Key::Escape => return,
            _ => {
                self.message = "Unsupported: Ctrl-W with that key".to_owned();
                return;
            }
        };
        if self.in_explorer {
            self.in_explorer = direction != Direction::Right;
        } else if let Some(window) = neighbour(&self.place(), self.focused, direction) {
            self.focused = window;
        } else if direction == Direction::Left && self.explorer.is_some() {
            self.in_explorer = true;
        } else if direction == Direction::Down && self.terminal_shown {
            self.enter_terminal();
        }
    }

    // Configuration

    fn use_config(&mut self, config: Config) {
        self.config = config;
        self.held.clear();
        self.apply_outputs();
        self.raise(Raised {
            event: Event::ConfigLoaded,
            buffer: None,
            path: None,
            modes: None,
        });
    }

    /// Adds to the message, so one problem does not hide another.
    fn report(&mut self, message: &str) {
        if !self.message.is_empty() {
            self.message.push_str("; ");
        }
        self.message.push_str(message);
    }

    /// Counts work that configuration started, and reports once when there is too much.
    fn may_continue(&mut self) -> bool {
        self.events += 1;
        let allowed = self.event_depth < MAX_EVENT_DEPTH && self.events <= MAX_EVENTS;
        if !allowed && self.events <= MAX_EVENTS {
            self.events = MAX_EVENTS;
            self.report("autocmds raise each other without end; the rest are dropped");
        }
        allowed
    }

    /// Runs the handlers of an event, then what they asked for. Returns why a save must stop.
    fn raise(&mut self, raised: Raised) -> Option<String> {
        if !self.config.handles(raised.event) || !self.may_continue() {
            return None;
        }
        let canceled = self.config.raise(&raised);
        self.apply_outputs();
        canceled
    }

    fn apply_outputs(&mut self) {
        self.event_depth += 1;
        for output in self.config.take_outputs() {
            match output {
                Output::Message(message) => self.report(&message),
                Output::Command(line) => {
                    let before = self.tab().editor.mode();
                    let effect = self.edit(|editor, _| editor.run_command(&line));
                    self.finish(before, effect);
                }
            }
        }
        self.event_depth -= 1;
    }

    fn raise_for(&mut self, event: Event, id: DocumentId, path: Option<PathBuf>) -> Option<String> {
        self.raise(Raised {
            event,
            buffer: Some(id),
            path,
            modes: None,
        })
    }

    fn raise_open(&mut self, id: DocumentId) {
        let path = self.documents.get(&id).and_then(Document::path);
        let path = path.map(Path::to_owned);
        self.raise_for(Event::BufOpen, id, path);
    }

    // Documents and windows

    fn new_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Goes back to one window with an empty document.
    fn reset(&mut self) {
        let (document, window) = (self.new_id(), self.new_id());
        self.documents.insert(document, Document::default());
        let tab = Tab {
            document,
            editor: Editor::default(),
        };
        self.windows = BTreeMap::from([(
            window,
            Window {
                tabs: vec![tab],
                active: 0,
            },
        )]);
        self.layout = Layout::Window(window);
        self.focused = window;
    }

    // `focused` always names a window: `reset` and `split` create it, and `close_tab` moves it.
    fn window(&self) -> &Window {
        &self.windows[&self.focused]
    }

    fn window_mut(&mut self) -> &mut Window {
        self.windows.entry(self.focused).or_default()
    }

    fn tab(&self) -> &Tab {
        let window = self.window();
        &window.tabs[window.active]
    }

    /// Runs `act` on the focused editor with its document in place.
    fn edit<T>(&mut self, act: impl FnOnce(&mut Editor, &mut Register) -> T) -> T {
        let mut register = std::mem::take(&mut self.register);
        let id = self.focused;
        let result = self.edit_window(id, |editor| act(editor, &mut register));
        self.register = register;
        result
    }

    fn edit_window<T>(&mut self, id: WindowId, act: impl FnOnce(&mut Editor) -> T) -> T {
        let options = self.config.options();
        let window = self.windows.entry(id).or_default();
        let tab = &mut window.tabs[window.active];
        let document = self.documents.entry(tab.document).or_default();
        tab.editor.options = options;
        tab.editor.with_document(document, act)
    }

    /// Finds or reads a file, and tells whether it was read. Failures become the message.
    fn load(&mut self, path: &Path) -> Option<(DocumentId, bool)> {
        let absolute = std::path::absolute(path).ok();
        let open = self
            .documents
            .iter()
            .find(|(_, document)| absolute.is_some() && document.path() == absolute.as_deref());
        if let Some((&id, _)) = open {
            return Some((id, false));
        }
        match Document::open(path) {
            Ok(document) => {
                let id = self.new_id();
                self.documents.insert(id, document);
                Some((id, true))
            }
            Err(error) => {
                self.report(&error.to_string());
                None
            }
        }
    }

    fn open_path(&mut self, path: &Path) -> bool {
        let Some((document, is_new)) = self.load(path) else {
            return false;
        };
        self.in_explorer = false;
        let window = self.window_mut();
        if let Some(at) = window.tabs.iter().position(|t| t.document == document) {
            window.active = at;
            return true;
        }
        let tab = Tab {
            document,
            editor: Editor::default(),
        };
        let active = window.active;
        let current = window.tabs[active].document;
        if self.is_untouched(current) {
            // An untouched empty document gives its tab to the first file.
            self.window_mut().tabs[active] = tab;
            self.drop_unused(current);
        } else {
            let window = self.window_mut();
            window.tabs.insert(active + 1, tab);
            window.active += 1;
        }
        if is_new {
            self.raise_open(document);
        }
        true
    }

    fn is_untouched(&self, id: DocumentId) -> bool {
        self.documents.get(&id).is_some_and(|document| {
            document.path().is_none() && !document.is_dirty() && document.buffer().len_chars() == 0
        })
    }

    fn uses(&self, document: DocumentId) -> usize {
        self.windows
            .values()
            .flat_map(|window| &window.tabs)
            .filter(|tab| tab.document == document)
            .count()
    }

    fn drop_unused(&mut self, document: DocumentId) {
        if self.uses(document) == 0 {
            let closed = self.documents.remove(&document);
            self.highlighter.forget(document);
            let path = closed.and_then(|closed| closed.path().map(Path::to_owned));
            self.raise_for(Event::BufClose, document, path);
        }
    }

    /// Discards changes and reads the file again.
    fn reload(&mut self) {
        let id = self.tab().document;
        let path = self.documents.get(&id).and_then(Document::path);
        let Some(path) = path.map(Path::to_owned) else {
            self.message = "no file to reload".to_owned();
            return;
        };
        match Document::open(&path) {
            Ok(document) => {
                // A new id, because the new document counts its versions from zero again.
                let new = self.new_id();
                self.documents.insert(new, document);
                for tab in self.windows.values_mut().flat_map(|w| &mut w.tabs) {
                    if tab.document == id {
                        tab.document = new;
                    }
                }
                self.drop_unused(id);
                self.raise_open(new);
            }
            Err(error) => self.message = error.to_string(),
        }
    }

    fn split(&mut self, vertical: bool, path: Option<&Path>) {
        let here = self.place().into_iter().find(|(id, _)| *id == self.focused);
        let fits = here.is_some_and(|(_, rect)| {
            if vertical {
                rect.columns > MIN_COLUMNS * 2
            } else {
                rect.rows >= MIN_ROWS * 2
            }
        });
        if !fits {
            self.message = "no room for another window".to_owned();
            return;
        }
        let (document, is_new) = match path {
            Some(path) => match self.load(path) {
                Some(loaded) => loaded,
                None => return,
            },
            None => (self.tab().document, false),
        };
        let editor = if document == self.tab().document {
            self.tab().editor.same_place()
        } else {
            Editor::default()
        };
        let window = self.new_id();
        self.windows.insert(
            window,
            Window {
                tabs: vec![Tab { document, editor }],
                active: 0,
            },
        );
        self.layout.split(self.focused, window, vertical);
        self.focused = window;
        if is_new {
            self.raise_open(document);
        }
    }

    fn close_tab(&mut self, force: bool) {
        let document = self.tab().document;
        let dirty = self
            .documents
            .get(&document)
            .is_some_and(Document::is_dirty);
        if dirty && !force && self.uses(document) == 1 {
            self.message = "unsaved changes; :w saves, :q! discards".to_owned();
            return;
        }
        let window = self.window_mut();
        window.tabs.remove(window.active);
        window.active = window.active.min(window.tabs.len().saturating_sub(1));
        if window.tabs.is_empty() {
            let closed = self.focused;
            self.windows.remove(&closed);
            // The window before the closed one takes the focus.
            let placed = self.place();
            let at = placed.iter().position(|(id, _)| *id == closed).unwrap_or(0);
            let next = placed
                .get(if at > 0 { at - 1 } else { 1 })
                .map(|(id, _)| *id);
            let layout = std::mem::replace(&mut self.layout, Layout::Window(closed));
            match (layout.without(closed), next) {
                (Some(layout), Some(next)) => {
                    self.layout = layout;
                    self.focused = next;
                }
                _ => {
                    self.reset();
                    self.exit = true;
                }
            }
        }
        self.drop_unused(document);
    }

    fn close_all(&mut self, force: bool) {
        let dirty = self.documents.values().find(|d| d.is_dirty());
        match dirty {
            Some(document) if !force => {
                self.message = format!(
                    "unsaved changes in {}; :wa saves, :qa! discards",
                    title(document)
                );
            }
            _ => {
                self.exit = true;
                let open: Vec<_> = self
                    .documents
                    .iter()
                    .map(|(id, document)| (*id, document.path().map(Path::to_owned)))
                    .collect();
                for (id, path) in open {
                    self.raise_for(Event::BufClose, id, path);
                }
            }
        }
    }

    /// Saves the focused document with its events.
    fn save(&mut self, path: Option<&Path>, force: bool) -> Result<(), String> {
        let id = self.tab().document;
        let own = self.documents.get(&id).and_then(Document::path);
        let target = path.or(own).map(Path::to_owned);
        if target.is_some() {
            let canceled = self.raise_for(Event::BufWritePre, id, target.clone());
            if let Some(reason) = canceled {
                return Err(reason);
            }
            if self.tab().document != id {
                return Err("a BufWritePre handler left the file".to_owned());
            }
        }
        self.edit(|editor, _| editor.save(path, force))
            .map_err(|error| error.to_string())?;
        self.raise_for(Event::BufWritePost, id, target);
        Ok(())
    }

    fn save_all(&mut self) {
        let (mut saved, mut failures) = (0, Vec::new());
        let (focused, in_explorer) = (self.focused, self.in_explorer);
        let dirty: Vec<DocumentId> = self
            .documents
            .iter()
            .filter(|(_, document)| document.is_dirty())
            .map(|(id, _)| *id)
            .collect();
        for id in dirty {
            // Handlers act on the focused file, so show each one while it is saved.
            let shown = self.windows.iter().find_map(|(window, content)| {
                let tab = content.tabs.iter().position(|tab| tab.document == id)?;
                Some((*window, tab, content.active))
            });
            let Some((window, tab, active)) = shown else {
                continue;
            };
            self.focused = window;
            self.window_mut().active = tab;
            match self.save(None, false) {
                Ok(()) => saved += 1,
                Err(problem) => {
                    let name = self.documents.get(&id).map(title).unwrap_or_default();
                    failures.push(format!("{name}: {problem}"));
                }
            }
            if let Some(content) = self.windows.get_mut(&window) {
                content.active = active.min(content.tabs.len() - 1);
            }
        }
        if self.windows.contains_key(&focused) {
            self.focused = focused;
        }
        self.in_explorer = in_explorer;
        if failures.is_empty() {
            self.report(&format!("saved {saved} files"));
        } else {
            self.report(&format!("not saved: {}", failures.join("; ")));
        }
    }

    // Explorer

    fn show_explorer(&mut self, root: &Path) {
        match Explorer::new(root) {
            Ok(explorer) => {
                self.explorer = Some(explorer);
                self.in_explorer = true;
            }
            Err(error) => self.message = format!("{}: {error}", root.display()),
        }
    }

    fn toggle_explorer(&mut self) {
        if self.in_explorer {
            self.explorer = None;
            self.in_explorer = false;
        } else if self.explorer.is_some() {
            self.in_explorer = true;
        } else {
            self.show_explorer(&PathBuf::from("."));
        }
    }

    fn explorer_key(&mut self, key: Key) {
        let choice = match self.explorer.as_mut() {
            Some(explorer) => explorer.handle(key),
            None => Choice::Leave,
        };
        match choice {
            Choice::None => {}
            Choice::Open(path) => {
                self.open_path(&path);
            }
            Choice::Leave => self.in_explorer = false,
            Choice::Report(problem) => self.message = problem,
        }
    }

    fn enter_terminal(&mut self) {
        self.terminal.get_or_insert_with(Terminal::start);
        self.terminal_shown = true;
        self.in_terminal = true;
        self.in_explorer = false;
    }

    // Presentation

    fn begin(&mut self, size: ViewSize) {
        self.events = 0;
        self.area = Rect {
            row: 0,
            column: 0,
            rows: size.rows.clamp(1, MAX_ROWS).into(),
            columns: size.columns.clamp(1, MAX_COLUMNS).into(),
        };
    }

    /// The explorer's width, which never takes more than half the screen.
    fn explorer_columns(&self) -> usize {
        if self.explorer.is_some() {
            EXPLORER_COLUMNS.min(self.area.columns / 2)
        } else {
            0
        }
    }

    /// Everything beside the explorer.
    fn work_area(&self) -> Rect {
        let taken = match self.explorer_columns() {
            0 => 0,
            columns => columns + 1,
        };
        Rect {
            column: taken,
            columns: self.area.columns.saturating_sub(taken),
            ..self.area
        }
    }

    /// The terminal's rows with its header: a third of the screen, or none when that is too small.
    fn terminal_rows(&self) -> usize {
        let rows = (self.area.rows / 3).max(4).min(self.area.rows / 2);
        if self.terminal_shown && rows > 1 {
            rows
        } else {
            0
        }
    }

    fn terminal_size(&self) -> ViewSize {
        ViewSize {
            rows: cells(self.terminal_rows().saturating_sub(1).max(1)),
            columns: cells(self.work_area().columns.max(1)),
        }
    }

    fn place(&self) -> Vec<(WindowId, Rect)> {
        let area = self.work_area();
        self.layout.place(Rect {
            rows: area.rows - self.terminal_rows(),
            ..area
        })
    }

    /// Draws the terminal and returns how soon it is worth asking again.
    fn view_terminal(&mut self, trace_id: u64) -> Option<(Pane, u16)> {
        let (rows, size, area) = (self.terminal_rows(), self.terminal_size(), self.work_area());
        let terminal = self.terminal.as_mut().filter(|_| rows > 0)?;
        let rect = Rect {
            row: area.rows - rows,
            rows,
            ..area
        };
        match terminal.screen(trace_id, size) {
            Screen::Starting => Some((pane(rect, &["terminal".to_owned()], 0), REFRESH_MS)),
            Screen::Shown(mut view) => {
                let title = if view.title.is_empty() {
                    "terminal".to_owned()
                } else {
                    view.title
                };
                let screen = view.panes.pop().unwrap_or_default();
                let shown = Pane {
                    lines: screen.lines,
                    colors: screen.colors,
                    cursors: if self.in_terminal {
                        screen.cursors
                    } else {
                        Vec::new()
                    },
                    ..pane(rect, &[title], 0)
                };
                Some((shown, view.refresh_ms))
            }
            Screen::Ended(reason) => {
                self.terminal = None;
                self.terminal_shown = false;
                self.in_terminal = false;
                self.report(&reason);
                None
            }
        }
    }

    /// Asks for the current colors of a window's document and waits briefly for them.
    fn highlight(&mut self, window: WindowId) -> bool {
        let Some(window) = self.windows.get(&window) else {
            return false;
        };
        let id = window.tabs[window.active].document;
        let Some(document) = self.documents.get(&id) else {
            return false;
        };
        let buffer = document.buffer();
        match document.path().and_then(Language::of) {
            Some(language) if buffer.len_bytes() <= nvide_syntax::MAX_BYTES => {
                self.highlighter
                    .request(id, buffer.version(), language, || buffer.text());
                self.highlighter.wait(id, HIGHLIGHT_PATIENCE);
                self.highlighter.is_pending(id)
            }
            _ => {
                self.highlighter.forget(id);
                false
            }
        }
    }

    fn view_window(&mut self, id: WindowId, rect: Rect) -> Visible {
        let options = self.config.options();
        let window = self.windows.entry(id).or_default();
        let tab = &mut window.tabs[window.active];
        let document = self.documents.entry(tab.document).or_default();
        let syntax = self.highlighter.wait(tab.document, Duration::ZERO);
        let styler = &mut self.styler;
        tab.editor.options = options;
        tab.editor.with_document(document, |editor| {
            editor.view(rect.rows - 1, rect.columns, |bytes| match syntax {
                Some(syntax) => styler
                    .styles(syntax, bytes)
                    .into_iter()
                    .map(|(range, style)| (range, wire_style(style)))
                    .collect(),
                None => Vec::new(),
            })
        })
    }

    fn answer(&mut self, trace_id: u64) -> EditorView {
        let mut panes = Vec::new();
        // First, because a terminal that ended gives its rows back.
        let terminal = self.view_terminal(trace_id);
        let mut refresh_ms = terminal.as_ref().map_or(0, |(_, refresh_ms)| *refresh_ms);
        let explorer_columns = self.explorer_columns();
        if let Some(explorer) = self.explorer.as_mut().filter(|_| explorer_columns > 0) {
            let rect = Rect {
                columns: explorer_columns,
                ..self.area
            };
            let visible = explorer.view(rect.rows - 1, rect.columns, self.in_explorer);
            panes.push(Pane {
                cursors: visible.cursors,
                selections: visible.selections,
                lines: visible.lines,
                ..pane(rect, &[explorer.title()], 0)
            });
        }
        for (id, rect) in self.place() {
            // A window squeezed to nothing keeps its state and shows again when there is room.
            if rect.columns == 0 || rect.rows == 0 {
                continue;
            }
            let focused = id == self.focused && !self.in_explorer && !self.in_terminal;
            if self.highlight(id) {
                refresh_ms = REFRESH_MS;
            }
            let visible = self.view_window(id, rect);
            let Some(window) = self.windows.get(&id) else {
                continue;
            };
            let titles: Vec<String> = window
                .tabs
                .iter()
                .filter_map(|tab| self.documents.get(&tab.document))
                .map(|document| {
                    let mark = if document.is_dirty() { " +" } else { "" };
                    format!("{}{mark}", title(document))
                })
                .collect();
            let mut shown = pane(rect, &titles, window.active);
            if rect.rows > 1 {
                shown.lines = visible.lines;
                shown.selections = visible.selections;
                shown.styles = visible.styles;
                if focused {
                    shown.cursors = visible.cursors;
                }
            }
            panes.push(shown);
        }
        panes.extend(terminal.map(|(pane, _)| pane));
        let (line, column) = self.edit(|editor, _| editor.position());
        let tab = self.tab();
        let document = self.documents.get(&tab.document);
        let message = if self.message.is_empty() {
            tab.editor.message()
        } else {
            &self.message
        };
        EditorView {
            trace_id,
            version: document.map_or(0, |document| document.buffer().version()),
            panes,
            mode: if self.in_terminal {
                Mode::Terminal
            } else {
                tab.editor.mode()
            },
            title: document.map(title).unwrap_or_default(),
            dirty: document.is_some_and(Document::is_dirty),
            message: message.to_owned(),
            command_line: tab.editor.command_line().to_owned(),
            line: line as u64,
            column: column as u64,
            exit: self.exit,
            refresh_ms,
        }
    }
}

fn wire_style(style: nvide_syntax::Style) -> Style {
    match style {
        nvide_syntax::Style::Attribute => Style::Attribute,
        nvide_syntax::Style::Comment => Style::Comment,
        nvide_syntax::Style::Constant => Style::Constant,
        nvide_syntax::Style::Function => Style::Function,
        nvide_syntax::Style::Keyword => Style::Keyword,
        nvide_syntax::Style::Property => Style::Property,
        nvide_syntax::Style::String => Style::String,
        nvide_syntax::Style::Type => Style::Type,
    }
}

fn title(document: &Document) -> String {
    document.path().map_or_else(
        || "Untitled".to_owned(),
        |path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            name.to_string_lossy().into_owned()
        },
    )
}

fn cells(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

/// A pane with its header. The header scrolls so the active title is visible.
fn pane(rect: Rect, titles: &[String], active: usize) -> Pane {
    let mut header = String::new();
    let mut range = 0..0;
    for (index, title) in titles.iter().enumerate() {
        let start = header.chars().count();
        header.extend(format!(" {title} ").chars().map(|c| {
            if c.is_control() {
                '\u{fffd}'
            } else {
                c
            }
        }));
        if index == active {
            range = start..header.chars().count();
        }
    }
    let hidden = range.end.saturating_sub(rect.columns).min(range.start);
    Pane {
        row: cells(rect.row),
        column: cells(rect.column),
        rows: cells(rect.rows),
        columns: cells(rect.columns),
        header: header.chars().skip(hidden).take(rect.columns).collect(),
        active_tab: Span {
            row: 0,
            start: cells(range.start - hidden),
            end: cells((range.end - hidden).min(rect.columns)),
        },
        ..Pane::default()
    }
}

fn keys(request: &KeyRequest) -> Vec<Key> {
    vec![match request.code {
        KeyCode::Text => {
            let key = if request.ctrl { Key::Ctrl } else { Key::Char };
            return request.text.chars().map(key).collect();
        }
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Escape => Key::Escape,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SIZE: ViewSize = ViewSize {
        rows: 10,
        columns: 81,
    };

    fn send(workspace: &mut Workspace, code: KeyCode, text: &str, ctrl: bool) -> EditorView {
        workspace.key(&KeyRequest {
            trace_id: 1,
            size: SIZE,
            code,
            text: text.to_owned(),
            ctrl,
        })
    }

    fn press(workspace: &mut Workspace, code: KeyCode, text: &str) -> EditorView {
        send(workspace, code, text, false)
    }

    fn command(workspace: &mut Workspace, line: &str) -> EditorView {
        press(workspace, KeyCode::Text, line);
        press(workspace, KeyCode::Enter, "")
    }

    fn choose(workspace: &mut Workspace, key: &str) -> EditorView {
        send(workspace, KeyCode::Text, "w", true);
        press(workspace, KeyCode::Text, key)
    }

    fn close_window(workspace: &mut Workspace) -> EditorView {
        workspace.view(&ViewRequest {
            trace_id: 8,
            size: SIZE,
            close: true,
        })
    }

    fn directory(name: &str) -> std::io::Result<PathBuf> {
        let path = std::env::temp_dir().join(format!("nvide-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    #[test]
    fn a_file_is_edited_saved_reloaded_and_closed() -> TestResult {
        let directory = directory("workspace-file")?;
        let path = directory.join("a.txt");
        std::fs::write(&path, "one\n")?;
        let mut workspace = Workspace::default();
        let view = workspace.open(&OpenRequest {
            trace_id: 7,
            size: SIZE,
            path: path.display().to_string(),
        });
        assert_eq!((view.trace_id, view.dirty), (7, false));
        assert_eq!(view.panes.len(), 1);
        assert_eq!(view.panes[0].lines, ["one", ""]);
        assert_eq!(view.panes[0].header, " a.txt ");

        let view = press(&mut workspace, KeyCode::Text, "ix");
        assert!(view.dirty);
        press(&mut workspace, KeyCode::Escape, "");
        for view in [close_window(&mut workspace), command(&mut workspace, ":q")] {
            assert!(!view.exit && view.message.starts_with("unsaved changes"));
        }

        std::fs::write(&path, "theirs\n")?;
        let view = command(&mut workspace, ":w");
        assert!(view.dirty && view.message.contains("changed on disk"));
        let view = command(&mut workspace, ":e!");
        assert_eq!(
            (view.panes[0].lines[0].as_str(), view.dirty),
            ("theirs", false)
        );

        press(&mut workspace, KeyCode::Text, "x");
        let view = command(&mut workspace, ":wq");
        assert!(view.exit);
        assert_eq!(std::fs::read_to_string(&path)?, "heirs\n");
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn colors_follow_edits_reloads_and_file_names() -> TestResult {
        let directory = directory("workspace-colors")?;
        let path = directory.join("a.rs");
        std::fs::write(&path, "fn a() {}\n")?;
        let mut workspace = Workspace::default();
        command(&mut workspace, &format!(":e {}", path.display()));
        // Parsing may outlast one answer on a busy machine, which is what `refresh_ms` is for.
        let settled = |workspace: &mut Workspace| loop {
            let view = workspace.view(&ViewRequest {
                trace_id: 1,
                size: SIZE,
                close: false,
            });
            if view.refresh_ms == 0 {
                break view;
            }
        };
        let keyword = |start| {
            let span = Span {
                row: 0,
                start,
                end: start + 2,
            };
            (span, Style::Keyword)
        };
        assert_eq!(settled(&mut workspace).panes[0].styles[0], keyword(0));
        press(&mut workspace, KeyCode::Text, "i  ");
        press(&mut workspace, KeyCode::Escape, "");
        assert_eq!(settled(&mut workspace).panes[0].styles[0], keyword(2));
        std::fs::write(&path, " fn a() {}\n")?;
        command(&mut workspace, ":e!");
        assert_eq!(settled(&mut workspace).panes[0].styles[0], keyword(1));
        let text = directory.join("a.txt");
        command(&mut workspace, &format!(":w {}", text.display()));
        assert!(settled(&mut workspace).panes[0].styles.is_empty());
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn configuration_maps_keys_and_reacts_to_events() -> TestResult {
        let directory = directory("workspace-config")?;
        std::fs::write(
            directory.join("init.lua"),
            "nvide.opt.tabstop = 2
             nvide.keymap.set('n', '<leader>s', ':w<CR>')
             nvide.keymap.set('i', 'jk', '<Esc>')
             nvide.keymap.set('n', 'Q', function() nvide.cmd('vs') end)
             nvide.autocmd('BufOpen', function(e) nvide.cmd('s/one/two/') end, { pattern = 'a.*' })
             nvide.autocmd('BufWritePre', function(e) nvide.cmd('%s/x/y/g') end)
             nvide.autocmd('BufWritePre', function(e) return false, 'locked' end, { pattern = 'b' })
             nvide.autocmd('BufWritePost', function(e) print('wrote') end)
             nvide.autocmd('ModeChanged', function(e)
               if e.to == 'visual' then print(e.from, e.to) end
             end)",
        )?;
        let path = directory.join("a.txt");
        std::fs::write(&path, "one\n")?;
        let mut workspace = Workspace::new(Config::load(Some(directory.clone())));
        // The handler's command runs in the opened file.
        let view = command(&mut workspace, &format!(":e {}", path.display()));
        assert_eq!((view.panes[0].lines[0].as_str(), view.dirty), ("two", true));

        press(&mut workspace, KeyCode::Text, "ix");
        press(&mut workspace, KeyCode::Tab, "");
        let view = press(&mut workspace, KeyCode::Text, "j");
        assert_eq!(
            view.panes[0].lines[0], "x two",
            "the key waits for a mapping"
        );
        let view = press(&mut workspace, KeyCode::Text, "ajk");
        assert_eq!(
            (view.panes[0].lines[0].as_str(), view.mode),
            ("x jatwo", Mode::Normal)
        );

        let view = press(&mut workspace, KeyCode::Text, " s");
        assert_eq!((view.message.as_str(), view.dirty), ("wrote", false));
        assert_eq!(std::fs::read_to_string(&path)?, "y jatwo\n");
        assert_eq!(
            press(&mut workspace, KeyCode::Text, "v").message,
            "normal visual"
        );
        press(&mut workspace, KeyCode::Escape, "");
        // A mapping does not take the key an operator waits for.
        assert_eq!(press(&mut workspace, KeyCode::Text, "dQ").panes.len(), 1);
        assert_eq!(press(&mut workspace, KeyCode::Text, "Q").panes.len(), 2);

        command(
            &mut workspace,
            &format!(":e {}", directory.join("b").display()),
        );
        press(&mut workspace, KeyCode::Text, "ixjk");
        for line in [":w", ":wa"] {
            let view = command(&mut workspace, line);
            assert!(
                view.dirty && view.message.ends_with("locked"),
                "{}",
                view.message
            );
        }
        assert!(!directory.join("b").exists());

        std::fs::write(directory.join("init.lua"), "nvide.opt.number = true")?;
        let view = command(&mut workspace, ":reload");
        assert_eq!(view.panes[1].lines, ["1 y"]);
        assert!(!command(&mut workspace, ":w").dirty);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn handlers_that_raise_each_other_stop() -> TestResult {
        let directory = directory("workspace-loop")?;
        std::fs::write(
            directory.join("init.lua"),
            "nvide.autocmd('BufWritePost', function() nvide.cmd('w') nvide.cmd('w') end)
             nvide.autocmd('ConfigLoaded', function() nvide.cmd('reload') end)",
        )?;
        let mut workspace = Workspace::new(Config::load(Some(directory.clone())));
        let path = directory.join("a");
        let view = command(&mut workspace, &format!(":w {}", path.display()));
        assert_eq!(view.message.matches("without end").count(), 1);
        assert!(path.exists() && !view.exit);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn a_failed_open_keeps_the_current_document() {
        let mut workspace = Workspace::default();
        let view = command(&mut workspace, ":e .");
        assert!(view.message.contains("not a regular file"));
        assert_eq!(view.title, "Untitled");
        assert!(!view.exit);
        let view = command(&mut workspace, ":wq");
        assert_eq!(view.message, "not saved: no file name; use :w path");
        assert!(!view.exit);
        assert!(close_window(&mut workspace).exit);
    }

    #[test]
    fn tabs_open_switch_and_close() -> TestResult {
        let directory = directory("workspace-tabs")?;
        let open = |name: &str| format!(":e {}", directory.join(name).display());
        let mut workspace = Workspace::default();
        command(&mut workspace, &open("a"));
        let view = command(&mut workspace, &open("b"));
        assert_eq!(view.panes[0].header, " a  b ");
        assert_eq!(
            (view.panes[0].active_tab.start, view.panes[0].active_tab.end),
            (3, 6)
        );
        assert_eq!(press(&mut workspace, KeyCode::Text, "gt").title, "a");
        assert_eq!(press(&mut workspace, KeyCode::Text, "gT").title, "b");
        let view = command(&mut workspace, &open("a"));
        assert_eq!(
            (view.title.as_str(), view.panes[0].header.as_str()),
            ("a", " a  b ")
        );

        // The other tab's changes stop the window from closing, but not this tab.
        press(&mut workspace, KeyCode::Text, "gtix");
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "gt");
        assert!(close_window(&mut workspace).message.contains("in b"));
        let view = command(&mut workspace, ":q");
        assert_eq!((view.title.as_str(), view.exit), ("b", false));
        let view = command(&mut workspace, ":wa");
        assert_eq!(
            (view.message.as_str(), view.dirty),
            ("saved 1 files", false)
        );
        assert_eq!(std::fs::read_to_string(directory.join("b"))?, "x");
        assert!(command(&mut workspace, ":q").exit);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn splits_share_text_but_not_cursors() {
        let mut workspace = Workspace::default();
        press(&mut workspace, KeyCode::Text, "ione");
        press(&mut workspace, KeyCode::Escape, "");
        let view = command(&mut workspace, ":vs");
        assert_eq!(view.panes.len(), 2);
        assert_eq!((view.panes[1].column, view.panes[1].columns), (41, 40));
        assert!(view.panes[0].cursors.is_empty() && !view.panes[1].cursors.is_empty());

        press(&mut workspace, KeyCode::Text, "0iab");
        let view = press(&mut workspace, KeyCode::Escape, "");
        assert_eq!(view.panes[0].lines, view.panes[1].lines);
        assert_eq!(view.panes[0].lines, ["abone"]);
        // Undo in the other window works, and its cursor stays inside the shorter text.
        let view = choose(&mut workspace, "h");
        assert_eq!(view.panes[0].cursors[0].start, 2);
        let view = press(&mut workspace, KeyCode::Text, "2u");
        assert_eq!(view.panes[1].lines, [""]);
        choose(&mut workspace, "l");

        // Closing one of two windows on a changed file loses nothing.
        press(&mut workspace, KeyCode::Text, "ix");
        press(&mut workspace, KeyCode::Escape, "");
        let view = command(&mut workspace, ":q");
        assert_eq!((view.panes.len(), view.exit), (1, false));
        assert_eq!(view.panes[0].lines, ["x"]);
        let view = command(&mut workspace, ":q");
        assert!(!view.exit && view.message.starts_with("unsaved"));
        assert!(command(&mut workspace, ":q!").exit);
    }

    #[test]
    fn windows_need_room_and_survive_a_tiny_screen() {
        let mut workspace = Workspace::default();
        for _ in 0..9 {
            command(&mut workspace, ":sp");
        }
        let view = command(&mut workspace, ":sp");
        assert_eq!(view.message, "no room for another window");
        assert!(view.panes.len() > 1);
        assert!(view.panes.iter().all(|pane| pane.rows >= 2));
        let tiny = ViewRequest {
            trace_id: 1,
            size: ViewSize {
                rows: 0,
                columns: 0,
            },
            close: false,
        };
        workspace.view(&tiny);
        send(&mut workspace, KeyCode::Text, "e", true);
        assert!(!workspace.view(&tiny).exit);
        for _ in 0..12 {
            choose(&mut workspace, "w");
        }
        assert!(!press(&mut workspace, KeyCode::Escape, "").panes.is_empty());
    }

    #[test]
    fn the_explorer_opens_files_beside_itself() -> TestResult {
        let directory = directory("workspace-explorer")?;
        std::fs::write(directory.join("a.txt"), "text")?;
        let mut workspace = Workspace::default();
        let view = workspace.open(&OpenRequest {
            trace_id: 1,
            size: SIZE,
            path: directory.display().to_string(),
        });
        assert_eq!(view.panes[0].lines, ["  a.txt"]);
        assert_eq!((view.panes[1].column, view.panes[1].columns), (31, 50));
        assert!(view.panes[1].cursors.is_empty());

        let view = press(&mut workspace, KeyCode::Enter, "");
        assert_eq!(view.panes[1].lines, ["text"]);
        assert!(view.panes[0].selections.is_empty());
        let view = choose(&mut workspace, "h");
        assert_eq!(view.panes[0].selections.len(), 1);
        // Leaving keeps the tree; the toggle key removes it.
        assert_eq!(press(&mut workspace, KeyCode::Escape, "").panes.len(), 2);
        send(&mut workspace, KeyCode::Text, "e", true);
        let view = send(&mut workspace, KeyCode::Text, "e", true);
        assert_eq!(view.panes.len(), 1);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }
}
