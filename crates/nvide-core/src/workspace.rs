//! The open documents, the windows showing them, and the answers to NRPC 1.1 requests.

use crate::{
    completion::{self, Completions},
    config::{Action, Config, Event, Lookup, Output, Raised},
    document::{Document, DocumentError, Fingerprint, STILL_WRITING},
    editor::{Editor, Effect, Key, Register, Visible},
    explorer::{Choice, Explorer},
    git::{self, Git},
    hover::Hover,
    language::{self, News, Servers},
    layout::{neighbour, Direction, Layout, Rect, WindowId},
    palette::{self, Palette},
    places::{self, Places},
    session::{self, Found, Opened, SavedDocument, SavedTab, SavedWindow, Session, Store, Unsaved},
    terminal::{Screen, Terminal},
    trust,
};
use nvide_buffer::{Buffer, Edit};
use nvide_ipc::schema::{
    ColoredSpan, EditorView, FileEdit, GitAction, KeyCode, KeyRequest, Mode, OpenRequest, Pane,
    Place, Question, Severity, Span, Style, ViewRequest, ViewSize,
};
use nvide_search::{Files, Match};
use nvide_syntax::{Highlighter, Language, Styler};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

type DocumentId = usize;
/// What a stored session must agree with before edits can be logged for it: the path, the file
/// content, and whether there is unsaved text.
type Basis = Vec<(DocumentId, Option<PathBuf>, Option<Fingerprint>, bool)>;

/// Bounds one view message well below the NRPC payload limit.
const MAX_ROWS: u16 = 1_000;
const MAX_COLUMNS: u16 = 2_000;
/// How long one answer may wait for highlighting before it goes out without colors.
const HIGHLIGHT_PATIENCE: Duration = Duration::from_millis(8);
/// How long finding the colors of one window may take. Only hostile text needs more.
const STYLE_PATIENCE: Duration = Duration::from_millis(50);
/// How far one request can go through events that raise more events (P1.2).
const MAX_EVENT_DEPTH: usize = 8;
const MAX_EVENTS: usize = 64;
/// How soon a view that waits for something is worth asking for again.
const REFRESH_MS: u16 = 16;
/// The session is stored after this long without a key, or this long after the first unstored one.
const STORE_AFTER_IDLE: Duration = Duration::from_secs(1);
const STORE_AT_LATEST: Duration = Duration::from_secs(10);
/// The status line says this as long as edits are not in the session.
const UNPROTECTED: &str = "changes are not protected";
/// How long the saves of one request may wait for the disk. The UI gives up on a request after five
/// seconds (ADR-0020).
const DISK_PATIENCE: Duration = Duration::from_secs(2);
const WITHDRAWN_LATE: &str = "trust is withdrawn, and the slow disk is still writing that";
/// How soon to ask again whether a slow disk has finished.
const DISK_RECHECK: Duration = Duration::from_secs(1);
/// The session of more unsaved text than this is not written again just because time passed. A log
/// longer than this is replaced by a new session.
const MAX_STORED_BYTES: usize = 16 * 1024 * 1024;
const EXPLORER_COLUMNS: usize = 30;
/// The largest palette, including its header.
const PALETTE_ROWS: usize = 14;
const PALETTE_COLUMNS: usize = 60;
const WORKING: &str = "git is working";
const PROBLEMS: &str = "problems";
const ASKING: &str = "asking the language server";
/// Behind text with a problem, as 0xFFRRGGBB.
const ERROR_COLOR: u32 = 0xff6b_2b36;
const WARNING_COLOR: u32 = 0xff5a_4a1e;
/// The smallest window a split may leave, including its header.
const MIN_ROWS: usize = 3;
const MIN_COLUMNS: usize = 10;

/// Which part of the screen gets the keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Focus {
    /// The window named by `focused`.
    Text,
    Explorer,
    Terminal,
    Places,
}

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
    focus: Focus,
    /// Gets every key while it is open, whatever has the focus.
    palette: Option<Palette>,
    places: Option<Places>,
    /// Whether the list below the text is shown.
    places_shown: bool,
    git: Option<Git>,
    /// The list shows the changed files and not `places`.
    git_listed: bool,
    /// What was opened first: the root of searches and of a new explorer.
    project: PathBuf,
    terminal: Option<Terminal>,
    /// A hidden terminal keeps running.
    terminal_shown: bool,
    language: Option<Servers>,
    /// Asked by a key of this request, until the servers know the text.
    question: Option<(Question, String)>,
    /// Takes the lower part of the screen until the next key.
    hover: Option<Hover>,
    completions: Option<Completions>,
    /// The key that is handled gave up on a question for suggestions.
    completing: bool,
    /// Whether programs may run in the project. `None` until something needs to know.
    trusted: Option<bool>,
    /// A change of trust that is not stored yet.
    trusting: Option<(bool, Receiver<std::io::Result<PathBuf>>)>,
    /// The project that lost its trust in this run, whatever the list says.
    withdrawn: Option<PathBuf>,
    /// Trust was withdrawn while it was still being given, so that follows.
    revoked: bool,
    /// The user was told how to trust the project.
    trust_explained: bool,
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
    /// When this request stops waiting for the disk.
    disk_deadline: Instant,
    disk_patience: Duration,
    /// Documents that were saved late, until their `BufWritePost`.
    saved: Vec<DocumentId>,
    /// Those that were saved again by that event, which must not go on forever.
    quiet: Vec<DocumentId>,
    /// Failures that nobody may have seen, because a command covers the status line. Those of a
    /// save name its document.
    failed: Vec<(Option<DocumentId>, String)>,
    next_id: usize,
    exit: bool,
    /// Where sessions are kept, until the first request tells which one is ours.
    sessions: Option<PathBuf>,
    /// Where the list of trusted directories is kept.
    state: Option<PathBuf>,
    store: Option<Store>,
    /// The session that a busy disk has not opened yet.
    opening: Option<Receiver<io::Result<Opened>>>,
    /// The basis of the stored session. Empty when changes are not protected.
    stored: Basis,
    /// The session of a single file is only for recovery, so a normal exit removes it.
    keep_session: bool,
    /// When the first and the last key came that the stored session does not know.
    unstored: Option<(Instant, Instant)>,
    /// When text last changed, until it is autosaved, and what it was compared with.
    unsaved_since: Option<Instant>,
    edits: u64,
}

impl Default for Workspace {
    fn default() -> Self {
        let mut workspace = Self {
            documents: BTreeMap::new(),
            windows: BTreeMap::new(),
            layout: Layout::Window(0),
            focused: 0,
            explorer: None,
            focus: Focus::Text,
            palette: None,
            places: None,
            places_shown: false,
            git: None,
            git_listed: false,
            project: PathBuf::from("."),
            terminal: None,
            terminal_shown: false,
            language: None,
            question: None,
            hover: None,
            completions: None,
            completing: false,
            trusted: None,
            trusting: None,
            withdrawn: None,
            revoked: false,
            trust_explained: false,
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
            disk_deadline: Instant::now(),
            // Tests that are not about a slow disk must not depend on a fast one.
            disk_patience: DISK_PATIENCE * if cfg!(test) { 15 } else { 1 },
            saved: Vec::new(),
            quiet: Vec::new(),
            failed: Vec::new(),
            next_id: 1,
            exit: false,
            sessions: None,
            state: None,
            store: None,
            opening: None,
            stored: Basis::new(),
            keep_session: false,
            unstored: None,
            unsaved_since: None,
            edits: 0,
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

    /// Restores and stores sessions in `directory`.
    pub fn with_sessions(mut self, directory: Option<PathBuf>) -> Self {
        self.state = directory.clone();
        self.sessions = directory;
        self
    }

    pub fn key(&mut self, request: &KeyRequest) -> EditorView {
        self.begin(request.size);
        self.start_session(None);
        if self.palette.is_some() {
            return self.press_all(request);
        }
        if let Some(language) = &mut self.language {
            // The user went on, so a late answer must not move the cursor.
            self.completing = language.cancel() == Some(Question::Complete);
        }
        if let (Some(hover), KeyCode::PageDown | KeyCode::PageUp) = (&mut self.hover, request.code)
        {
            hover.page(request.code == KeyCode::PageDown);
            return self.answer(request.trace_id);
        }
        self.hover = None;
        let leaves = request.code == KeyCode::Text && request.ctrl && request.text == "t";
        if self.focus == Focus::Terminal && !leaves {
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
        self.press_all(request)
    }

    fn press_all(&mut self, request: &KeyRequest) -> EditorView {
        for key in keys(request) {
            self.message.clear();
            self.press(key);
        }
        self.note_changes();
        self.answer(request.trace_id)
    }

    pub fn view(&mut self, request: &ViewRequest) -> EditorView {
        self.begin(request.size);
        self.start_session(None);
        if request.close {
            self.close_all(false);
        } else {
            self.receive_late_session(false);
        }
        self.answer(request.trace_id)
    }

    pub fn open(&mut self, request: &OpenRequest) -> EditorView {
        self.begin(request.size);
        let asked = self.language.as_mut().and_then(Servers::cancel);
        if asked.is_some() && self.message == ASKING {
            self.message.clear();
        }
        let path = Path::new(&request.path);
        self.start_session(Some(path));
        if path.is_dir() {
            self.project = path.to_owned();
            self.trusted = None;
            self.language = None;
            self.git = None;
        }
        if !path.is_dir() {
            self.open_path(path);
        } else if self.explorer.is_none() && self.is_untouched(self.tab().document) {
            self.show_explorer(path);
        }
        self.note_changes();
        self.answer(request.trace_id)
    }

    // Input

    /// Applies mappings. Keys that began one are used as typed when it does not complete.
    fn press(&mut self, key: Key) {
        let editor = &self.tab().editor;
        let mode = editor.mode();
        let elsewhere = self.choosing_window || self.focus != Focus::Text;
        if self.palette.is_some() || elsewhere || editor.is_mid_command() {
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
        if let Some(palette) = &mut self.palette {
            let choice = palette.handle(key);
            return self.follow_palette(choice);
        }
        if std::mem::take(&mut self.choosing_window) {
            self.choose_window(key);
            return;
        }
        let mode = self.tab().editor.mode();
        let normal = self.focus != Focus::Text || mode == Mode::Normal;
        match key {
            // The keys of an entry must not complete an operator.
            Key::Ctrl('P') if normal && !self.tab().editor.is_mid_command() => {
                self.open_palette();
            }
            Key::Ctrl('w') if normal => self.choosing_window = true,
            Key::Ctrl('e') if normal => self.toggle_explorer(),
            Key::Ctrl('t') if self.focus == Focus::Terminal => self.focus = Focus::Text,
            Key::Ctrl('t') if normal => self.enter_terminal(),
            _ if self.focus == Focus::Explorer => self.explorer_key(key),
            // Letters are keys of the list, so a command must not begin there unnoticed.
            Key::Char(':') if self.focus == Focus::Places => {
                self.focus = Focus::Text;
                self.press_unmapped(key);
            }
            _ if self.focus == Focus::Places => self.places_key(key),
            _ => {
                let mut completions = self.completions.take();
                match completions.as_mut().map(|list| list.handle(key)) {
                    Some(completion::Choice::Moved) => {
                        self.completions = completions;
                        return;
                    }
                    Some(completion::Choice::Accept(accepted)) => {
                        self.edit(|editor, _| editor.accept(accepted));
                        return;
                    }
                    Some(completion::Choice::Pass) | None => {}
                }
                let effect = self.edit(|editor, register| editor.handle(key, register));
                self.finish(mode, effect);
                self.complete_further(key, completions);
            }
        }
    }

    fn open_palette(&mut self) {
        let root = std::path::absolute(&self.project).unwrap_or_else(|_| self.project.clone());
        let walk = match Files::start(&root) {
            Ok(walk) => Some(walk),
            Err(error) => {
                self.message = format!("no files: {error}");
                None
            }
        };
        self.palette = Some(Palette::new(root, walk));
    }

    fn follow_palette(&mut self, choice: palette::Choice) {
        match choice {
            palette::Choice::None => {}
            palette::Choice::Use(keys) => {
                self.palette = None;
                // An answer of git can have come while the palette was open.
                self.hover = None;
                // `Ctrl-E` leaves the explorer only from there, and works from everywhere.
                if !matches!(keys[..], [Key::Ctrl(_)]) {
                    self.focus = Focus::Text;
                }
                for key in keys {
                    self.press_unmapped(key);
                }
            }
            palette::Choice::Open(path) => {
                self.palette = None;
                self.hover = None;
                self.open_path(&path);
            }
            palette::Choice::Close => self.palette = None,
        }
    }

    /// Fits the suggestions to what was typed, and asks for more when there can be.
    fn complete_further(&mut self, key: Key, completions: Option<Completions>) {
        let typed = match key {
            Key::Char(c) => c.is_alphanumeric() || c == '_',
            key => key == Key::Backspace,
        };
        if !typed || self.tab().editor.mode() != Mode::Insert {
            return;
        }
        let more = self.completing || completions.as_ref().is_some_and(|list| list.incomplete);
        let head = self.tab().editor.place().0;
        self.completions = completions
            .and_then(|list| self.edit(|editor, _| list.typed(head, |range| editor.slice(range))));
        if more {
            self.question = Some((Question::Complete, String::new()));
        }
    }

    /// Whether the suggestions still belong to the cursor.
    fn is_completing(&self) -> bool {
        let editor = &self.tab().editor;
        let place = self.completions.as_ref().map(Completions::head);
        self.focus == Focus::Text
            && editor.mode() == Mode::Insert
            && place == Some(editor.place().0)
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
                Ok(()) if self.is_saving() => {
                    let id = self.tab().document;
                    let path = self.documents.get(&id).and_then(Document::being_saved);
                    let path = path.map(|(path, ..)| path.display().to_string());
                    let path = path.unwrap_or_default();
                    self.report(&format!("{STILL_WRITING} {path}"));
                }
                Ok(()) if then_close => self.close_tab(false),
                Ok(()) => {
                    let id = self.tab().document;
                    let document = self.documents.get(&id);
                    let path = document.and_then(Document::path);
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
            Effect::Terminal if self.terminal_shown && !self.places_shown => {
                self.terminal_shown = false;
            }
            Effect::Terminal => self.enter_terminal(),
            Effect::Git => self.toggle_git(),
            Effect::Commit(message) => self.write_git(GitAction::Commit(message)),
            Effect::Push => self.write_git(GitAction::Push),
            Effect::Pull => self.write_git(GitAction::Pull),
            Effect::Problems => self.toggle_problems(),
            Effect::Trust(trust) => self.trust(trust),
            Effect::Ask(question, text) => self.question = Some((question, text)),
            Effect::SearchProject(text) => self.search_project(text.as_deref()),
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
                self.focus = Focus::Text;
                return;
            }
            Key::Escape => return,
            _ => {
                self.message = "Unsupported: Ctrl-W with that key".to_owned();
                return;
            }
        };
        if self.focus == Focus::Explorer {
            if direction == Direction::Right {
                self.focus = Focus::Text;
            }
        } else if self.focus == Focus::Places {
            if direction == Direction::Up {
                self.focus = Focus::Text;
            }
        } else if let Some(window) = neighbour(&self.place(), self.focused, direction) {
            self.focused = window;
        } else if direction == Direction::Left && self.explorer.is_some() {
            self.focus = Focus::Explorer;
        } else if direction == Direction::Down && self.places_shown {
            self.focus = Focus::Places;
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

    /// Removes the reports that begin so, because they are no longer true.
    fn withdraw(&mut self, beginning: &str) {
        let parts = self.message.split("; ");
        let parts: Vec<_> = parts.filter(|p| !p.starts_with(beginning)).collect();
        self.message = parts.join("; ");
    }

    /// Counts work that configuration started, and reports once when there is too much.
    fn may_continue(&mut self) -> bool {
        self.events += 1;
        let allowed = self.event_depth < MAX_EVENT_DEPTH && self.events <= MAX_EVENTS;
        if !allowed && self.events <= MAX_EVENTS {
            self.events = MAX_EVENTS;
            self.report("too many autocmd events at once; the rest are dropped");
        }
        allowed
    }

    /// Runs the handlers of an event, then what they asked for. Returns why a save must stop.
    fn raise(&mut self, raised: Raised) -> Option<String> {
        if !self.config.handles(raised.event) {
            return None;
        }
        if !self.may_continue() {
            // A handler that did not run could have refused the save.
            let refused = raised.event == Event::BufWritePre;
            return refused.then(|| "its BufWritePre handlers did not run".to_owned());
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
        // One file can have several names, and two documents for it would overwrite each other.
        let absolute = std::path::absolute(path).ok();
        let real = fs::canonicalize(path).ok();
        let open = self.documents.iter().find(|(_, document)| {
            let being_saved = document.being_saved().map(|(path, ..)| path);
            document.path().into_iter().chain(being_saved).any(|open| {
                Some(open) == absolute.as_deref()
                    || (real.is_some() && fs::canonicalize(open).ok() == real)
            })
        });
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
        self.focus = Focus::Text;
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
        self.hear_saves();
        if self.report_failures(Some(id)) {
            return;
        }
        if self.is_saving() {
            self.report(&DocumentError::StillSaving.to_string());
            return;
        }
        let path = self.documents.get(&id).and_then(Document::path);
        match path.map(Path::to_owned) {
            Some(path) => self.reload_from(id, &path),
            None => self.message = "no file to reload".to_owned(),
        }
    }

    /// Reads the open files again that Git changed. Those with unsaved changes stay, and saving
    /// them says that the disk has something else.
    fn reload_changed(&mut self) {
        let documents = self.documents.iter();
        let changed = documents.filter(|(_, document)| {
            !document.is_dirty() && matches!(document.changed_on_disk(), Ok(true))
        });
        let changed = changed.filter_map(|(id, document)| {
            let path = document.path().filter(|path| path.is_file())?;
            Some((*id, path.to_owned()))
        });
        for (id, path) in changed.collect::<Vec<_>>() {
            self.reload_from(id, &path);
        }
    }

    fn reload_from(&mut self, id: DocumentId, path: &Path) {
        match Document::open(path) {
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
            Err(error) => self.report(&error.to_string()),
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
        self.hear_saves();
        let document = self.tab().document;
        let is_last = self.windows.len() == 1 && self.window().tabs.len() == 1;
        self.hear_trust(Instant::now());
        if self.report_failures((!is_last).then_some(document)) {
            return;
        }
        if self.is_saving() && self.uses(document) == 1 && !(force && is_last) {
            let leave = if is_last { ":q!" } else { ":qa!" };
            self.report_saving(leave);
            return;
        }
        let dirty = self
            .documents
            .get(&document)
            .is_some_and(Document::is_dirty);
        if dirty && !force && self.uses(document) == 1 {
            self.report("unsaved changes; :w saves, :q! discards");
            return;
        }
        if is_last && !force && self.is_trust_late(":q!") {
            return;
        }
        if is_last {
            self.leave_session();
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
        self.hear_saves();
        self.hear_trust(Instant::now());
        if self.report_failures(None) || (!force && self.is_trust_late(":qa!")) {
            return;
        }
        if !force && self.documents.values().any(Document::is_saving) {
            self.report_saving(":qa!");
            return;
        }
        let dirty = self.documents.values().find(|d| d.is_dirty());
        match dirty {
            Some(document) if !force => {
                self.report(&format!(
                    "unsaved changes in {}; :wa saves, :qa! discards",
                    title(document)
                ));
            }
            _ => {
                self.leave_session();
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

    fn is_saving(&self) -> bool {
        let document = self.documents.get(&self.tab().document);
        document.is_some_and(Document::is_saving)
    }

    /// Says why NVide stays, and what the command `leave` would do now.
    fn report_saving(&mut self, leave: &str) {
        let what = if self.store.is_some() {
            "leaves and keeps the text of that save for the next start"
        } else {
            "leaves and can lose the text"
        };
        let problem = DocumentError::StillSaving;
        self.report(&format!("{problem}, and {leave} {what}"));
    }

    /// Looks whether the disk finished the saves that nobody waits for.
    fn hear_saves(&mut self) {
        let mut reports = Vec::new();
        for (id, document) in &mut self.documents {
            match document.finish_save(Instant::now()) {
                Some(Ok(())) => {
                    self.saved.push(*id);
                    let path = document.path().map(|path| path.display().to_string());
                    reports.push(format!("saved {}", path.unwrap_or_default()));
                }
                Some(Err(error)) => {
                    let report = format!("not saved: {}: {error}", title(document));
                    self.failed.push((Some(*id), report.clone()));
                    self.quiet.retain(|quiet| quiet != id);
                    reports.push(report);
                }
                None => {}
            }
        }
        if !reports.is_empty() {
            if !self.documents.values().any(Document::is_saving) {
                self.withdraw(STILL_WRITING);
            }
            self.report(&reports.join("; "));
            self.note_changes();
        }
        if !self.is_between_commands() {
            return;
        }
        for id in std::mem::take(&mut self.saved) {
            if let Some(at) = self.quiet.iter().position(|quiet| *quiet == id) {
                self.quiet.remove(at);
                continue;
            }
            let path = self.documents.get(&id).and_then(Document::path);
            let path = path.map(Path::to_owned);
            self.show_for(id, |workspace| workspace.after_save(id, path));
        }
    }

    /// Reports the late failures that were not seen, of one document or of all. Returns whether
    /// there were any. Who discards text must know that it was not saved.
    fn report_failures(&mut self, only: Option<DocumentId>) -> bool {
        let failed = std::mem::take(&mut self.failed);
        let (reported, kept): (Vec<_>, _) = failed
            .into_iter()
            .partition(|(id, _)| only.is_none() || only == *id);
        self.failed = kept;
        for (_, report) in &reported {
            if !self.message.contains(report) {
                self.report(report);
            }
        }
        !reported.is_empty()
    }

    fn after_save(&mut self, id: DocumentId, path: Option<PathBuf>) {
        self.raise_for(Event::BufWritePost, id, path);
        if self.documents.get(&id).is_some_and(Document::is_saving) {
            self.quiet.push(id);
        }
        if self.places_shown && self.git_listed {
            self.reread_git();
        }
    }

    /// Handlers act on the focused file, so this shows the document while `work` runs.
    fn show_for<T>(&mut self, id: DocumentId, work: impl FnOnce(&mut Self) -> T) -> Option<T> {
        let (focused, focus) = (self.focused, self.focus);
        let (window, tab, active) = self.windows.iter().find_map(|(window, content)| {
            let tab = content.tabs.iter().position(|tab| tab.document == id)?;
            Some((*window, tab, content.active))
        })?;
        self.focused = window;
        self.window_mut().active = tab;
        let result = work(self);
        if let Some(content) = self.windows.get_mut(&window) {
            content.active = active.min(content.tabs.len() - 1);
        }
        if self.windows.contains_key(&focused) {
            self.focused = focused;
        }
        self.focus = focus;
        Some(result)
    }

    /// Whether the next key begins something new, so what comes from outside splits nothing.
    fn is_between_commands(&self) -> bool {
        let editor = &self.tab().editor;
        let has_begun = editor.mode() != Mode::Normal || editor.is_begun();
        !has_begun && !self.choosing_window && self.held.is_empty() && self.palette.is_none()
    }

    /// Saves the focused document with its events. `is_saving` tells whether the disk is late.
    fn save(&mut self, path: Option<&Path>, force: bool) -> Result<(), String> {
        // It can have finished the last one, and this one makes up for a failure.
        self.hear_saves();
        let id = self.tab().document;
        if self.is_saving() {
            // Before the handlers, which can change the text for a save.
            return Err(DocumentError::StillSaving.to_string());
        }
        self.failed.retain(|(failed, _)| *failed != Some(id));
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
        let until = self.disk_deadline;
        self.edit(|editor, _| editor.save(path, force, until))
            .map_err(|error| error.to_string())?;
        if !self.is_saving() {
            self.after_save(id, target);
        }
        Ok(())
    }

    fn save_all(&mut self) {
        let (saved, failures) = self.save_documents(|_| true);
        if failures.is_empty() {
            self.report(&format!("saved {saved} files"));
            self.report_late_saves();
        } else {
            self.report(&format!("not saved: {}", failures.join("; ")));
        }
    }

    fn report_late_saves(&mut self) {
        let saving = self.documents.values().filter(|d| d.is_saving());
        let saving: Vec<_> = saving.map(title).collect();
        if !saving.is_empty() {
            self.report(&format!("{STILL_WRITING} {}", saving.join(", ")));
        }
    }

    /// Saves the changed documents that `wanted` accepts. Returns the number and the failures.
    fn save_documents(&mut self, wanted: impl Fn(&Document) -> bool) -> (usize, Vec<String>) {
        let (mut saved, mut failures) = (0, Vec::new());
        let dirty: Vec<DocumentId> = self
            .documents
            .iter()
            .filter(|(_, document)| document.is_dirty() && wanted(document))
            .map(|(id, _)| *id)
            .collect();
        for id in dirty {
            match self.show_for(id, |workspace| {
                let result = workspace.save(None, false);
                (result, workspace.is_saving())
            }) {
                Some((Ok(()), is_saving)) => saved += usize::from(!is_saving),
                Some((Err(problem), _)) => {
                    let name = self.documents.get(&id).map(title).unwrap_or_default();
                    failures.push(format!("{name}: {problem}"));
                }
                None => {}
            }
        }
        (saved, failures)
    }

    // Sessions and autosave

    /// Finds the session for what the first request opens: a directory, or one file.
    fn start_session(&mut self, opened: Option<&Path>) {
        let Some(directory) = self.sessions.take() else {
            return;
        };
        let opened = opened.unwrap_or(Path::new("."));
        let project = fs::canonicalize(opened).or_else(|_| std::path::absolute(opened));
        self.keep_session = opened.is_dir();
        match project.and_then(|project| Store::find(directory, project)) {
            Ok(opening) => self.opening = Some(opening),
            Err(error) => self.report(&format!("no session: {error}")),
        }
        self.receive_session(Instant::now() + session::PATIENCE);
    }

    /// Takes a session that came after the start. It can replace the text, so it waits while the
    /// user is about to type. With unsaved text it replaces nothing.
    fn receive_late_session(&mut self, is_key: bool) {
        if self.exit {
            return;
        }
        let is_free = !is_key && self.is_between_commands();
        if is_free || self.documents.values().any(Document::is_dirty) {
            self.receive_session(Instant::now());
        }
    }

    fn receive_session(&mut self, until: Instant) {
        let Some(opening) = self.opening.as_ref() else {
            return;
        };
        let Some(opened) = session::wait(opening, until) else {
            return;
        };
        self.opening = None;
        match opened {
            Ok(Some((store, found))) => {
                self.store = Some(store);
                match found {
                    Found::Nothing => {}
                    Found::Session { session, damaged } => {
                        self.take_session(session);
                        if let Some(kept) = damaged {
                            self.report(&format!(
                                "the last changes could not be read and are kept in {}",
                                kept.display()
                            ));
                        }
                    }
                    Found::Damaged(kept) => self.report(&format!(
                        "the last session was damaged and is kept as {}",
                        kept.display()
                    )),
                }
            }
            Ok(None) => self.report("open in another NVide; this one keeps no session"),
            Err(error) => self.report(&format!("no session: {error}")),
        }
    }

    /// Restores a session, unless it came so late that this would replace new text.
    fn take_session(&mut self, session: Session) {
        if !self.documents.values().any(Document::is_dirty) {
            let focus = self.focus;
            if self.documents.values().any(|d| d.path().is_some()) {
                self.report("the last session came late and replaced the open files");
            }
            self.restore(session);
            if focus == Focus::Terminal {
                // What is typed there must not go into a document.
                self.focus = focus;
            }
            return;
        }
        if let Some(store) = &mut self.store {
            let kept = store.set_aside();
            self.report(&format!(
                "the last session came too late and is kept as {}",
                kept.display()
            ));
        }
    }

    fn restore(&mut self, session: Session) {
        let mut opened = Vec::new();
        let mut restored = Vec::new();
        let mut documents = BTreeMap::new();
        let mut numbers = BTreeMap::new();
        for (old, saved) in session.documents {
            match open_saved(saved) {
                Ok(document) => {
                    // A number of this run may stand for another text with the servers and colors.
                    let id = self.new_id();
                    numbers.insert(old, id);
                    if document.is_dirty() {
                        restored.push(title(&document));
                    }
                    if document.path().is_some() {
                        opened.push(id);
                    }
                    if let Ok(true) = document.changed_on_disk() {
                        let name = title(&document);
                        self.report(&format!("{name}: {}", DocumentError::ChangedOnDisk));
                    }
                    documents.insert(id, document);
                }
                Err(problem) => self.report(&problem),
            }
        }
        let mut layout = Some(session.layout);
        let mut windows = BTreeMap::new();
        for (id, saved) in session.windows {
            // Tabs of files that are gone disappear, and so do windows without tabs.
            let gone = |tab: &&SavedTab| !numbers.contains_key(&tab.document);
            let before = saved.tabs[..saved.active].iter().filter(gone).count();
            let tabs = saved.tabs.iter().filter_map(|tab| {
                Some(Tab {
                    document: *numbers.get(&tab.document)?,
                    editor: Editor::at(tab.offset, tab.top),
                })
            });
            let tabs: Vec<Tab> = tabs.collect();
            if tabs.is_empty() {
                layout = layout.and_then(|layout| layout.without(id));
            } else {
                let active = (saved.active - before).min(tabs.len() - 1);
                windows.insert(id, Window { tabs, active });
            }
        }
        let ids = documents.keys().chain(windows.keys());
        let next_id = ids.max().map_or(Some(0), |id| id.checked_add(1));
        if let (Some(layout), Some(next_id)) = (layout, next_id) {
            self.focused = if windows.contains_key(&session.focused) {
                session.focused
            } else {
                layout.windows()[0]
            };
            self.next_id = self.next_id.max(next_id);
            (self.documents, self.windows, self.layout) = (documents, windows, layout);
            for id in opened {
                self.raise_open(id);
            }
        }
        if let Some(root) = session.explorer {
            self.show_explorer(&root);
            if !session.in_explorer {
                self.focus = Focus::Text;
            }
        }
        if !restored.is_empty() {
            self.report(&format!("unsaved text restored: {}", restored.join(", ")));
        }
    }

    /// Describes the workspace. `discard` leaves out text that nobody saved.
    fn session(&self, discard: bool) -> Session {
        let documents = self.documents.iter().map(|(id, document)| {
            if let Some((path, text, on_disk)) = document.being_saved().filter(|_| discard) {
                // `:w` asked to keep this text, and the disk has not taken it yet.
                let text = text.to_owned();
                let saved = SavedDocument {
                    path: Some(path.to_owned()),
                    unsaved: Some(Unsaved { text, on_disk }),
                };
                return (*id, saved);
            }
            let keep = document.is_dirty() && !discard;
            let saved = SavedDocument {
                path: document.path().map(Path::to_owned),
                unsaved: keep.then(|| Unsaved {
                    text: document.buffer().text(),
                    on_disk: document.on_disk(),
                }),
            };
            (*id, saved)
        });
        let windows = self.windows.iter().map(|(id, window)| {
            let tabs = window.tabs.iter().map(|tab| {
                let (offset, top) = tab.editor.place();
                SavedTab {
                    document: tab.document,
                    offset,
                    top,
                }
            });
            let saved = SavedWindow {
                tabs: tabs.collect(),
                active: window.active,
            };
            (*id, saved)
        });
        Session {
            documents: documents.collect(),
            windows: windows.collect(),
            layout: self.layout.clone(),
            focused: self.focused,
            explorer: self.explorer.as_ref().map(|e| e.root().to_owned()),
            in_explorer: self.focus == Focus::Explorer,
        }
    }

    /// Makes the changes of this request outlive the core before it is answered (ADR-0029).
    fn protect(&mut self) {
        let documents = self.documents.iter_mut();
        let mut edits: BTreeMap<_, _> = documents
            .map(|(id, document)| (*id, document.take_edits()))
            .collect();
        self.sync_language(&edits);
        self.ask_language();
        edits.retain(|id, edits| {
            let dirty = self.documents.get(id).is_some_and(Document::is_dirty);
            dirty && !edits.is_empty()
        });
        let edits: Vec<_> = edits.into_iter().collect();
        if self.store.is_none() && self.opening.is_none() {
            return;
        }
        let same = self.basis() == self.stored;
        let logged = self.store.as_mut().is_some_and(|store| {
            same && (edits.is_empty() || store.append(&edits).is_ok())
                && store.logged() <= MAX_STORED_BYTES
        });
        if !logged {
            self.write_session();
        }
    }

    fn basis(&self) -> Basis {
        let documents = self.documents.iter();
        documents
            .map(|(id, document)| {
                let path = document.path().map(Path::to_owned);
                (*id, path, document.on_disk(), document.is_dirty())
            })
            .collect()
    }

    fn write_session(&mut self) {
        let session = self.session(false);
        self.stored = Basis::new();
        let written = match &mut self.store {
            Some(store) => Some(store.write(&session)),
            None => self.opening.as_ref().map(|_| Err(session::busy())),
        };
        match written {
            Some(Ok(())) => {
                self.stored = self.basis();
                self.withdraw(UNPROTECTED);
            }
            Some(Err(error)) => {
                let problem = format!("{UNPROTECTED}: {error}");
                if !self.message.contains(&problem) {
                    self.report(&problem);
                }
            }
            None => {}
        }
        // The disk may be ready by then, also when no key comes.
        if self.opening.is_some() || self.store.as_mut().is_some_and(Store::is_waiting) {
            let now = Instant::now();
            self.unstored = Some((now, now));
        }
    }

    /// Writes what the stored session does not know yet.
    pub fn store_session(&mut self) {
        if self.unstored.take().is_none() {
            return;
        }
        let documents = self.documents.values();
        let unsaved = documents
            .filter(|document| document.is_dirty())
            .map(|document| document.buffer().len_bytes());
        if unsaved.sum::<usize>() <= MAX_STORED_BYTES {
            self.write_session();
        }
    }

    /// Stores the session for the next start and lets go of it.
    fn leave_session(&mut self) {
        self.unstored = None;
        let session = self.session(true);
        let keep = self.keep_session || self.documents.values().any(Document::is_saving);
        let store = self.store.take();
        let result = store.map(|store| store.finish(&session, keep));
        if let Some(Err(error)) = result {
            eprintln!("nvide-core: session not stored: {error}");
        }
    }

    /// Starts the waits for storing the session and for autosave.
    fn note_changes(&mut self) {
        let now = Instant::now();
        if self.store.is_some() {
            let first = self.unstored.map_or(now, |(first, _)| first);
            self.unstored = Some((first, now));
        }
        let versions = self.documents.values().map(|d| d.buffer().version());
        let edits = versions.fold(0, u64::wrapping_add);
        if edits != self.edits {
            self.edits = edits;
            self.unsaved_since = Some(now);
        }
    }

    fn store_due(&self) -> Option<Instant> {
        let (first, last) = self.unstored?;
        Some((last + STORE_AFTER_IDLE).min(first + STORE_AT_LATEST))
    }

    /// Autosave waits for normal mode, so it never splits an insertion.
    fn autosave_due(&self) -> Option<Instant> {
        let (wait, editor) = (self.config.options().autosave, &self.tab().editor);
        let ready = wait > 0 && editor.mode() == Mode::Normal && !editor.is_mid_command();
        // A save that still runs would refuse the next one.
        let is_saving = self.documents.values().any(Document::is_saving);
        let since = self.unsaved_since.filter(|_| ready && !is_saving)?;
        Some(since + Duration::from_millis(wait))
    }

    /// Does the work that is due.
    fn work_when_due(&mut self) {
        if self.exit {
            // `:qa!` must not save what it discards.
            return;
        }
        let now = Instant::now();
        self.hear_saves();
        self.hear_trust(now);
        if self.autosave_due().is_some_and(|due| due <= now) {
            // One try for each change. A file that changed on disk is reported, not overwritten.
            self.unsaved_since = None;
            let (_, failures) = self.save_documents(|document| document.path().is_some());
            if !failures.is_empty() {
                self.report(&format!("not autosaved: {}", failures.join("; ")));
            }
            self.report_late_saves();
            self.note_changes();
        }
        if self.store_due().is_some_and(|due| due <= now) {
            let mut store = self.store.as_mut();
            if store.as_mut().is_some_and(|store| store.is_waiting()) && !self.stored.is_empty() {
                // The edits are in the log, and a snapshot would only make the old file longer.
                self.unstored = Some((now, now));
            } else {
                self.store_session();
            }
        }
    }

    /// How long the rest of the work can wait.
    fn next_work(&self) -> Option<Duration> {
        if self.exit {
            return None;
        }
        let now = Instant::now();
        let is_saving = self.documents.values().any(Document::is_saving);
        let recheck = (is_saving || self.trusting.is_some()).then(|| now + DISK_RECHECK);
        let next = [self.autosave_due(), self.store_due(), recheck];
        let next = next.into_iter().flatten().min()?;
        Some(next.saturating_duration_since(now))
    }

    // Explorer

    fn show_explorer(&mut self, root: &Path) {
        match Explorer::new(root) {
            Ok(explorer) => {
                self.explorer = Some(explorer);
                self.focus = Focus::Explorer;
            }
            Err(error) => self.message = format!("{}: {error}", root.display()),
        }
    }

    fn toggle_explorer(&mut self) {
        if self.focus == Focus::Explorer {
            self.explorer = None;
            self.focus = Focus::Text;
        } else if self.explorer.is_some() {
            self.focus = Focus::Explorer;
        } else {
            self.show_explorer(&self.project.clone());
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
            Choice::Leave => self.focus = Focus::Text,
            Choice::Report(problem) => self.message = problem,
        }
    }

    fn enter_terminal(&mut self) {
        self.terminal.get_or_insert_with(Terminal::start);
        self.terminal_shown = true;
        self.places_shown = false;
        self.focus = Focus::Terminal;
    }

    // Trust

    fn is_trusted(&mut self) -> bool {
        // Also while the disk has not stored that, and when it cannot.
        if self.withdrawn.as_ref() == Some(&self.project) {
            return false;
        }
        let known = self.trusted.unwrap_or_else(|| {
            let state = self.state.as_ref();
            state.is_some_and(|state| trust::is_trusted(state, &self.project))
        });
        *self.trusted.insert(known)
    }

    fn trust(&mut self, trust: bool) {
        self.hear_trust(Instant::now());
        let project = self.project.clone();
        if !trust {
            self.withdrawn = Some(project.clone());
            self.use_trust();
        }
        if let Some((given, _)) = self.trusting {
            self.revoked = given && !trust;
            self.report(if self.revoked {
                WITHDRAWN_LATE
            } else {
                "the last change of trust is still being written"
            });
            return;
        }
        let started = match self.state.clone() {
            Some(state) => session::in_background(move || trust::set(&state, &project, trust)),
            None => Err(std::io::Error::other("there is no place to remember it")),
        };
        match started {
            Ok(answer) => self.trusting = Some((trust, answer)),
            Err(error) => self.report_trust(trust, Err(error)),
        }
        self.hear_trust(self.disk_deadline);
        if self.trusting.is_some() {
            self.report(if trust {
                "trust is unchanged until the slow disk has written it"
            } else {
                WITHDRAWN_LATE
            });
        }
    }

    /// Says that the last change of trust would be lost, and what the command `leave` would do.
    fn is_trust_late(&mut self, leave: &str) -> bool {
        let is_late = self.trusting.is_some();
        if is_late {
            let problem = "the last change of trust is still being written";
            self.report(&format!("{problem}, and {leave} can lose it"));
        }
        is_late
    }

    /// Lets programs run or stops them.
    fn use_trust(&mut self) {
        self.trusted = None;
        self.trust_explained = true;
        // Another project can be open by now.
        let is_trusted = self.is_trusted();
        self.language = self.language.take().filter(|_| is_trusted);
        if let Some(git) = &mut self.git {
            git.set_trusted(is_trusted);
        }
    }

    /// Looks whether the list is stored, which is when new trust counts.
    fn hear_trust(&mut self, until: Instant) {
        let Some((trust, answer)) = &self.trusting else {
            return;
        };
        let Some(result) = session::wait(answer, until) else {
            return;
        };
        let trust = *trust;
        self.trusting = None;
        for old in [
            "trust is unchanged until",
            WITHDRAWN_LATE,
            "the last change of trust",
        ] {
            self.withdraw(old);
        }
        if std::mem::take(&mut self.revoked) {
            self.trust(false);
        } else {
            self.report_trust(trust, result);
        }
    }

    fn report_trust(&mut self, trust: bool, result: std::io::Result<PathBuf>) {
        if trust && result.is_ok() {
            self.withdrawn = None;
        }
        self.use_trust();
        let report = match result {
            Ok(path) if trust => format!("programs may run in {}", path.display()),
            Ok(path) => format!("no programs run in {}", path.display()),
            Err(error) => {
                let report = if trust {
                    format!("trust is unchanged: {error}")
                } else {
                    let now = "no programs run here until NVide or its core restarts";
                    format!("{now}, but the list of trusted projects is unchanged: {error}")
                };
                self.failed.push((None, report.clone()));
                report
            }
        };
        self.report(&report);
    }

    // Language servers

    /// Tells the servers what changed, and starts them when the first file needs one.
    fn sync_language(&mut self, edits: &BTreeMap<DocumentId, Vec<Edit>>) {
        if self.exit {
            self.language = None;
            return;
        }
        if self.language.is_none() {
            let Ok(root) = std::path::absolute(&self.project) else {
                return;
            };
            let mut paths = self.documents.values().filter_map(Document::path);
            if self.state.is_none() {
                return;
            }
            if !paths.any(|path| language::serves(path, &root)) {
                return;
            }
            if !self.is_trusted() {
                if !std::mem::replace(&mut self.trust_explained, true) {
                    self.report("language servers are off; :trust lets them run in this project");
                }
                return;
            }
            match Servers::start(root) {
                Ok(language) => self.language = Some(language),
                Err(error) => {
                    self.trusted = Some(false);
                    self.report(&format!("no language servers: {error}"));
                }
            }
        }
        if let Some(language) = &mut self.language {
            language.sync(&self.documents, edits);
        }
    }

    /// Asks what a key wanted to know, now that the servers have the current text.
    fn ask_language(&mut self) {
        let Some((question, text)) = self.question.take() else {
            return;
        };
        let (document, offset) = (self.tab().document, self.tab().editor.place().0);
        if question == Question::Complete && self.completions.is_some() {
            // The user reads the list, which gets better when the answer comes.
            if let Some(language) = &mut self.language {
                language.ask(document, question, offset, text);
            }
            return;
        }
        let language = self.language.as_mut();
        self.message = if language.is_some_and(|l| l.ask(document, question, offset, text)) {
            ASKING
        } else if self.trusted == Some(false) {
            "language servers are off; :trust lets them run in this project"
        } else {
            "this file has no language server"
        }
        .to_owned();
    }

    /// Shows what the servers said since the last request.
    fn hear_language(&mut self) {
        let news = self.language.as_mut().map(Servers::poll);
        for news in news.unwrap_or_default() {
            if !matches!(news, News::Message(_) | News::Problems) && self.message == ASKING {
                self.message.clear();
            }
            match news {
                // A list that is shown stays useful without a better one.
                News::NoAnswer(_) if self.completions.is_some() => {}
                News::Message(message) | News::NoAnswer(message) => self.report(&message),
                News::Problems => self.renew_problems(),
                News::Completions { incomplete, items } => {
                    let head = self.tab().editor.place().0;
                    let shown = self.completions.take().is_some();
                    self.completions = self.edit(|editor, _| {
                        Completions::new(items, incomplete, head, |range| editor.slice(range))
                    });
                    if self.completions.is_none() && !shown {
                        self.report("no suggestions");
                    }
                }
                News::Text(text) if text.is_empty() => self.report("nothing is known here"),
                News::Text(text) => self.hover = Some(Hover::new("about this symbol", text)),
                News::Places(question, places) => self.show_answer(question, places),
                News::Edits(question, files) => {
                    let message = match self.apply_files(question, &files) {
                        Ok(message) => message,
                        Err(reason) => format!("nothing changed: {reason}"),
                    };
                    self.report(&message);
                    self.note_changes();
                }
            }
        }
    }

    /// Applies all changes or none. Files that were not open get a tab, and nothing is saved.
    fn apply_files(&mut self, question: Question, files: &[FileEdit]) -> Result<String, String> {
        if files.is_empty() {
            return Ok(match question {
                // Servers say the same when the text is fine and when their formatter is missing.
                Question::Format => "the formatter changed nothing",
                _ => "nothing to rename here",
            }
            .to_owned());
        }
        let mut opened = Vec::new();
        let checked: Result<Vec<_>, String> = files
            .iter()
            .map(|file| self.check_file(file, &mut opened))
            .collect();
        let documents = match checked {
            Ok(documents) => documents,
            Err(reason) => {
                for id in opened {
                    self.drop_unused(id);
                }
                return Err(reason);
            }
        };
        let window = self.window_mut();
        for &document in &opened {
            let editor = Editor::default();
            window.tabs.push(Tab { document, editor });
        }
        let replaced = self.replace_in(files, &documents);
        // Only now, because a handler can change the text that the edits were checked for.
        for document in opened {
            self.raise_open(document);
        }
        let count = replaced?;
        Ok(match question {
            Question::Format => "formatted".to_owned(),
            _ if files.len() == 1 => format!("{count} changes"),
            _ => format!("{count} changes in {} files; :wa saves them", files.len()),
        })
    }

    /// Applies edits that were checked. Returns their number.
    fn replace_in(
        &mut self,
        files: &[FileEdit],
        documents: &[DocumentId],
    ) -> Result<usize, String> {
        let options = self.config.options();
        let mut count = 0;
        for (file, &id) in files.iter().zip(documents) {
            // The window with the cursor comes first, so its cursor moves with the text.
            let focused = self.focused;
            let mut windows: Vec<_> = self.windows.iter_mut().collect();
            windows.sort_by_key(|(window, _)| **window != focused);
            let mut tabs = windows.into_iter().flat_map(|(_, window)| &mut window.tabs);
            let tab = tabs.find(|tab| tab.document == id);
            let (Some(tab), Some(document)) = (tab, self.documents.get_mut(&id)) else {
                return Err(format!("{} was closed; undo the rest", file.path));
            };
            tab.editor.options = options;
            let applied = tab
                .editor
                .with_document(document, |editor| editor.replace(&file.edits));
            applied.map_err(|error| format!("{}: {error}; undo the rest", file.path))?;
            count += file.edits.len();
        }
        Ok(count)
    }

    /// Finds or opens a file and makes sure that its changes fit.
    fn check_file(
        &mut self,
        file: &FileEdit,
        opened: &mut Vec<DocumentId>,
    ) -> Result<DocumentId, String> {
        let path = Path::new(&file.path);
        let root = fs::canonicalize(&self.project).map_err(|error| error.to_string())?;
        // Links and `..` can lead out of the project. A file that is new has only a directory.
        let real =
            fs::canonicalize(path).or_else(|error| match (path.parent(), path.file_name()) {
                (Some(directory), Some(name)) => Ok(fs::canonicalize(directory)?.join(name)),
                _ => Err(error),
            });
        if !real.is_ok_and(|real| real.starts_with(root)) {
            return Err(format!("{} is outside the project", file.path));
        }
        let Some((id, is_new)) = self.load(path) else {
            return Err(std::mem::take(&mut self.message));
        };
        if is_new {
            opened.push(id);
        }
        let same = self.documents.get(&id).is_some_and(|document| {
            let version = self.language.as_ref().and_then(|l| l.version(id));
            // A file that the servers do not have was read from the disk.
            let same = match version {
                Some(version) => file.version == version,
                None => {
                    let on_disk = matches!(document.changed_on_disk(), Ok(false));
                    file.version == 0 && !document.is_dirty() && on_disk
                }
            };
            same && document.buffer().len_chars() as u64 == file.length
        });
        let mut next = file.length;
        let fit = file.edits.iter().all(|edit| {
            let fits = edit.start <= edit.end && edit.end <= next;
            next = edit.start;
            fits
        });
        if same && fit {
            Ok(id)
        } else {
            Err(format!("{} is not what the server saw", file.path))
        }
    }

    fn toggle_problems(&mut self) {
        let is_list = |places: &Places| places.is_list(PROBLEMS);
        let shown = self.places_shown && !self.git_listed;
        if shown && self.places.as_ref().is_some_and(is_list) {
            self.places_shown = false;
            return;
        }
        let found = self.problems();
        if self.language.is_none() {
            self.message = "no language server runs in this project".to_owned();
        } else if found.is_empty() {
            self.message = "no problems".to_owned();
        } else {
            let root = std::path::absolute(&self.project);
            let root = root.unwrap_or_else(|_| self.project.clone());
            self.places = Some(Places::list(&root, PROBLEMS, found));
            self.show_places();
        }
    }

    /// Follows the servers while the list is shown.
    fn renew_problems(&mut self) {
        let is_list = |places: &Places| places.is_list(PROBLEMS);
        if self.places_shown && self.places.as_ref().is_some_and(is_list) {
            let found = self.problems();
            if let Some(places) = &mut self.places {
                places.replace(found);
            }
        }
    }

    /// Everything the servers complain about, the worst first.
    fn problems(&self) -> Vec<Match> {
        let Some(language) = &self.language else {
            return Vec::new();
        };
        let place = |value| usize::try_from(value).unwrap_or(usize::MAX);
        let mut found = Vec::new();
        for (path, list) in language.problems() {
            found.extend(list.iter().map(|item| {
                let (line, column) = (place(item.line), place(item.column));
                problem(path, line, column, item.severity, &item.message)
            }));
        }
        for (id, document) in &self.documents {
            let (Some(path), buffer) = (document.path(), document.buffer()) else {
                continue;
            };
            found.extend(language.marks(*id).iter().filter_map(|mark| {
                let start = mark.range.start.min(buffer.len_chars());
                let line = buffer.char_to_line(start).ok()?;
                let column = start - buffer.line_to_char(line).ok()?;
                let severity = mark.severity;
                Some(problem(path, line, column, severity, &mark.message))
            }));
        }
        found.sort_by(|(a, x), (b, y)| {
            (a, &x.path, x.line, x.column).cmp(&(b, &y.path, y.line, y.column))
        });
        found.into_iter().map(|(_, found)| found).collect()
    }

    /// Goes to the only definition, and lists everything else.
    fn show_answer(&mut self, question: Question, places: Vec<Place>) {
        let title = match question {
            Question::References => "references",
            _ => "definitions",
        };
        let place = |value| usize::try_from(value).unwrap_or(usize::MAX);
        let found = places.into_iter().map(|found| Match {
            path: found.path.into(),
            line: place(found.line),
            column: place(found.column),
            text: found.text,
        });
        let found: Vec<_> = found.collect();
        match found.as_slice() {
            [] => self.report(&format!("no {title} found")),
            [only] if question == Question::Definition => {
                self.go_to(&only.path, only.line, only.column);
                self.note_changes();
            }
            _ => {
                let root = std::path::absolute(&self.project);
                let root = root.unwrap_or_else(|_| self.project.clone());
                self.places = Some(Places::list(&root, title, found));
                self.show_places();
            }
        }
    }

    fn go_to(&mut self, path: &Path, line: usize, column: usize) {
        if self.open_path(path) {
            self.edit(|editor, _| editor.go_to(line, column));
        }
    }

    /// The most important problem on the line of the cursor.
    fn problem_here(&self) -> Option<&str> {
        let tab = self.tab();
        let marks = self.language.as_ref()?.marks(tab.document);
        let buffer = self.documents.get(&tab.document)?.buffer();
        let cursor = tab.editor.place().0;
        let line = buffer.char_to_line(cursor).ok()?;
        let here = marks
            .iter()
            .filter(|mark| buffer.char_to_line(mark.range.start).ok() == Some(line));
        let first = here.min_by_key(|mark| (!mark.range.contains(&cursor), mark.severity as u16));
        first.map(|mark| mark.message.as_str())
    }

    // Project search

    fn search_project(&mut self, text: Option<&str>) {
        let Some(text) = text else {
            if self.places.is_none() {
                self.message = "use :grep text".to_owned();
            } else if self.places_shown && !self.git_listed {
                self.places_shown = false;
            } else {
                self.show_places();
            }
            return;
        };
        let root = std::path::absolute(&self.project).unwrap_or_else(|_| self.project.clone());
        let unsaved = self.documents.values().filter(|d| d.is_dirty());
        let open = unsaved
            .filter_map(|d| Some((d.path()?.to_owned(), d.buffer().text())))
            .collect();
        match Places::search(&root, text, open) {
            Ok(places) => {
                self.places = Some(places);
                self.show_places();
            }
            Err(error) => self.message = format!("no search: {error}"),
        }
    }

    fn toggle_git(&mut self) {
        if self.places_shown && self.git_listed {
            self.places_shown = false;
            return;
        }
        if self.start_git() {
            self.reread_git();
            self.show_places();
            self.git_listed = true;
        }
    }

    fn start_git(&mut self) -> bool {
        if self.git.is_none() {
            let root = std::path::absolute(&self.project);
            match root.and_then(|root| Git::start(&root)) {
                Ok(git) => self.git = Some(git),
                Err(error) => self.message = format!("no Git: {error}"),
            }
        }
        self.git.is_some()
    }

    fn write_git(&mut self, action: GitAction) {
        if self.start_git() {
            self.message = WORKING.to_owned();
            self.ask_git(action);
        }
    }

    /// Shows what Git answered, in the panel when it has more than one line.
    fn hear_git(&mut self) {
        let Some(git) = &mut self.git else {
            return;
        };
        let message = git.poll();
        if std::mem::take(&mut git.pulled) {
            self.reload_changed();
        }
        let Some(message) = message else {
            return;
        };
        if self.message == WORKING {
            self.message.clear();
        }
        if message.contains('\n') {
            self.hover = Some(Hover::new("Git", message));
        } else {
            self.report(&message);
        }
    }

    fn ask_git(&mut self, action: GitAction) {
        let trusted = self.is_trusted();
        if let Some(git) = &mut self.git {
            git.ask(trusted, action);
        }
    }

    fn reread_git(&mut self) {
        let trusted = self.is_trusted();
        if let Some(git) = &mut self.git {
            git.reread(trusted);
        }
    }

    fn git_key(&mut self, key: Key) {
        let choice = match self.git.as_mut() {
            Some(git) => git.handle(key),
            None => git::Choice::Leave,
        };
        match choice {
            git::Choice::None => {}
            git::Choice::Open { path, line } if path.is_file() => match line {
                Some(line) => self.go_to(&path, line, 0),
                None => {
                    self.open_path(&path);
                }
            },
            git::Choice::Open { path, .. } => {
                self.message = format!("{} is not a file", path.display());
            }
            git::Choice::Ask(action) => self.ask_git(action),
            git::Choice::Refuse(reason) => self.message = reason.to_owned(),
            git::Choice::Reread => self.reread_git(),
            git::Choice::Leave => self.focus = Focus::Text,
            git::Choice::Close => {
                self.places_shown = false;
                self.focus = Focus::Text;
            }
        }
    }

    fn show_places(&mut self) {
        self.places_shown = true;
        self.git_listed = false;
        self.focus = Focus::Places;
    }

    fn places_key(&mut self, key: Key) {
        if self.git_listed {
            return self.git_key(key);
        }
        let choice = match self.places.as_mut() {
            Some(places) => places.handle(key),
            None => places::Choice::Leave,
        };
        match choice {
            places::Choice::None => {}
            places::Choice::Open { path, line, column } => {
                self.go_to(&path, line, column);
            }
            places::Choice::Leave => self.focus = Focus::Text,
            places::Choice::Close => {
                self.places_shown = false;
                self.focus = Focus::Text;
            }
        }
    }

    /// Draws the list and returns how soon it is worth asking again.
    fn view_places(&mut self) -> Option<(Pane, u16)> {
        let (rows, area) = (self.bottom_rows(), self.work_area());
        let focused = self.focus == Focus::Places;
        let explaining = self.is_explaining();
        let rect = Rect {
            row: area.rows.saturating_sub(rows),
            rows,
            ..area
        };
        let mut changes = None;
        if let Some(git) = &mut self.git {
            if self.places_shown && self.git_listed && !explaining && rows > 0 {
                let (visible, colors) = git.view(rows - 1, area.columns, focused);
                let shown = Pane {
                    colors,
                    lines: visible.lines,
                    selections: visible.selections,
                    ..pane(rect, &[git.title()], 0)
                };
                changes = Some((shown, 0));
            }
        }
        let Some(places) = self.places.as_mut() else {
            return changes;
        };
        // A hidden search goes on, because its queue would fill up otherwise.
        let report = places.poll();
        let refresh_ms = if places.is_searching() { REFRESH_MS } else { 0 };
        let shown = self.places_shown && !self.git_listed && !explaining && rows > 0;
        let shown = shown.then(|| {
            let visible = places.view(rows - 1, area.columns, focused);
            let shown = Pane {
                lines: visible.lines,
                selections: visible.selections,
                ..pane(rect, &[places.title()], 0)
            };
            (shown, refresh_ms)
        });
        if let Some(report) = report {
            self.report(&report);
        }
        shown.or(changes)
    }

    /// Whether something about the text at the cursor takes the place of the list and the terminal.
    fn is_explaining(&self) -> bool {
        self.hover.is_some() || self.completions.is_some()
    }

    fn view_completions(&mut self) -> Option<(Pane, u16)> {
        let (rows, area) = (self.bottom_rows(), self.work_area());
        let completions = self.completions.as_mut().filter(|_| rows > 0)?;
        let rect = Rect {
            row: area.rows - rows,
            rows,
            ..area
        };
        let visible = completions.view(rows - 1, area.columns);
        let shown = Pane {
            lines: visible.lines,
            selections: visible.selections,
            ..pane(rect, &[completions.title()], 0)
        };
        Some((shown, 0))
    }

    fn view_hover(&mut self) -> Option<(Pane, u16)> {
        let (rows, area) = (self.bottom_rows(), self.work_area());
        let hover = self.hover.as_mut().filter(|_| rows > 0)?;
        let rect = Rect {
            row: area.rows - rows,
            rows,
            ..area
        };
        let shown = Pane {
            lines: hover.view(rows - 1, area.columns),
            ..pane(rect, &[hover.title.to_owned()], 0)
        };
        Some((shown, 0))
    }

    fn view_palette(&mut self) -> Option<Pane> {
        let rows = PALETTE_ROWS.min(self.area.rows);
        let columns = PALETTE_COLUMNS.min(self.area.columns);
        let palette = self.palette.as_mut().filter(|_| rows > 1)?;
        let rect = Rect {
            row: (self.area.rows - rows) / 2,
            column: (self.area.columns - columns) / 2,
            rows,
            columns,
        };
        let (visible, colors) = palette.view(rows - 1, columns);
        Some(Pane {
            colors,
            lines: visible.lines,
            selections: visible.selections,
            ..pane(rect, &[palette.title()], 0)
        })
    }

    // Presentation

    fn begin(&mut self, size: ViewSize) {
        self.events = 0;
        self.disk_deadline = Instant::now() + self.disk_patience;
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

    /// The rows of the terminal or the list with a header: a third of the screen, or none when that
    /// is too small.
    fn bottom_rows(&self) -> usize {
        let rows = (self.area.rows / 3).max(4).min(self.area.rows / 2);
        let shown = self.terminal_shown || self.places_shown || self.is_explaining();
        if shown && rows > 1 {
            rows
        } else {
            0
        }
    }

    fn terminal_size(&self) -> ViewSize {
        ViewSize {
            rows: cells(self.bottom_rows().saturating_sub(1).max(1)),
            columns: cells(self.work_area().columns.max(1)),
        }
    }

    fn place(&self) -> Vec<(WindowId, Rect)> {
        let area = self.work_area();
        self.layout.place(Rect {
            rows: area.rows - self.bottom_rows(),
            ..area
        })
    }

    /// Draws the terminal and returns how soon it is worth asking again.
    fn view_terminal(&mut self, trace_id: u64) -> Option<(Pane, u16)> {
        let (rows, size, area) = (self.bottom_rows(), self.terminal_size(), self.work_area());
        let shown = rows > 0 && !self.places_shown && !self.is_explaining();
        let terminal = self.terminal.as_mut().filter(|_| shown)?;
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
                    cursors: if self.focus == Focus::Terminal {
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
                if self.focus == Focus::Terminal {
                    self.focus = Focus::Text;
                }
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

    fn view_window(&mut self, id: WindowId, rect: Rect) -> (Visible, Vec<ColoredSpan>) {
        let options = self.config.options();
        let window = self.windows.entry(id).or_default();
        let tab = &mut window.tabs[window.active];
        let document = self.documents.entry(tab.document).or_default();
        let syntax = self.highlighter.wait(tab.document, Duration::ZERO);
        let styler = &mut self.styler;
        tab.editor.options = options;
        let marks = self.language.as_ref().map(|l| l.marks(tab.document));
        let marks = marks.unwrap_or_default();
        let of = |severity, color| {
            let marks = marks.iter().filter(move |mark| mark.severity == severity);
            marks.map(move |mark| (mark.range.clone(), color))
        };
        // What comes later covers the rest, so an error is never hidden by a warning.
        let warnings = of(Severity::Warning, WARNING_COLOR);
        let problems = warnings.chain(of(Severity::Error, ERROR_COLOR));
        tab.editor.with_document(document, |editor| {
            let visible = editor.view(rect.rows - 1, rect.columns, |bytes| match syntax {
                Some(syntax) => styler
                    .styles(syntax, bytes, STYLE_PATIENCE)
                    .into_iter()
                    .map(|(range, style)| (range, wire_style(style)))
                    .collect(),
                None => Vec::new(),
            });
            let backgrounds = editor.backgrounds(rect.rows - 1, rect.columns, problems);
            (visible, backgrounds)
        })
    }

    fn answer(&mut self, trace_id: u64) -> EditorView {
        self.hear_language();
        self.hear_git();
        // After the keys, which clear older messages.
        self.receive_late_session(true);
        self.work_when_due();
        if self.is_between_commands() {
            self.report_failures(None);
        }
        self.protect();
        let wait = self.next_work();
        if !self.is_completing() {
            self.completions = None;
        }
        let mut panes = Vec::new();
        // First, because a terminal that ended gives its rows back.
        let terminal = self.view_terminal(trace_id);
        let bottom = self
            .view_places()
            .or(terminal)
            .or_else(|| self.view_hover())
            .or_else(|| self.view_completions());
        let mut refresh_ms = bottom.as_ref().map_or(0, |(_, refresh_ms)| *refresh_ms);
        let explorer_columns = self.explorer_columns();
        if let Some(explorer) = self.explorer.as_mut().filter(|_| explorer_columns > 0) {
            let rect = Rect {
                columns: explorer_columns,
                ..self.area
            };
            let visible = explorer.view(rect.rows - 1, rect.columns, self.focus == Focus::Explorer);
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
            let focused = id == self.focused && self.focus == Focus::Text;
            if self.highlight(id) {
                refresh_ms = REFRESH_MS;
            }
            let (visible, backgrounds) = self.view_window(id, rect);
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
                shown.colors = backgrounds;
                if focused {
                    shown.cursors = visible.cursors;
                }
            }
            panes.push(shown);
        }
        panes.extend(bottom.map(|(pane, _)| pane));
        // Also without room for the palette, because the walk goes on.
        let walking = self.palette.as_mut().is_some_and(Palette::poll);
        if let Some(palette) = self.view_palette() {
            for pane in &mut panes {
                pane.cursors.clear();
                clear_below(pane, &palette);
            }
            panes.push(palette);
        }
        // Rounded up, so the next request does not come just too early.
        let wait = wait.map_or(0, |wait| {
            u16::try_from(wait.as_millis()).map_or(u16::MAX, |ms| ms.saturating_add(1))
        });
        let language = self.language.as_ref().map_or(0, Servers::refresh_ms);
        let git = self.git.as_ref().map_or(0, Git::refresh_ms);
        let palette = if walking { REFRESH_MS } else { 0 };
        for wait in [wait, language, git, palette] {
            refresh_ms = match (refresh_ms, wait) {
                (0, wait) => wait,
                (refresh_ms, 0) => refresh_ms,
                (refresh_ms, wait) => refresh_ms.min(wait),
            };
        }
        let (line, column) = self.edit(|editor, _| editor.position());
        let tab = self.tab();
        let document = self.documents.get(&tab.document);
        let message = match (self.message.as_str(), tab.editor.message()) {
            ("", "") => self.problem_here().unwrap_or_default(),
            ("", message) | (message, _) => message,
        };
        EditorView {
            trace_id,
            version: document.map_or(0, |document| document.buffer().version()),
            panes,
            mode: if self.focus == Focus::Terminal {
                Mode::Terminal
            } else {
                tab.editor.mode()
            },
            title: document.map(title).unwrap_or_default(),
            dirty: document.is_some_and(Document::is_dirty),
            message: message.chars().take(MAX_COLUMNS.into()).collect(),
            command_line: tab.editor.command_line().to_owned(),
            line: line as u64,
            column: column as u64,
            exit: self.exit,
            refresh_ms,
        }
    }
}

/// Opens a document as it was left. A file that is gone and had no unsaved text is a problem.
fn open_saved(saved: SavedDocument) -> Result<Document, String> {
    let SavedDocument { path, unsaved } = saved;
    let on_disk = path.as_deref().map(Document::open);
    if let Some(unsaved) = unsaved {
        return Ok(match on_disk {
            // The text reached the file before the session did.
            Some(Ok(document)) if document.buffer().text() == unsaved.text => document,
            _ => Document::with_unsaved(path, &unsaved.text, unsaved.on_disk),
        });
    }
    match on_disk {
        None => Ok(Document::default()),
        Some(Ok(document)) if document.on_disk().is_none() => {
            Err(format!("{} is gone", title(&document)))
        }
        Some(document) => document.map_err(|error| error.to_string()),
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
/// A line of the problems list, and how it sorts.
fn problem(
    path: &Path,
    line: usize,
    column: usize,
    severity: Severity,
    message: &str,
) -> (usize, Match) {
    let (order, name) = match severity {
        Severity::Error => (0, "error"),
        Severity::Warning => (1, "warning"),
        Severity::Information => (2, "information"),
        Severity::Hint => (3, "hint"),
    };
    let found = Match {
        path: path.to_owned(),
        line,
        column,
        text: format!("{name}: {}", message.replace('\n', " ")),
    };
    (order, found)
}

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

/// Blanks the text of `pane` below `top` and its separator, because the UI draws all text.
fn clear_below(pane: &mut Pane, top: &Pane) {
    let rows = top.row..top.row + top.rows;
    let columns = top.column.saturating_sub(1)..top.column + top.columns;
    let texts = std::iter::once(&mut pane.header).chain(&mut pane.lines);
    for (row, text) in (pane.row..).zip(texts) {
        if rows.contains(&row) {
            let cells = (pane.column..).zip(text.chars());
            let shown = cells.map(|(at, c)| if columns.contains(&at) { ' ' } else { c });
            *text = shown.collect();
        }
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

    /// A command that waits only shortly for a disk that will not answer.
    #[cfg(unix)]
    fn command_on_slow_disk(workspace: &mut Workspace, line: &str) -> EditorView {
        let patience = workspace.disk_patience;
        workspace.disk_patience = Duration::from_millis(100);
        let view = command(workspace, line);
        workspace.disk_patience = patience;
        view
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

    /// A number below `limit` from a fixed sequence, so a failure repeats.
    fn next(seed: &mut u64, limit: usize) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed % limit as u64) as usize
    }

    #[test]
    fn any_keys_leave_a_view_that_fits_and_text_that_undoes() -> TestResult {
        const TYPED: [&str; 59] = [
            "h",
            "j",
            "k",
            "l",
            "w",
            "b",
            "e",
            "0",
            "^",
            "$",
            "gg",
            "G",
            "n",
            "N",
            "i",
            "a",
            "I",
            "A",
            "o",
            "O",
            "v",
            "V",
            "x",
            "d",
            "dd",
            "D",
            "c",
            "cc",
            "C",
            "y",
            "yy",
            "p",
            "P",
            "u",
            "2",
            "3",
            "9",
            "gt",
            "gT",
            "/a",
            "/zz",
            "(",
            "\u{e9}",
            "e\u{301}",
            "\u{4e2d}",
            "\t",
            ":q",
            ":q!",
            ":sp",
            ":vs",
            ":e!",
            ":e b.rs",
            ":vs b.rs",
            ":s/a/bb/g",
            ":%s/a//g",
            ":%s/b/a a/",
            ":nope",
            " ",
            ":grep a",
        ];
        const CODES: [KeyCode; 13] = [
            KeyCode::Enter,
            KeyCode::Escape,
            KeyCode::Tab,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
        ];
        let directory = directory("workspace-any-keys")?;
        let text = "fn a() {\r\n\tlet \u{4e2d}\u{6587} = \"a a\"; // e\u{301}\n}\n\n  b a\n";
        for name in ["a.rs", "b.rs"] {
            fs::write(directory.join(name), text)?;
        }
        let real = directory.join("b.rs").display().to_string();
        for run in 1..=20_u64 {
            let mut seed = run.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            // Beside the project, where the keys cannot open it.
            let state = directory.with_extension("state");
            let mut workspace = start(&state);
            open(&mut workspace, &directory);
            open(&mut workspace, &directory.join("a.rs"));
            let mut exited = false;
            let (mut pressed, mut in_command) = (Vec::new(), false);
            for _ in 0..150 {
                let size = ViewSize {
                    rows: [1, 2, 5, 12, 40][next(&mut seed, 5)],
                    columns: [1, 9, 30, 100][next(&mut seed, 4)],
                };
                let (code, text, ctrl) = match next(&mut seed, 10) {
                    // Most command lines are run before other keys change them.
                    0..=7 if in_command => (KeyCode::Enter, "", false),
                    0..=5 => (KeyCode::Text, TYPED[next(&mut seed, TYPED.len())], false),
                    6 => (
                        KeyCode::Text,
                        ["e", "n", "r", "w"][next(&mut seed, 4)],
                        true,
                    ),
                    7 => (KeyCode::Escape, "", false),
                    _ => (CODES[next(&mut seed, CODES.len())], "", false),
                };
                // These could reach files outside the test: a new explorer shows the working
                // directory, and a shortened command can become `:w`.
                let outside = ctrl && text == "e" && workspace.explorer.is_none()
                    || code == KeyCode::Backspace && in_command;
                if outside {
                    continue;
                }
                let text = text.replace("b.rs", &real);
                pressed.push(format!("{code:?} {text:?} {ctrl}"));
                let view = workspace.key(&KeyRequest {
                    trace_id: 1,
                    size,
                    code,
                    text,
                    ctrl,
                });
                in_command = view.mode == Mode::Command;
                exited |= view.exit;
                for pane in &view.panes {
                    let room = usize::from(pane.rows.saturating_sub(1));
                    let width = usize::from(pane.columns);
                    let fits = pane.row + pane.rows <= size.rows
                        && pane.column + pane.columns <= size.columns
                        && pane.lines.len() <= room
                        && pane.lines.iter().all(|line| line.chars().count() <= width)
                        && pane
                            .cursors
                            .iter()
                            .all(|c| usize::from(c.row) < room && usize::from(c.start) <= width);
                    assert!(fits, "run {run}: {pane:?} in {size:?} after {pressed:?}");
                }
            }
            let texts = |workspace: &Workspace| -> Vec<_> {
                let documents = workspace.documents.values();
                documents
                    .map(|d| (d.is_dirty(), d.buffer().text()))
                    .collect()
            };
            if !exited {
                // Nothing stores the session on the way out, as when the core is killed.
                let before = texts(&workspace);
                workspace.store = None;
                let mut recovered = start(&state);
                open(&mut recovered, &directory);
                assert_eq!(texts(&recovered), before, "run {run} after {pressed:?}");
            }
            let _ = fs::remove_dir_all(&state);
            for document in workspace.documents.values_mut() {
                while document.undo().is_ok() {}
                let undone = document.buffer().text();
                let on_disk = document.path().filter(|path| path.exists());
                let original = on_disk.map_or(Ok(String::new()), fs::read_to_string)?;
                assert_eq!(undone, original, "run {run} after {pressed:?}");
            }
        }
        fs::remove_dir_all(directory)?;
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
    fn hostile_text_does_not_hold_up_an_answer() -> TestResult {
        let directory = directory("workspace-hostile")?;
        let path = directory.join("a.md");
        std::fs::write(&path, "**a *b ".repeat(5_000))?;
        let mut workspace = Workspace::default();
        command(&mut workspace, &format!(":e {}", path.display()));
        loop {
            let started = Instant::now();
            let view = poll(&mut workspace);
            let took = started.elapsed();
            assert!(took < Duration::from_secs(2), "{took:?}");
            if view.refresh_ms == 0 {
                break;
            }
        }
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
             nvide.keymap.set('n', 'Z', function() print(string.rep('é', 100000)) end)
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
        // No text is longer than the widest window.
        let view = press(&mut workspace, KeyCode::Text, "Z");
        assert_eq!(view.message, "é".repeat(MAX_COLUMNS.into()));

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
    fn edits_of_a_server_stay_in_the_project_and_go_before_handlers() -> TestResult {
        let root = directory("workspace-edits")?;
        let project = root.join("project");
        fs::create_dir_all(&project)?;
        fs::write(
            root.join("init.lua"),
            "nvide.autocmd('BufOpen', function(e) nvide.cmd('s/let/xlet/') end)",
        )?;
        for path in ["secret.txt", "project/a.txt", "project/b.txt"] {
            fs::write(root.join(path), "let old = 1;\n")?;
        }
        let mut workspace = Workspace::new(Config::load(Some(root.clone())));
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        let rename = |path: &Path| FileEdit {
            path: path.display().to_string(),
            version: 0,
            length: 13,
            edits: vec![nvide_ipc::schema::TextEdit {
                start: 4,
                end: 7,
                text: "new".to_owned(),
            }],
        };
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret.txt"), project.join("sub"))?;
        let outside = [
            project.join("../secret.txt"),
            project.join("sub/none"),
            #[cfg(unix)]
            project.join("sub"),
        ];
        for path in outside {
            // All or nothing, so the file before it stays closed too.
            let files = [rename(&project.join("a.txt")), rename(&path)];
            let result = workspace.apply_files(Question::Rename, &files);
            let refused = result.is_err_and(|reason| reason.contains("outside the project"));
            assert!(refused, "{}", path.display());
            assert_eq!(workspace.documents.len(), 1);
        }

        // Opening `a.txt` for the edits raises a handler, which changes the shown `b.txt`. That
        // comes after the edits, which were made for the old text.
        let path = project.join("b.txt");
        command(&mut workspace, &format!(":e {}", path.display()));
        press(&mut workspace, KeyCode::Text, "u");
        let files = [rename(&path), rename(&project.join("a.txt"))];
        workspace.apply_files(Question::Rename, &files)?;
        let view = poll(&mut workspace);
        assert_eq!(view.panes[1].lines[0], "xlet new = 1;");
        command(&mut workspace, ":e!");
        let view = press(&mut workspace, KeyCode::Text, "u");
        assert_eq!(
            (view.panes[1].lines[0].as_str(), view.dirty),
            ("let old = 1;", false)
        );

        // A file without a server that changed on the disk is not what the server saw.
        fs::write(project.join("b.txt"), "old let = 1;\n")?;
        let files = [rename(&project.join("b.txt"))];
        assert!(workspace.apply_files(Question::Rename, &files).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn a_save_is_refused_when_its_handlers_cannot_run() -> TestResult {
        let directory = directory("workspace-many-saves")?;
        std::fs::write(
            directory.join("init.lua"),
            "nvide.autocmd('BufOpen', function() end)
                 local opened = 0
                 nvide.autocmd('BufWritePre', function()
                   opened = opened + 1
                   nvide.cmd('e [[root]]/open-' .. opened)
                   return false, {}
                 end)
                 nvide.keymap.set('n', 'Q', function()
                   for number = 1, 40 do nvide.cmd('w [[root]]/saved-' .. number) end
                 end)"
                .replace(
                    "[[root]]",
                    &directory.display().to_string().replace('\\', "/"),
                ),
        )?;
        let mut workspace = Workspace::new(Config::load(Some(directory.clone())));
        let view = press(&mut workspace, KeyCode::Text, "Q");
        assert!(!view.exit);
        let message = &workspace.message;
        assert!(message.contains("handlers did not run"), "{message}");
        assert_eq!(std::fs::read_dir(&directory)?.count(), 1, "only init.lua");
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
        // A disk that takes two seconds for these saves ends it as well.
        if !view.message.contains(STILL_WRITING) {
            assert_eq!(view.message.matches("too many autocmd events").count(), 1);
            assert!(path.exists());
        }
        assert!(!view.exit);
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
    fn a_file_with_two_names_is_one_document() -> TestResult {
        let directory = directory("workspace-names")?;
        fs::create_dir_all(directory.join("sub"))?;
        fs::write(directory.join("a.txt"), "one\n")?;
        let mut workspace = Workspace::default();
        open(&mut workspace, &directory.join("a.txt"));
        press(&mut workspace, KeyCode::Text, "x");
        let view = open(
            &mut workspace,
            &directory.join("sub").join("..").join("a.txt"),
        );
        assert_eq!((view.panes[0].lines[0].as_str(), view.dirty), ("ne", true));
        assert_eq!(workspace.documents.len(), 1);

        // Two names that do not exist yet are two documents.
        open(&mut workspace, &directory.join("b.txt"));
        open(&mut workspace, &directory.join("c.txt"));
        assert_eq!(workspace.documents.len(), 3);
        fs::remove_dir_all(directory)?;
        Ok(())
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

    #[test]
    fn the_palette_covers_the_center_and_types_its_entries() -> TestResult {
        let directory = directory("workspace-palette")?;
        fs::write(directory.join("a-name-that-reaches-below.txt"), "")?;
        let mut workspace = Workspace::default();
        let before = open(&mut workspace, &directory);
        let toggle = |workspace: &mut Workspace| send(workspace, KeyCode::Text, "P", true);

        toggle(&mut workspace);
        let view = walked(&mut workspace, SIZE)?;
        let (palette, below) = view.panes.split_last().ok_or("no panes")?;
        assert_eq!(palette.header, " commands (34) ");
        let place = (palette.row, palette.column, palette.rows, palette.columns);
        assert_eq!(place, (0, 10, 10, 60));
        assert_eq!(palette.colors.len(), 9);
        let covered = below[0].lines.iter().chain([&below[0].header]);
        for text in covered {
            assert!(text.chars().skip(9).all(|c| c == ' '), "{text:?}");
        }
        let view = press(&mut workspace, KeyCode::Escape, "");
        assert_eq!(view.panes, before.panes);

        toggle(&mut workspace);
        press(&mut workspace, KeyCode::Text, "ctrl-e");
        let view = press(&mut workspace, KeyCode::Enter, "");
        assert!(workspace.explorer.is_none() && view.panes.len() == 1);

        toggle(&mut workspace);
        press(&mut workspace, KeyCode::Text, ":e");
        let view = press(&mut workspace, KeyCode::Enter, "");
        assert_eq!(
            (view.mode, view.command_line.as_str()),
            (Mode::Command, ":e ")
        );
        // Neither on the command line nor after an operator.
        assert_eq!(toggle(&mut workspace).panes.len(), 1);
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "d");
        assert_eq!(toggle(&mut workspace).panes.len(), 1);
        fs::remove_dir_all(directory)?;
        Ok(())
    }

    /// Asks as often as the answers want, until the walk of the palette ended.
    fn walked(workspace: &mut Workspace, size: ViewSize) -> Result<EditorView, String> {
        for _ in 0..2_000 {
            let view = workspace.view(&ViewRequest {
                trace_id: 3,
                size,
                close: false,
            });
            if view.refresh_ms == 0 {
                return Ok(view);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("the walk did not end".to_owned())
    }

    #[test]
    fn the_palette_opens_files_of_the_project() -> TestResult {
        let (state, project) = project("workspace-palette-files")?;
        let mut workspace = Workspace::default();
        open(&mut workspace, &project);
        send(&mut workspace, KeyCode::Text, "P", true);
        press(&mut workspace, KeyCode::Text, "b.tx");
        // The walk is followed to its end without room for the palette.
        let size = ViewSize {
            rows: 1,
            columns: 81,
        };
        walked(&mut workspace, size)?;
        assert!(workspace.palette.as_mut().is_some_and(|p| !p.poll()));
        let view = poll(&mut workspace);
        let palette = view.panes.last().ok_or("no panes")?;
        assert_eq!(palette.header, " commands and files: b.tx (1) ");
        assert_eq!(palette.lines, ["b.txt"]);

        let view = press(&mut workspace, KeyCode::Enter, "");
        assert_eq!((view.title.as_str(), view.panes.len()), ("b.txt", 2));
        assert!(workspace.palette.is_none() && workspace.focus == Focus::Text);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    fn open(workspace: &mut Workspace, path: &Path) -> EditorView {
        workspace.open(&OpenRequest {
            trace_id: 1,
            size: SIZE,
            path: path.display().to_string(),
        })
    }

    /// A project with `a.txt` and `b.txt`, and a directory for sessions beside it.
    fn project(name: &str) -> std::io::Result<(PathBuf, PathBuf)> {
        let root = directory(name)?;
        let project = root.join("project");
        fs::create_dir_all(&project)?;
        fs::write(project.join("a.txt"), "one\ntwo\nthree\n")?;
        fs::write(project.join("b.txt"), "bee\n")?;
        Ok((root.join("state"), project))
    }

    fn start(state: &Path) -> Workspace {
        Workspace::default().with_sessions(Some(state.to_owned()))
    }

    /// Ends as if the process was killed right after the session was stored.
    fn crash(mut workspace: Workspace) {
        workspace.store_session();
    }

    fn poll(workspace: &mut Workspace) -> EditorView {
        workspace.view(&ViewRequest {
            trace_id: 2,
            size: SIZE,
            close: false,
        })
    }

    #[test]
    fn a_project_search_lists_places_and_opens_them() -> TestResult {
        let (state, project) = project("workspace-search")?;
        let mut workspace = Workspace::default();
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        let found = |workspace: &mut Workspace| {
            for _ in 0..2_000 {
                let view = poll(workspace);
                if !view.message.is_empty() {
                    return view;
                }
                assert!(view.refresh_ms > 0, "{view:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
            poll(workspace)
        };
        command(&mut workspace, ":grep EE");
        assert_eq!(found(&mut workspace).message, "not found: EE");
        press(&mut workspace, KeyCode::Escape, "");
        command(&mut workspace, ":grep ee");
        let view = found(&mut workspace);
        assert_eq!(view.message, "2 matches");
        let list = &view.panes[2];
        assert_eq!(list.header, " search: ee (2) ");
        assert_eq!(list.lines, ["a.txt:3: three", "b.txt:1: bee"]);
        assert_eq!(list.selections.len(), 1);
        assert!(view.panes[1].cursors.is_empty());

        // Opening goes to the match and leaves the list on the screen.
        let view = press(&mut workspace, KeyCode::Enter, "");
        assert_eq!(
            (view.title.as_str(), view.line, view.column),
            ("a.txt", 3, 4)
        );
        assert!(view.panes[2].selections.is_empty() && view.panes[1].cursors.len() == 1);

        // Unsaved text is searched, not the file under it.
        press(&mut workspace, KeyCode::Text, "ccqueer");
        press(&mut workspace, KeyCode::Escape, "");
        command(&mut workspace, ":grep ee");
        assert_eq!(found(&mut workspace).panes[2].lines[0], "a.txt:3: queer");
        press(&mut workspace, KeyCode::Down, "");
        let view = press(&mut workspace, KeyCode::Enter, "");
        assert_eq!((view.title.as_str(), view.column), ("b.txt", 2));

        assert_eq!(choose(&mut workspace, "j").panes[2].selections.len(), 1);
        assert_eq!(press(&mut workspace, KeyCode::Text, "q").panes.len(), 2);
        assert_eq!(command(&mut workspace, ":grep").panes.len(), 3);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[test]
    fn a_normal_exit_restores_windows_tabs_and_cursors_without_discarded_text() -> TestResult {
        let (state, project) = project("session-exit")?;
        let mut workspace = start(&state);
        let view = open(&mut workspace, &project);
        assert_eq!((view.panes.len(), view.message.as_str()), (2, ""));
        press(&mut workspace, KeyCode::Escape, "");
        command(
            &mut workspace,
            &format!(":e {}", project.join("a.txt").display()),
        );
        press(&mut workspace, KeyCode::Text, "jl");
        command(
            &mut workspace,
            &format!(":vs {}", project.join("b.txt").display()),
        );
        choose(&mut workspace, "h");
        press(&mut workspace, KeyCode::Text, "x");
        assert!(command(&mut workspace, ":qa!").exit);
        drop(workspace);

        let mut workspace = start(&state);
        let view = open(&mut workspace, &project);
        let headers: Vec<_> = view.panes.iter().map(|p| p.header.as_str()).collect();
        assert_eq!(headers, [" project ", " a.txt ", " b.txt "]);
        assert_eq!((view.line, view.column, view.dirty), (2, 2, false));
        assert_eq!(
            view.panes[1].cursors.len(),
            1,
            "the same window has the focus"
        );
        assert_eq!(view.panes[1].lines[1], "two");

        // A file that is gone takes its window along.
        assert!(command(&mut workspace, ":qa").exit);
        drop(workspace);
        fs::remove_file(project.join("a.txt"))?;
        let view = open(&mut start(&state), &project);
        assert_eq!((view.panes.len(), view.title.as_str()), (2, "b.txt"));
        assert!(view.message.contains("a.txt is gone"), "{}", view.message);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[test]
    fn unsaved_text_survives_a_crash_and_never_overwrites_a_newer_file() -> TestResult {
        let (state, project) = project("session-crash")?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "inameless");
        press(&mut workspace, KeyCode::Escape, "");
        for name in ["a.txt", "b.txt"] {
            command(
                &mut workspace,
                &format!(":e {}", project.join(name).display()),
            );
            press(&mut workspace, KeyCode::Text, "x");
        }
        crash(workspace);
        fs::write(project.join("b.txt"), "newer\n")?;

        let mut workspace = start(&state);
        let view = open(&mut workspace, &project);
        assert!(view.panes[1]
            .header
            .ends_with(" Untitled +  a.txt +  b.txt + "));
        assert!(
            view.message.contains("b.txt: changed on disk"),
            "{}",
            view.message
        );
        assert_eq!((view.panes[1].lines[0].as_str(), view.dirty), ("ee", true));
        let view = command(&mut workspace, ":w");
        assert!(view.message.contains("changed on disk"), "{}", view.message);
        assert_eq!(fs::read_to_string(project.join("b.txt"))?, "newer\n");

        press(&mut workspace, KeyCode::Text, "gT");
        command(&mut workspace, ":w");
        assert_eq!(
            fs::read_to_string(project.join("a.txt"))?,
            "ne\ntwo\nthree\n"
        );
        let view = press(&mut workspace, KeyCode::Text, "gT");
        assert_eq!((view.title.as_str(), view.dirty), ("Untitled", true));
        assert_eq!(view.panes[1].lines, ["nameless"]);
        let view = command(&mut workspace, ":w");
        assert!(view.message.contains("no file name"), "{}", view.message);
        // Windows removes no file that is still locked.
        drop(workspace);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[test]
    fn a_damaged_log_is_reported_and_text_that_reached_the_file_is_saved() -> TestResult {
        let (state, project) = project("session-log")?;
        let mut workspace = start(&state);
        open(&mut workspace, &project.join("a.txt"));
        press(&mut workspace, KeyCode::Text, "x");
        press(&mut workspace, KeyCode::Text, "x");
        // Killed without a word, so the last edit is only in the log.
        drop(workspace);
        let entries = fs::read_dir(&state)?.collect::<Result<Vec<_>, _>>()?;
        let mut paths = entries.iter().map(|entry| entry.path());
        let is_log = |path: &PathBuf| path.extension().is_some_and(|name| name == "1");
        let log = paths.find(is_log).ok_or("no log")?;
        let mut bytes = fs::read(&log)?;
        *bytes.last_mut().ok_or("an empty log")? ^= 1;
        fs::write(&log, bytes)?;

        let mut workspace = start(&state);
        let view = open(&mut workspace, &project.join("a.txt"));
        assert_eq!((view.panes[0].lines[0].as_str(), view.dirty), ("ne", true));
        let expected = "the last changes could not be read and are kept in";
        assert!(view.message.contains(expected), "{}", view.message);
        crash(workspace);

        // As after a crash between saving and storing that it is saved.
        fs::write(project.join("a.txt"), "ne\ntwo\nthree\n")?;
        let mut workspace = start(&state);
        let view = open(&mut workspace, &project.join("a.txt"));
        assert_eq!((view.panes[0].lines[0].as_str(), view.dirty), ("ne", false));

        // Unix removes a directory that is in use, and then nothing can be stored.
        #[cfg(unix)]
        {
            fs::remove_dir_all(&state)?;
            let path = project.join("b.txt");
            let view = command(&mut workspace, &format!(":e {}", path.display()));
            let expected = "changes are not protected";
            assert!(view.message.contains(expected), "{}", view.message);
        }
        drop(workspace);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    /// Looks as the window does without a key, for longer than two timed snapshots.
    #[cfg(unix)]
    fn wait_and_poll(workspace: &mut Workspace) {
        let started = Instant::now();
        while started.elapsed() < 2 * STORE_AFTER_IDLE + Duration::from_millis(300) {
            assert!(poll(workspace).refresh_ms > 0);
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    #[test]
    fn timed_snapshots_wait_while_the_disk_creates_no_file() -> TestResult {
        let (state, project) = project("session-growth")?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        let entries = fs::read_dir(&state)?.collect::<Result<Vec<_>, _>>()?;
        let mut paths = entries.iter().map(|entry| entry.path());
        let file = paths.find(|path| path.extension().is_some_and(|name| name == "1"));
        let file = file.ok_or("no session file")?;
        let next = file.with_extension("2");
        let made = std::process::Command::new("mkfifo").arg(next).status()?;
        assert!(made.success());
        press(&mut workspace, KeyCode::Text, "ix");
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "xuu");
        // Long enough to be replaced, which the pipe holds up.
        while !workspace.store.as_mut().is_some_and(Store::is_waiting) {
            press(&mut workspace, KeyCode::Text, "99999p");
            press(&mut workspace, KeyCode::Text, "u");
        }
        press(&mut workspace, KeyCode::Text, "99999p");
        press(&mut workspace, KeyCode::Text, "0iz");
        let before = fs::metadata(&file)?.len();
        wait_and_poll(&mut workspace);
        assert_eq!(fs::metadata(&file)?.len(), before);
        drop(workspace);
        let view = open(&mut start(&state), &project);
        assert!(view.dirty, "{view:?}");
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    /// Starts with the lock file as a pipe, so that the session comes only when someone reads that.
    #[cfg(target_os = "linux")]
    fn start_busy(
        state: &Path,
        project: &Path,
    ) -> Result<(Workspace, EditorView, PathBuf), Box<dyn std::error::Error>> {
        let entries = fs::read_dir(state)?.collect::<Result<Vec<_>, _>>()?;
        let mut paths = entries.iter().map(|entry| entry.path());
        let lock = paths.find(|path| path.extension().is_some_and(|name| name == "lock"));
        let lock = lock.ok_or("no lock file")?;
        fs::remove_file(&lock)?;
        let made = std::process::Command::new("mkfifo").arg(&lock).status()?;
        assert!(made.success());
        let mut workspace = start(state);
        let started = Instant::now();
        let view = open(&mut workspace, project);
        assert!(started.elapsed() < Duration::from_secs(4));
        let expected = "changes are not protected: the disk is busy";
        assert!(view.message.contains(expected), "{}", view.message);
        Ok((workspace, view, lock))
    }

    /// Lets the session come, and gives its thread time to read it.
    #[cfg(target_os = "linux")]
    fn let_come(lock: &Path) -> TestResult {
        let _reader = fs::File::open(lock)?;
        std::thread::sleep(Duration::from_millis(200));
        fs::remove_file(lock)?;
        fs::write(lock, "")?;
        Ok(())
    }

    /// Asks for a view only when the last answer says so, as the window does, until the session
    /// is there.
    #[cfg(target_os = "linux")]
    fn look(workspace: &mut Workspace, mut view: EditorView) -> EditorView {
        for _ in 0..100 {
            if !workspace.stored.is_empty() {
                break;
            }
            assert!(view.refresh_ms > 0, "nobody looks again: {view:?}");
            std::thread::sleep(Duration::from_millis(view.refresh_ms.into()));
            view = poll(workspace);
        }
        assert!(!workspace.stored.is_empty());
        assert!(!view.message.contains(UNPROTECTED), "{}", view.message);
        view
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_that_opens_late_is_taken_when_nobody_types() -> TestResult {
        let (state, project) = project("session-late")?;
        drop(open(&mut start(&state), &project));
        for entry in fs::read_dir(&state)? {
            let path = entry?.path();
            if path.extension().is_some_and(|name| name == "1") {
                fs::remove_file(path)?;
            }
        }
        // There was no session, so what is typed meanwhile is kept from then on.
        let (mut workspace, _, lock) = start_busy(&state, &project)?;
        press(&mut workspace, KeyCode::Escape, "");
        let view = press(&mut workspace, KeyCode::Text, "ifirst");
        assert!(view.message.contains("not protected"), "{}", view.message);
        let_come(&lock)?;
        look(&mut workspace, view);
        drop(workspace);
        let mut workspace = start(&state);
        assert_eq!(open(&mut workspace, &project).panes[1].lines, ["first"]);
        drop(workspace);

        // Nobody presses a key, and the session is restored.
        let (mut workspace, view, lock) = start_busy(&state, &project)?;
        let_come(&lock)?;
        workspace.focus = Focus::Terminal;
        assert_eq!(look(&mut workspace, view).panes[1].lines, ["first"]);
        assert_eq!(workspace.focus, Focus::Terminal);
        drop(workspace);

        // It does not come under the fingers of someone who is about to type.
        let (mut workspace, _, lock) = start_busy(&state, &project)?;
        press(&mut workspace, KeyCode::Escape, "");
        let_come(&lock)?;
        for (code, keys, ctrl) in [
            (KeyCode::Text, "i", false),
            (KeyCode::Text, "2", false),
            (KeyCode::Text, "d", false),
            (KeyCode::Text, "w", true),
            (KeyCode::Text, "P", true),
        ] {
            send(&mut workspace, code, keys, ctrl);
            assert!(poll(&mut workspace).refresh_ms > 0);
            assert!(workspace.store.is_none(), "{keys}");
            press(&mut workspace, KeyCode::Escape, "");
        }
        let view = press(&mut workspace, KeyCode::Text, "l");
        assert!(workspace.store.is_none(), "a key is for the text before");
        assert_eq!(look(&mut workspace, view).panes[1].lines, ["first"]);
        drop(workspace);

        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_late_session_mixes_with_no_other_text() -> TestResult {
        let (state, project) = project("session-late-text")?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "ifirst");
        drop(workspace);

        // Servers and colors know a document by its number and version. The restored text has
        // both of the file that was opened meanwhile, unless it gets a number of its own.
        let path = project.join("a.rs");
        fs::write(&path, "fn a() {}\n// text\n")?;
        let line = format!(":e {}", path.display());
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        command(&mut workspace, &line);
        press(&mut workspace, KeyCode::Text, "ddp");
        drop(workspace);
        let (mut workspace, _, lock) = start_busy(&state, &project)?;
        press(&mut workspace, KeyCode::Escape, "");
        command(&mut workspace, &line);
        // Its colors are there, as for a file that was looked at.
        let mut view = poll(&mut workspace);
        while view.refresh_ms == REFRESH_MS {
            view = poll(&mut workspace);
        }
        let_come(&lock)?;
        let view = look(&mut workspace, view);
        assert_eq!(view.panes[1].lines[..2], ["// text", "fn a() {}"]);
        assert!(view.message.contains("came late"), "{}", view.message);
        let comment = |view: &EditorView| {
            let first = view.panes[1].styles.first();
            first.is_some_and(|(span, style)| span.row == 0 && *style == Style::Comment)
        };
        let mut view = view;
        for _ in 0..1_000 {
            if comment(&view) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            view = poll(&mut workspace);
        }
        assert!(comment(&view), "{:?}", view.panes[1].styles);
        press(&mut workspace, KeyCode::Text, "u");
        command(&mut workspace, ":w");
        drop(workspace);

        // Both texts stay, the one on the screen and the one that came too late.
        let (mut workspace, _, lock) = start_busy(&state, &project)?;
        press(&mut workspace, KeyCode::Escape, "");
        press(&mut workspace, KeyCode::Text, "isecon");
        let_come(&lock)?;
        // The answer to the key that brings it says so.
        let mut view = press(&mut workspace, KeyCode::Text, "d");
        for key in [KeyCode::Backspace, KeyCode::Text].iter().cycle().take(200) {
            if view.message.contains("came too late") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            view = press(&mut workspace, *key, "d");
        }
        assert!(view.message.contains("came too late"), "{}", view.message);
        let typed = view.panes[1].lines.clone();
        assert!(typed[0].starts_with("secon"), "{typed:?}");
        look(&mut workspace, view.clone());
        drop(workspace);
        let kept = view.message.rsplit(" kept as ").next().ok_or("no name")?;
        let kept = kept.split(';').next().unwrap_or(kept);
        assert!(fs::read_to_string(kept)?.contains("first"), "{kept}");
        let mut workspace = start(&state);
        assert_eq!(open(&mut workspace, &project).panes[1].lines, typed);
        drop(workspace);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    /// A pipe makes whoever creates the file wait, as a busy disk does.
    #[cfg(unix)]
    #[test]
    fn a_busy_disk_is_reported_at_the_start_and_does_not_stop_typing() -> TestResult {
        let (state, project) = project("session-busy")?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        drop(workspace);
        let entries = fs::read_dir(&state)?.collect::<Result<Vec<_>, _>>()?;
        let mut paths = entries.iter().map(|entry| entry.path());
        let file = paths.find(|path| path.extension().is_some_and(|name| name == "1"));
        let file = file.ok_or("no session file")?;
        fs::remove_file(&file)?;
        let made = std::process::Command::new("mkfifo").arg(&file).status()?;
        assert!(made.success());

        let mut workspace = start(&state);
        let started = Instant::now();
        let view = open(&mut workspace, &project);
        let expected = "changes are not protected: the disk is busy";
        assert!(view.message.contains(expected), "{}", view.message);
        assert!(started.elapsed() < Duration::from_secs(4));
        press(&mut workspace, KeyCode::Escape, "");
        let started = Instant::now();
        press(&mut workspace, KeyCode::Text, "i");
        for _ in 0..20 {
            press(&mut workspace, KeyCode::Text, "a");
        }
        assert!(started.elapsed() < Duration::from_secs(1));

        // The disk goes on, and the next look stores the session without a key.
        assert!(workspace.stored.is_empty());
        wait_and_poll(&mut workspace);
        let reader = fs::File::open(&file)?;
        for _ in 0..1_000 {
            if !workspace.stored.is_empty() {
                break;
            }
            let view = poll(&mut workspace);
            assert!(view.refresh_ms > 0);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!workspace.stored.is_empty());
        drop((reader, workspace));
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[test]
    fn a_single_file_keeps_a_session_only_after_a_crash() -> TestResult {
        let (state, project) = project("session-file")?;
        let path = project.join("a.txt");
        let mut workspace = start(&state);
        open(&mut workspace, &path);
        press(&mut workspace, KeyCode::Text, "jx");
        // A second editor works on its own.
        let view = open(&mut start(&state), &path);
        assert!(view.message.contains("another NVide") && !view.dirty);
        crash(workspace);

        let mut workspace = start(&state);
        let view = open(&mut workspace, &path);
        assert_eq!((view.line, view.dirty), (2, true));
        assert_eq!(view.panes[0].header, " a.txt + ");
        assert!(command(&mut workspace, ":q!").exit);
        drop(workspace);
        // A slow disk can still remove the session.
        for _ in 0..1_000 {
            let files = fs::read_dir(&state)?.collect::<Result<Vec<_>, _>>()?;
            if files.len() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let view = open(&mut start(&state), &path);
        assert_eq!(
            (view.line, view.dirty, view.message.as_str()),
            (1, false, "")
        );
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    /// Replaces a file by a pipe, which holds a forced save up until someone reads it.
    #[cfg(unix)]
    fn block(path: &Path) -> TestResult {
        let _ = fs::remove_file(path);
        let made = std::process::Command::new("mkfifo").arg(path).status()?;
        assert!(made.success());
        Ok(())
    }

    /// Asks for views as the window does until no document is being saved.
    #[cfg(unix)]
    fn wait_for_save(workspace: &mut Workspace, mut view: EditorView) -> EditorView {
        for _ in 0..100 {
            if !workspace.documents.values().any(Document::is_saving) {
                break;
            }
            assert!(view.refresh_ms > 0, "nobody looks again: {view:?}");
            std::thread::sleep(Duration::from_millis(view.refresh_ms.into()));
            view = poll(workspace);
        }
        assert!(!workspace.documents.values().any(Document::is_saving));
        view
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_save_is_reported_and_finished_later() -> TestResult {
        let (state, project) = project("slow-save")?;
        let config = state.with_file_name("config");
        fs::create_dir_all(&config)?;
        let handlers = "nvide.autocmd('BufWritePost', function(e) print('wrote it') end)
             nvide.autocmd('BufWritePre', function(e) print('begins') end)
             nvide.keymap.set('n', 'Qq', ':w<CR>')";
        fs::write(config.join("init.lua"), handlers)?;
        let path = project.join("a.txt");
        let mut workspace = Workspace::new(Config::load(Some(config)));
        open(&mut workspace, &path);
        press(&mut workspace, KeyCode::Text, "Q");
        assert!(!workspace.is_between_commands(), "a mapping has begun");
        press(&mut workspace, KeyCode::Escape, "");
        assert!(workspace.is_between_commands());
        press(&mut workspace, KeyCode::Text, "x");
        block(&path)?;
        let started = Instant::now();
        // `:wq`, which has no form that overwrites a pipe.
        workspace.disk_deadline = started + DISK_PATIENCE;
        workspace.run(Effect::Save {
            path: None,
            force: true,
            then_close: true,
        });
        let view = poll(&mut workspace);
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(view.dirty && !view.exit, "{view:?}");
        assert!(view.message.contains(STILL_WRITING), "{}", view.message);
        assert!(!view.message.contains("saved") && !view.message.contains("wrote"));

        // Nothing gives the text up or lets an old one win.
        for line in [":w!", ":e!", ":q", ":qa"] {
            let view = command(&mut workspace, line);
            assert!(!view.exit && view.dirty);
            assert!(view.message.contains("still writing"), "{line}: {view:?}");
            assert!(!view.message.contains("begins"), "{line}: {view:?}");
        }
        assert!(!close_window(&mut workspace).exit);
        command(
            &mut workspace,
            &format!(":e {}", project.join("b.txt").display()),
        );

        // Its tab stays, because nobody would hear of a failure.
        let tabs = workspace.window().tabs.len();
        press(&mut workspace, KeyCode::Text, "gT");
        let view = command(&mut workspace, ":q!");
        assert!(view.message.contains(":qa!"), "{}", view.message);
        assert_eq!(workspace.window().tabs.len(), tabs);
        press(&mut workspace, KeyCode::Text, "gt");

        // Its event waits until the insertion is over, and nobody else gets its tab.
        let view = press(&mut workspace, KeyCode::Text, "i");
        let reader = fs::File::open(&path)?;
        let view = wait_for_save(&mut workspace, view);
        assert!(view.message.contains("saved") && !view.message.contains("wrote"));
        let view = press(&mut workspace, KeyCode::Escape, "");
        assert!(view.message.contains("wrote it"), "{}", view.message);
        assert_eq!(view.title, "b.txt");
        drop(reader);
        assert_eq!(fs::read_to_string(&path)?, "ne\ntwo\nthree\n");
        assert!(command(&mut workspace, ":qa").exit);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn leaving_during_a_slow_save_keeps_its_text() -> TestResult {
        let (state, project) = project("slow-save-leave")?;
        let path = project.join("a.txt");
        // A single file has no session after a normal end, except now.
        let mut workspace = start(&state);
        open(&mut workspace, &path);
        press(&mut workspace, KeyCode::Text, "x");
        block(&path)?;
        command_on_slow_disk(&mut workspace, ":w!");
        press(&mut workspace, KeyCode::Text, "x");
        assert!(command(&mut workspace, ":q!").exit);
        drop(workspace);
        let reader = fs::File::open(&path)?;
        for _ in 0..1_000 {
            if fs::symlink_metadata(&path)?.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(reader);
        // As if the disk had never written it.
        fs::write(&path, "one\ntwo\nthree\n")?;
        let mut workspace = start(&state);
        let view = open(&mut workspace, &path);
        assert_eq!((view.panes[0].lines[0].as_str(), view.dirty), ("ne", true));
        assert!(command(&mut workspace, ":w").message.contains("saved"));
        assert!(command(&mut workspace, ":q").exit);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn who_discards_text_hears_first_that_its_save_failed() -> TestResult {
        // How much is typed when the failure comes.
        for typed in 0..=4 {
            let (state, project) = project(&format!("slow-save-fails-{typed}"))?;
            let path = project.join("a.txt");
            let line = if typed % 2 == 0 { ":qa!" } else { ":q!" };
            let typed = typed.min(line.len());
            let mut workspace = start(&state);
            open(&mut workspace, &path);
            press(&mut workspace, KeyCode::Text, "x");
            block(&path)?;
            command_on_slow_disk(&mut workspace, ":w!");
            // Every name for the new content is taken.
            for number in 0..10 {
                let name = format!(".a.txt.nvide-{}-{number}.tmp", std::process::id());
                fs::write(project.join(name), "")?;
            }
            press(&mut workspace, KeyCode::Text, &line[..typed]);
            let _reader = fs::File::open(&path)?;
            std::thread::sleep(Duration::from_millis(200));
            if typed > 0 {
                // The command line covers this message.
                assert!(poll(&mut workspace).message.contains("not saved"));
            }
            press(&mut workspace, KeyCode::Text, &line[typed..]);
            let view = press(&mut workspace, KeyCode::Enter, "");
            assert!(!view.exit && view.dirty, "{line} after {typed}");
            assert!(view.message.contains("not saved"), "{}", view.message);
            if typed == 1 {
                // `:e!` stops as well, and a new save makes up for the failure.
                let failure = (Some(workspace.tab().document), "not saved: x".to_owned());
                workspace.failed.push(failure.clone());
                workspace.reload();
                assert!(workspace.message.contains("not saved: x"));
                assert!(workspace.documents.values().any(Document::is_dirty));
                workspace.failed.push(failure);
                fs::remove_file(&path)?;
                let kept = project.join("kept.txt");
                let view = command(&mut workspace, &format!(":w {}", kept.display()));
                assert!(!view.message.contains("not saved"), "{}", view.message);
            }
            assert!(command(&mut workspace, line).exit);
            fs::remove_dir_all(state.with_file_name(""))?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn autosave_waits_for_a_slow_save() -> TestResult {
        let (state, project) = project("slow-autosave")?;
        let config = state.with_file_name("config");
        fs::create_dir_all(&config)?;
        fs::write(config.join("init.lua"), "nvide.opt.autosave = 1")?;
        let path = project.join("a.txt");
        let mut workspace = Workspace::new(Config::load(Some(config)));
        open(&mut workspace, &path);
        block(&path)?;
        assert!(command_on_slow_disk(&mut workspace, ":w!")
            .message
            .contains(STILL_WRITING));
        press(&mut workspace, KeyCode::Text, "x");
        std::thread::sleep(Duration::from_millis(5));
        let view = poll(&mut workspace);
        assert!(view.dirty && !view.message.contains("autosaved"));
        assert!(view.refresh_ms > 100, "{}", view.refresh_ms);
        let _reader = fs::File::open(&path)?;
        // The change since then is not forgotten.
        for _ in 0..500 {
            if !poll(&mut workspace).dirty {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(&path)?, "ne\ntwo\nthree\n");
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_handler_that_saves_again_ends_also_on_a_slow_disk() -> TestResult {
        let (state, project) = project("slow-save-loop")?;
        let config = state.with_file_name("config");
        fs::create_dir_all(&config)?;
        let handler = "nvide.autocmd('BufWritePost', function(e) print('wrote it') end)";
        fs::write(config.join("init.lua"), handler)?;
        let path = project.join("a.txt");
        let mut workspace = Workspace::new(Config::load(Some(config)));
        open(&mut workspace, &path);
        let id = workspace.tab().document;
        block(&path)?;
        let view = command_on_slow_disk(&mut workspace, ":w!");
        assert!(view.message.contains(STILL_WRITING));
        // As if the handler of this event had begun the save that runs.
        workspace.after_save(id, Some(path.clone()));
        workspace.message.clear();
        // The same file under the name that it will have.
        let shown = command(&mut workspace, &format!(":e {}", path.display()));
        assert_eq!(shown.panes[0].header, view.panes[0].header);
        let _reader = fs::File::open(&path)?;
        let view = wait_for_save(&mut workspace, shown);
        assert!(view.message.contains("saved") && !view.message.contains("wrote"));
        assert!(!view.message.contains(STILL_WRITING), "{}", view.message);
        assert!(workspace.quiet.is_empty() && workspace.saved.is_empty());
        assert!(command(&mut workspace, ":w").message.contains("wrote it"));

        // The new name of a file already means this document, and the message ends with the save.
        let copy = project.join("copy.txt");
        block(&copy)?;
        let view = command_on_slow_disk(&mut workspace, &format!(":w! {}", copy.display()));
        assert!(view.message.contains(STILL_WRITING), "{}", view.message);
        assert!(workspace.open_path(&copy));
        assert_eq!(workspace.tab().document, id);
        let _reader = fs::File::open(&copy)?;
        let view = wait_for_save(&mut workspace, view);
        assert!(view.message.contains("saved") && !view.message.contains(STILL_WRITING));

        // When that save fails, the event of the next one is not lost.
        let third = project.join("third.txt");
        block(&third)?;
        for number in 0..10 {
            let name = format!(".third.txt.nvide-{}-{number}.tmp", std::process::id());
            fs::write(project.join(name), "")?;
        }
        let view = command_on_slow_disk(&mut workspace, &format!(":w! {}", third.display()));
        workspace.after_save(id, None);
        assert_eq!(workspace.quiet, [id]);
        let _reader = fs::File::open(&third)?;
        wait_for_save(&mut workspace, view);
        assert!(workspace.quiet.is_empty());
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn wait_for_trust(workspace: &mut Workspace) {
        for _ in 0..1_000 {
            if workspace.trusting.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
            poll(workspace);
        }
        assert!(workspace.trusting.is_none(), "it is still being written");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trust_counts_when_a_slow_disk_has_stored_it() -> TestResult {
        let (state, project) = project("slow-trust")?;
        fs::create_dir_all(&state)?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        // The list can still be read, but not changed.
        let lock = state.join("trusted.lock");
        block(&lock)?;
        let started = Instant::now();
        let mut view = command_on_slow_disk(&mut workspace, ":trust");
        // What is asked for one project says nothing about the next.
        let other = state.with_file_name("other");
        fs::create_dir_all(&other)?;
        open(&mut workspace, &other);
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(view.message.contains("unchanged until"), "{}", view.message);
        assert!(!workspace.is_trusted(), "nothing is stored yet");
        assert!(command(&mut workspace, ":trust")
            .message
            .contains("last change"));
        let reader = fs::File::open(&lock)?;
        for _ in 0..100 {
            if workspace.trusting.is_none() {
                break;
            }
            assert!(view.refresh_ms > 0);
            std::thread::sleep(Duration::from_millis(50));
            view = poll(&mut workspace);
        }
        assert!(
            view.message.contains("programs may run"),
            "{}",
            view.message
        );
        assert!(!workspace.is_trusted());
        open(&mut workspace, &project);
        assert!(workspace.is_trusted());

        // Withdrawing it counts at once.
        drop(reader);
        block(&lock)?;
        let view = command_on_slow_disk(&mut workspace, ":trust off");
        assert!(view.message.contains("withdrawn"), "{}", view.message);
        assert!(!workspace.is_trusted());
        for line in [":qa", ":q"] {
            let view = command(&mut workspace, line);
            assert!(!view.exit && view.message.contains("can lose it"), "{line}");
        }
        let _reader = fs::File::open(&lock)?;
        wait_for_trust(&mut workspace);
        assert!(!workspace.is_trusted());
        assert!(command(&mut workspace, ":qa").exit);
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn withdrawn_trust_stays_away_when_it_cannot_be_stored() -> TestResult {
        let (state, project) = project("slow-distrust")?;
        fs::create_dir_all(&state)?;
        let mut workspace = start(&state);
        open(&mut workspace, &project);
        press(&mut workspace, KeyCode::Escape, "");
        command(&mut workspace, ":trust");
        wait_for_trust(&mut workspace);
        assert!(workspace.is_trusted());

        let lock = state.join("trusted.lock");
        block(&lock)?;
        command_on_slow_disk(&mut workspace, ":trust off");
        let blockers = (0..10).map(|number| {
            state.join(format!(
                ".trusted.nvide-{}-{number}.tmp",
                std::process::id()
            ))
        });
        let blockers: Vec<_> = blockers.collect();
        for blocker in &blockers {
            fs::write(blocker, "")?;
        }
        // The command line covers the report, so it comes again after the command.
        press(&mut workspace, KeyCode::Text, ":s");
        let reader = fs::File::open(&lock)?;
        wait_for_trust(&mut workspace);
        press(&mut workspace, KeyCode::Text, "x");
        let view = press(&mut workspace, KeyCode::Escape, "");
        let expected = "no programs run here until NVide or its core restarts";
        assert!(view.message.contains(expected), "{}", view.message);
        assert!(!workspace.is_trusted());
        assert!(trust::is_trusted(&state, &project), "the list has it still");
        open(&mut workspace, &project);
        assert!(!workspace.is_trusted());

        for line in [":q!", ":qa!"] {
            workspace.failed.push((None, "not stored".to_owned()));
            let view = command(&mut workspace, line);
            assert!(!view.exit && view.message.contains("not stored"), "{line}");
        }
        // Trust that cannot be stored brings nothing back.
        let view = command(&mut workspace, ":trust");
        assert!(view.message.contains("unchanged"), "{}", view.message);
        assert!(!workspace.is_trusted());
        for blocker in &blockers {
            fs::remove_file(blocker)?;
        }

        // Nor does trust that was withdrawn while the disk was writing it.
        drop(reader);
        block(&lock)?;
        command_on_slow_disk(&mut workspace, ":trust");
        assert!(workspace.trusting.is_some() && !workspace.is_trusted());
        let view = command_on_slow_disk(&mut workspace, ":trust off");
        assert!(view.message.contains(WITHDRAWN_LATE), "{}", view.message);
        assert!(!workspace.is_trusted());
        let _reader = fs::File::open(&lock)?;
        wait_for_trust(&mut workspace);
        assert!(!workspace.message.contains(WITHDRAWN_LATE));
        assert!(!workspace.is_trusted() && !trust::is_trusted(&state, &project));

        command(&mut workspace, ":trust");
        wait_for_trust(&mut workspace);
        assert!(workspace.is_trusted());
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }

    #[test]
    fn autosave_waits_for_a_pause_and_leaves_conflicts_and_untitled_text_alone() -> TestResult {
        let (state, project) = project("autosave")?;
        let config = state.with_file_name("config");
        fs::create_dir_all(&config)?;
        fs::write(config.join("init.lua"), "nvide.opt.autosave = 40")?;
        let path = project.join("a.txt");
        let mut workspace = Workspace::new(Config::load(Some(config)));
        let poll = |workspace: &mut Workspace| {
            std::thread::sleep(Duration::from_millis(60));
            workspace.view(&ViewRequest {
                trace_id: 2,
                size: SIZE,
                close: false,
            })
        };
        press(&mut workspace, KeyCode::Text, "iu");
        press(&mut workspace, KeyCode::Escape, "");
        let view = poll(&mut workspace);
        assert_eq!((view.dirty, view.message.as_str()), (true, ""));

        open(&mut workspace, &path);
        let view = press(&mut workspace, KeyCode::Text, "x");
        assert!(view.dirty && (1..=41).contains(&view.refresh_ms));
        press(&mut workspace, KeyCode::Text, "iy");
        assert!(poll(&mut workspace).dirty, "an insertion is not split");
        press(&mut workspace, KeyCode::Escape, "");
        assert!(!poll(&mut workspace).dirty);
        assert_eq!(fs::read_to_string(&path)?, "yne\ntwo\nthree\n");

        fs::write(&path, "newer\n")?;
        press(&mut workspace, KeyCode::Text, "x");
        let view = poll(&mut workspace);
        assert!(view.dirty && view.message.contains("a.txt: changed on disk"));
        assert_eq!(fs::read_to_string(&path)?, "newer\n");

        command(&mut workspace, ":e!");
        press(&mut workspace, KeyCode::Text, "x");
        press(&mut workspace, KeyCode::Text, ":qa!");
        std::thread::sleep(Duration::from_millis(60));
        assert!(press(&mut workspace, KeyCode::Enter, "").exit);
        assert_eq!(fs::read_to_string(&path)?, "newer\n", "discarded text");
        fs::remove_dir_all(state.with_file_name(""))?;
        Ok(())
    }
}
