//! Checks that small projects are navigable with the real language servers, as
//! docs/phase-2/P2.1-navigation-fixtures.md says.

mod common;

use common::{core_command, test_endpoint, UiClient};
use nvide_ipc::schema::{self, EditorView, KeyCode, Pane};
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const ASKING: &str = "asking the language server";
/// Shows every file and every list of the projects without scrolling.
const SCREEN: schema::ViewSize = schema::ViewSize {
    rows: 120,
    columns: 200,
};
/// The server loads the project during the first block.
const FIRST_PATIENCE: Duration = Duration::from_secs(60);
const PATIENCE: Duration = Duration::from_secs(20);
/// How long suggestions may take to follow the typing before they are asked for again.
const TYPING_PATIENCE: Duration = Duration::from_secs(2);
/// How long after a right answer the same is asked again.
const SETTLING: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(50);

/// The text of every file of a project by its path with `/`.
type Files = BTreeMap<String, String>;

#[test]
#[ignore = "needs the pinned rust-analyzer and Rust in PATH"]
fn a_rust_project_is_navigable() -> Result<(), Box<dyn Error>> {
    check("rust")
}

#[test]
#[ignore = "needs the pinned typescript-language-server and tsc in PATH"]
fn a_typescript_project_is_navigable() -> Result<(), Box<dyn Error>> {
    check("typescript")
}

fn check(name: &str) -> Result<(), Box<dyn Error>> {
    // Cargo runs a test in the directory of its package. `env!` would name the directory of the
    // build, which is another one when worktrees share a target directory.
    let fixture = Path::new("tests/navigation").join(name);
    let mut files = Files::new();
    read(&fixture, "", &mut files)?;
    let expected = files.remove("expected.txt").ok_or("no expected.txt")?;
    let (programs, blocks) = parse(&expected, &files)?;
    for (program, version) in programs {
        let output = Command::new(&program)
            .arg("--version")
            .current_dir(&fixture)
            .output()
            .map_err(|error| format!("{program}: {error}"))?;
        let found = String::from_utf8_lossy(&output.stdout);
        if !found.contains(&version) {
            return Err(format!("{program} {version} is needed, not {found:?}").into());
        }
    }

    let mut session = Session::start(name, files)?;
    let mut failures = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let patience = if index == 0 { FIRST_PATIENCE } else { PATIENCE };
        let (shown, stop) = match session.run(block, Instant::now() + patience) {
            Ok(None) => continue,
            Ok(Some(shown)) => {
                let stop = index == 0 && shown.contains("is not ready");
                (shown, stop)
            }
            // The session is of no use to the other blocks.
            Err(error) => (error.to_string(), true),
        };
        let (title, expected) = (&block.title, &block.expected);
        failures.push(format!("{title}\nexpected:\n{expected}shown:\n{shown}\n"));
        if stop {
            failures.push("the blocks after this one did not run\n".to_owned());
            break;
        }
    }
    drop(session);
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

fn read(directory: &Path, prefix: &str, files: &mut Files) -> Result<(), Box<dyn Error>> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = format!("{prefix}{}", name.to_str().ok_or("a name is not UTF-8")?);
        if entry.file_type()?.is_dir() {
            read(&entry.path(), &format!("{name}/"), files)?;
        } else {
            files.insert(name, std::fs::read_to_string(entry.path())?);
        }
    }
    Ok(())
}

// The format of expected.txt

/// A character and the line around it.
#[derive(Default)]
struct Place {
    file: String,
    /// From 1, or 0 in a file outside the project, where it does not count.
    line: usize,
    before: String,
    after: String,
}

impl Place {
    fn new(file: &str, text: &str, at: usize) -> Self {
        let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
        let end = text[at..].find('\n').map_or(text.len(), |end| at + end);
        Self {
            file: file.to_owned(),
            line: text[..at].matches('\n').count() + 1,
            before: text[start..at].to_owned(),
            after: text[at..end].to_owned(),
        }
    }

    /// Reads `FILE: PLACE`.
    fn parse(place: &str, files: &Files) -> Result<Self, String> {
        let (file, place) = place.split_once(": ").ok_or("no file")?;
        let (before, after) = place.split_once('^').ok_or("no ^")?;
        if !file.contains('/') {
            return Ok(Self {
                file: file.to_owned(),
                line: 0,
                before: before.to_owned(),
                after: after.to_owned(),
            });
        }
        let text = files.get(file).ok_or("no such file")?;
        let at = only(text, &format!("{before}{after}"))?;
        Ok(Self::new(file, text, at + before.len()))
    }

    /// The keys that move the cursor here.
    fn keys(&self) -> String {
        match self.before.chars().count() {
            0 => format!("{}G0", self.line),
            column => format!("{}G0{column}l", self.line),
        }
    }

    /// As in a list, with `mark` before the character.
    fn show(&self, mark: &str) -> String {
        let line = match self.line {
            0 => String::new(),
            line => format!(":{line}"),
        };
        let before = self.before.trim_start();
        format!("{}{line}: {before}{mark}{}", self.file, self.after)
    }
}

/// Where `part` is in `text`, which must have it once.
fn only(text: &str, part: &str) -> Result<usize, String> {
    let mut found = text.match_indices(part);
    match (found.next(), found.next()) {
        (Some((at, _)), None) => Ok(at),
        (None, _) => Err("this is not in the file".to_owned()),
        _ => Err("this is in the file more than once".to_owned()),
    }
}

#[derive(Default)]
struct Block {
    title: String,
    kind: String,
    /// The keys or the command that ask.
    ask: String,
    /// The project after the edits.
    files: Files,
    /// Files and the keys that edit them.
    edits: Vec<(String, String)>,
    at: Place,
    to: Vec<Place>,
    typed: String,
    shows: Vec<String>,
    lines: Vec<(String, String)>,
    /// The lines of `expected.txt` that say what has to be shown.
    expected: String,
}

impl Block {
    fn new(title: &str, files: &Files) -> Result<Self, String> {
        let (head, _) = title.split_once(": ").ok_or("unknown line")?;
        let (kind, name) = head.split_once(' ').unwrap_or((head, ""));
        let ask = match (kind, name) {
            ("definition", "") => "gd".to_owned(),
            ("references", "") => "gr".to_owned(),
            ("hover", "") => "K".to_owned(),
            ("completion", "") => String::new(),
            ("problems" | "format", "") => format!(":{kind}"),
            ("rename", name) if !name.is_empty() => format!(":rename {name}"),
            _ => return Err("unknown line".to_owned()),
        };
        Ok(Self {
            title: title.to_owned(),
            kind: kind.to_owned(),
            ask,
            files: files.clone(),
            ..Self::default()
        })
    }

    fn add(&mut self, line: &str) -> Result<(), String> {
        let (word, rest) = line.split_once(' ').ok_or("unknown line")?;
        let kind = self.kind.as_str();
        let fits = match word {
            // A later edit could move the places.
            "edit" | "at" => self.at.file.is_empty(),
            "to" => matches!(kind, "definition" | "references"),
            "type" => kind == "completion",
            "shows" => matches!(kind, "hover" | "completion" | "problems"),
            "line" => matches!(kind, "completion" | "rename" | "format"),
            _ => return Err("unknown line".to_owned()),
        };
        if !fits || rest.is_empty() {
            return Err("this line does not fit here".to_owned());
        }
        if self.at.file.is_empty() && !matches!(word, "edit" | "at") {
            return Err("at is missing before this line".to_owned());
        }
        match word {
            "edit" => {
                let (file, change) = rest.split_once(": ").ok_or("no file")?;
                let (old, new) = change.split_once("=>").ok_or("no =>")?;
                let text = self.files.get_mut(file).ok_or("no such file")?;
                let at = only(text, old)?;
                let keys = Place::new(file, text, at).keys();
                let keys = format!("{keys}c{}l{new}", old.chars().count());
                text.replace_range(at..at + old.len(), new);
                self.edits.push((file.to_owned(), keys));
                return Ok(());
            }
            "at" => {
                self.at = Place::parse(rest, &self.files)?;
                if self.at.line == 0 {
                    return Err("this file is outside the project".to_owned());
                }
                return Ok(());
            }
            "to" => self.to.push(Place::parse(rest, &self.files)?),
            "type" => {
                self.typed = rest.to_owned();
                return Ok(());
            }
            "shows" => self.shows.push(rest.to_owned()),
            _ => {
                let (file, text) = rest.split_once(": ").ok_or("no file")?;
                if !self.files.contains_key(file) {
                    return Err("no such file".to_owned());
                }
                self.lines.push((file.to_owned(), text.to_owned()));
            }
        }
        self.expected.push_str(&format!("{line}\n"));
        Ok(())
    }
}

type Programs = Vec<(String, String)>;

fn parse(expected: &str, files: &Files) -> Result<(Programs, Vec<Block>), String> {
    let (mut programs, mut blocks) = (Vec::new(), Vec::new());
    let mut open: Option<Block> = None;
    let mut last = 0;
    // The empty line at the end closes the last block.
    for (number, line) in (1..).zip(expected.lines().chain([""])) {
        last = number;
        let wrong = |reason: String| format!("expected.txt:{number}: {reason}: {line:?}");
        if line.starts_with('#') {
            continue;
        }
        if line.is_empty() {
            if let Some(block) = open.take() {
                if block.at.file.is_empty() {
                    return Err(wrong("at is missing in the block before".to_owned()));
                }
                if block.expected.is_empty() {
                    return Err(wrong("the block before expects nothing".to_owned()));
                }
                blocks.push(block);
            }
            continue;
        }
        if let Some(block) = &mut open {
            block.add(line).map_err(wrong)?;
            continue;
        }
        match line.strip_prefix("program ") {
            Some(program) if blocks.is_empty() => {
                let program = program.split_once(' ');
                let (name, version) = program.ok_or_else(|| wrong("no version".to_owned()))?;
                programs.push((name.to_owned(), version.to_owned()));
            }
            _ => open = Some(Block::new(line, files).map_err(wrong)?),
        }
    }
    if blocks.is_empty() {
        return Err(format!("expected.txt:{last}: there are no blocks"));
    }
    Ok((programs, blocks))
}

// The editor

/// A core and its directory. Dropping it ends the one and removes the other.
struct Core {
    process: Child,
    root: PathBuf,
}

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        // The servers end after the core and can write until then.
        for _ in 0..100 {
            if std::fs::remove_dir_all(&self.root).is_ok() {
                return;
            }
            thread::sleep(PAUSE);
        }
        eprintln!("{} could not be removed", self.root.display());
    }
}

struct Session {
    client: UiClient,
    project: PathBuf,
    files: Files,
    _core: Core,
}

impl Session {
    /// Opens a trusted copy of the project.
    fn start(name: &str, files: Files) -> Result<Self, Box<dyn Error>> {
        // `cargo test --workspace` builds the host. A single-package run does not.
        let host = format!("nvide-lang{}", std::env::consts::EXE_SUFFIX);
        let host = Path::new(env!("CARGO_BIN_EXE_nvide-core")).with_file_name(host);
        assert!(host.is_file(), "run `cargo build -p nvide-lang` first");
        let root = format!("nvide-navigation-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(root);
        let project = root.join("project");
        for (file, text) in &files {
            let path = project.join(file);
            std::fs::create_dir_all(path.parent().ok_or("a file has no directory")?)?;
            std::fs::write(path, text)?;
        }
        let endpoint = test_endpoint(&format!("navigation-{name}"))?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let process = core_command(&endpoint, &root.join("state")).spawn()?;
        let core = Core { process, root };
        let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
        client.open(&schema::OpenRequest {
            trace_id: 1,
            size: SCREEN,
            path: project.display().to_string(),
        })?;
        let mut session = Self {
            client,
            project,
            files,
            _core: core,
        };
        // Without the explorer the first pane is the text, and the second one an answer.
        session.key(KeyCode::Text, "e", true)?;
        let view = session.command(":trust")?;
        if !view.message.contains("programs may run") {
            return Err(view.message.into());
        }
        Ok(session)
    }

    fn key(&mut self, code: KeyCode, text: &str, ctrl: bool) -> Result<EditorView, Box<dyn Error>> {
        running(self.client.key(&schema::KeyRequest {
            trace_id: 1,
            size: SCREEN,
            code,
            text: text.to_owned(),
            ctrl,
        })?)
    }

    fn text(&mut self, text: &str) -> Result<EditorView, Box<dyn Error>> {
        self.key(KeyCode::Text, text, false)
    }

    fn command(&mut self, command: &str) -> Result<EditorView, Box<dyn Error>> {
        self.text(command)?;
        self.key(KeyCode::Enter, "", false)
    }

    fn open(&mut self, file: &str) -> Result<EditorView, Box<dyn Error>> {
        let path = self.project.join(file);
        self.command(&format!(":e {}", path.display()))
    }

    /// Returns the first view that passes, or the last one before the deadline.
    fn wait(
        &mut self,
        until: Instant,
        passes: impl Fn(&EditorView) -> bool,
    ) -> Result<EditorView, Box<dyn Error>> {
        loop {
            let view = running(self.client.view(&schema::ViewRequest {
                trace_id: 1,
                size: SCREEN,
                close: false,
            })?)?;
            if passes(&view) || Instant::now() >= until {
                return Ok(view);
            }
            thread::sleep(PAUSE);
        }
    }

    /// Asks until the answer is right, because a server that still loads the project knows only a
    /// part. Such a part can also look right, so the answer has to be right twice in a row. Returns
    /// what was shown last when the deadline passes.
    fn run(&mut self, block: &Block, until: Instant) -> Result<Option<String>, Box<dyn Error>> {
        let mut held = false;
        loop {
            let shown = self.attempt(block, until)?;
            self.clean()?;
            let holds = shown.is_none();
            if (held && holds) || Instant::now() >= until {
                return Ok(shown);
            }
            held = holds;
            thread::sleep(if held { SETTLING } else { PAUSE });
        }
    }

    /// Returns what was shown when it is not what the block expects.
    fn attempt(&mut self, block: &Block, until: Instant) -> Result<Option<String>, Box<dyn Error>> {
        for (file, keys) in &block.edits {
            self.open(file)?;
            self.text(keys)?;
            self.key(KeyCode::Escape, "", false)?;
        }
        self.open(&block.at.file)?;
        let view = self.text(&block.at.keys())?;
        let (start, at) = (block.at.show("^"), cursor(&view, &block.files));
        if at != start {
            return Err(format!("the cursor is at {at:?} and not at {start:?}").into());
        }

        let answered = |view: &EditorView| view.message != ASKING;
        let shows = |view: &EditorView| {
            let has = |text: &String| {
                let mut lines = view.panes.get(1).into_iter().flat_map(|pane| &pane.lines);
                lines.any(|line| line.contains(text))
            };
            block.shows.iter().all(has)
        };
        let view = match block.kind.as_str() {
            "problems" => loop {
                let view = self.wait(Instant::now(), |_| true)?;
                if shows(&view) || Instant::now() >= until {
                    break view;
                }
                // The list follows the server, but it opens only when there is a problem.
                if view.panes.len() == 1 {
                    self.command(&block.ask)?;
                }
                thread::sleep(PAUSE);
            },
            "completion" => {
                self.text("i")?;
                self.key(KeyCode::Text, " ", true)?;
                let view = self.wait(until, answered)?;
                if view.panes.len() == 1 {
                    return Ok(Some(describe(&view, &block.files)));
                }
                self.text(&block.typed)?;
                self.wait(until.min(Instant::now() + TYPING_PATIENCE), shows)?
            }
            "rename" | "format" => {
                self.command(&block.ask)?;
                self.wait(until, answered)?
            }
            _ => {
                self.text(&block.ask)?;
                self.wait(until, answered)?
            }
        };
        let holds = match (block.kind.as_str(), block.to.as_slice()) {
            ("definition", [to]) => {
                view.panes.len() == 1 && cursor(&view, &block.files) == to.show("^")
            }
            ("definition" | "references", to) => {
                let mut wanted: Vec<_> = to.iter().map(|to| to.show("")).collect();
                let mut listed: Vec<_> = view.panes.get(1).map_or(Vec::new(), listed);
                wanted.sort();
                listed.sort();
                wanted == listed
            }
            // Without a change the old text would count as the result.
            ("rename", _) => view.message.starts_with(|c: char| c.is_ascii_digit()),
            ("format", _) => view.message == "formatted",
            _ => shows(&view),
        };
        let shown = describe(&view, &block.files);
        if !holds {
            return Ok(Some(shown));
        }
        if block.kind == "completion" && !block.lines.is_empty() {
            self.key(KeyCode::Enter, "", false)?;
            self.key(KeyCode::Escape, "", false)?;
        }
        for (file, text) in &block.lines {
            let view = self.open(file)?;
            if !view.panes[0].lines.iter().any(|line| line.contains(text)) {
                let content = content(&view);
                return Ok(Some(format!("{shown}\n{file} with the text\n{content}")));
            }
        }
        Ok(None)
    }

    /// Gives up on a question, hides its answer, and undoes every change, also in files that only
    /// the answer opened.
    fn clean(&mut self) -> Result<(), Box<dyn Error>> {
        let view = self.wait(Instant::now(), |_| true)?;
        // A list has the keys, and `Escape` would leave it on the screen.
        let mut view = if view.panes[0].cursors.is_empty() {
            self.text("q")?
        } else {
            self.key(KeyCode::Escape, "", false)?
        };
        for _ in 0..100 {
            if !view.panes[0].header.contains(" + ") {
                return Ok(());
            }
            if !view.dirty {
                view = self.text("gt")?;
                continue;
            }
            view = self.text("u")?;
            if !view.dirty && file(&view, &self.files).is_none() {
                let (title, content) = (&view.title, content(&view));
                return Err(format!("undo left {title} with the text\n{content}").into());
            }
        }
        Err(format!("undo does not end: {}", describe(&view, &self.files)).into())
    }
}

/// Fails when a server is off, because it does not start again.
fn running(view: EditorView) -> Result<EditorView, Box<dyn Error>> {
    if view.message.contains(" off: ") {
        return Err(view.message.into());
    }
    Ok(view)
}

fn content(view: &EditorView) -> String {
    view.panes[0].lines.join("\n")
}

/// The file of the project that is shown. The view has only its name, so the text must fit too.
fn file<'a>(view: &EditorView, files: &'a Files) -> Option<&'a str> {
    let content = content(view);
    let mut files = files.iter();
    let found = files.find(|(path, text)| {
        path.rsplit('/').next() == Some(view.title.as_str()) && **text == content
    });
    found.map(|(path, _)| path.as_str())
}

/// The cursor in the form of `Place::show`.
fn cursor(view: &EditorView, files: &Files) -> String {
    let pane = &view.panes[0];
    let row = pane.cursors.first().map(|cursor| usize::from(cursor.row));
    let line = row.and_then(|row| pane.lines.get(row));
    let line = line.map_or("", String::as_str);
    let mut places = line.char_indices().map(|(at, _)| at);
    let at = places.nth(view.column as usize - 1).unwrap_or(line.len());
    let file = file(view, files);
    let place = Place {
        file: file.unwrap_or(&view.title).to_owned(),
        line: file.map_or(0, |_| view.line as usize),
        before: line[..at].to_owned(),
        after: line[at..].to_owned(),
    };
    place.show("^")
}

/// The lines of a list in the form of `Place::show`.
fn listed(pane: &Pane) -> Vec<String> {
    let short = |line: &String| {
        let (place, text) = line.split_once(": ")?;
        let path = Path::new(place.rsplit_once(':')?.0);
        let name = path.file_name().filter(|_| path.is_absolute())?;
        Some(format!("{}: {text}", name.to_string_lossy()))
    };
    let lines = pane.lines.iter();
    lines
        .map(|line| short(line).unwrap_or_else(|| line.clone()))
        .collect()
}

fn describe(view: &EditorView, files: &Files) -> String {
    let mut shown = match view.panes.get(1) {
        Some(pane) => format!("{}\n{}", pane.header.trim(), pane.lines.join("\n")),
        None => cursor(view, files),
    };
    if !view.message.is_empty() {
        shown.push_str(&format!("\nmessage: {}", view.message));
    }
    shown
}
