//! The core's side of the language host process (ADR-0031).

use crate::{
    document::{Document, Fingerprint},
    host::Host,
};
use nvide_buffer::{Buffer, Edit};
use nvide_ipc::schema::{
    Completion, Diagnostic, FileEdit, LanguageAction, LanguageCommand, LanguageEvent, Place,
    Question, ServerState, Severity, TextEdit,
};
use nvide_syntax::Language;
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

/// A host that takes longer than this is lost. Only the background thread waits for it.
const PATIENCE: Duration = Duration::from_secs(5);
const MAX_PROBLEMS: usize = 10_000;
/// How often the host is asked for news: soon after some, and seldom when nothing happens.
const SHORTEST_WAIT: Duration = Duration::from_millis(20);
const LONGEST_WAIT: Duration = Duration::from_millis(250);
/// How long after an edit or an answer the view is worth asking for again soon.
const BUSY: Duration = Duration::from_secs(3);
const BUSY_REFRESH_MS: u16 = 50;
const QUIET_REFRESH_MS: u16 = 500;
/// A longer text gets no language features.
const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Edits that diagnostics may not know yet. The host keeps as many texts.
const MAX_PAST: usize = 256;
const MAX_UPDATES_PER_ANSWER: usize = 64;
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_ENDS: usize = 5;

/// A diagnostic at its place in the current text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
}

/// What the user should see.
pub enum News {
    Message(String),
    /// The answer to the last question.
    Places(Question, Vec<Place>),
    Text(String),
    Edits(Question, Vec<FileEdit>),
    Completions {
        incomplete: bool,
        items: Vec<Completion>,
    },
    /// `problems` or the marks changed.
    Problems,
    NoAnswer(String),
}

/// What the host knows about a document.
struct Sent {
    path: PathBuf,
    version: u64,
    on_disk: Option<Fingerprint>,
    /// The first version that diagnostics can be for, and the edits that made every later one.
    oldest: u64,
    past: VecDeque<(u64, Vec<TextEdit>)>,
    marks: Vec<Mark>,
}

struct Asked {
    id: u64,
    question: Question,
    /// What `Servers::version` was. Any later one means that some text changed.
    version: u64,
}

enum Update {
    Event(LanguageEvent),
    /// A new host runs and knows no document.
    Restarted(String),
    Off(String),
}

/// The language servers of one project. Dropping it ends them.
pub struct Servers {
    root: PathBuf,
    commands: Sender<LanguageCommand>,
    updates: Receiver<Update>,
    sent: BTreeMap<usize, Sent>,
    /// The last diagnostics of every file, also of those that are not open.
    problems: BTreeMap<PathBuf, Vec<Diagnostic>>,
    /// Counts over all documents, so an old answer never fits a document that was opened again.
    version: u64,
    busy_until: Instant,
    /// The question that waits for an answer. A new one or any key gives up on it.
    asked: Option<Asked>,
    questions: u64,
    /// The host stays off, so nobody would answer.
    off: bool,
}

/// Whether a file gets a language server in the project at `root`.
pub fn serves(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        && matches!(
            Language::of(path),
            Some(Language::Rust | Language::TypeScript | Language::Tsx | Language::JavaScript)
        )
}

impl Servers {
    pub fn start(root: PathBuf) -> std::io::Result<Self> {
        let (commands, received) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let directory = root.clone();
        thread::Builder::new()
            .name("nvide-language".to_owned())
            .spawn(move || work(&directory, &received, &sender))?;
        Ok(Self {
            root,
            commands,
            updates,
            sent: BTreeMap::new(),
            problems: BTreeMap::new(),
            version: 0,
            busy_until: Instant::now() + BUSY,
            asked: None,
            questions: 0,
            off: false,
        })
    }

    /// Tells the host how the documents changed. `edits` are those since the last call.
    pub fn sync(
        &mut self,
        documents: &BTreeMap<usize, Document>,
        edits: &BTreeMap<usize, Vec<Edit>>,
    ) {
        if self.off {
            return;
        }
        let root = &self.root;
        let served = |document: &Document| {
            let path = document.path().filter(|path| serves(path, root))?;
            (document.buffer().len_bytes() <= MAX_TEXT).then(|| path.to_owned())
        };
        let mut commands = Vec::new();
        self.sent.retain(|id, sent| {
            let keep = documents.get(id).and_then(served) == Some(sent.path.clone());
            if !keep {
                commands.push((*id, 0, LanguageAction::Close));
            }
            keep
        });
        for (id, document) in documents {
            let Some(path) = served(document) else {
                continue;
            };
            let Some(sent) = self.sent.get_mut(id) else {
                self.version += 1;
                let open = LanguageAction::Open {
                    path: path.display().to_string(),
                    text: document.buffer().text(),
                };
                commands.push((*id, self.version, open));
                let sent = Sent {
                    path,
                    version: self.version,
                    on_disk: document.on_disk(),
                    oldest: self.version,
                    past: VecDeque::new(),
                    marks: Vec::new(),
                };
                self.sent.insert(*id, sent);
                continue;
            };
            if let Some(edits) = edits.get(id).filter(|edits| !edits.is_empty()) {
                self.version += 1;
                let edits: Vec<_> = edits.iter().map(text_edit).collect();
                sent.change(self.version, &edits);
                commands.push((*id, self.version, LanguageAction::Change(edits)));
            }
            if sent.on_disk != document.on_disk() {
                sent.on_disk = document.on_disk();
                commands.push((*id, sent.version, LanguageAction::Save));
            }
        }
        if !commands.is_empty() {
            self.busy_until = Instant::now() + BUSY;
        }
        for (id, version, action) in commands {
            self.send(id, version, action);
        }
    }

    fn send(&self, document: usize, version: u64, action: LanguageAction) {
        // When the thread is gone, it said why.
        let _ = self.commands.send(LanguageCommand {
            document: document as u64,
            version,
            action,
        });
    }

    /// Asks about a character of a document that `sync` just sent. Returns false when no server
    /// has the document.
    pub fn ask(
        &mut self,
        document: usize,
        question: Question,
        offset: usize,
        text: String,
    ) -> bool {
        self.cancel();
        let Some(version) = self.sent.get(&document).map(|sent| sent.version) else {
            return false;
        };
        self.questions += 1;
        self.asked = Some(Asked {
            id: self.questions,
            question,
            version: self.version,
        });
        self.busy_until = Instant::now() + BUSY;
        let ask = LanguageAction::Ask {
            id: self.questions,
            question,
            offset: offset as u64,
            text,
        };
        self.send(document, version, ask);
        true
    }

    /// The version of the text that `sync` sent last.
    pub fn version(&self, document: usize) -> Option<u64> {
        self.sent.get(&document).map(|sent| sent.version)
    }

    /// Stops waiting for an answer.
    pub fn cancel(&mut self) -> Option<Question> {
        let asked = self.asked.take()?;
        self.send(0, 0, LanguageAction::Cancel(asked.id));
        Some(asked.question)
    }

    /// The diagnostics of files that are not open. Those of open ones are in `marks`.
    pub fn problems(&self) -> impl Iterator<Item = (&Path, &[Diagnostic])> {
        let open = |path: &Path| self.sent.values().any(|sent| sent.path == path);
        let files = self.problems.iter();
        files
            .map(|(path, list)| (path.as_path(), list.as_slice()))
            .filter(move |(path, _)| !open(path))
    }

    /// What an answer tells the user. `None` when nobody waits for it any more.
    fn answered(&mut self, id: u64, news: impl FnOnce(Question) -> News) -> Option<News> {
        let asked = self.asked.take_if(|asked| asked.id == id)?;
        // Its places are those of a text that is gone.
        if asked.version != self.version {
            return Some(News::NoAnswer("the text changed meanwhile".to_owned()));
        }
        Some(news(asked.question))
    }

    /// Takes in what the host said, and returns what the user should know.
    pub fn poll(&mut self) -> Vec<News> {
        let mut news = Vec::new();
        for _ in 0..MAX_UPDATES_PER_ANSWER {
            let Ok(update) = self.updates.try_recv() else {
                break;
            };
            self.busy_until = Instant::now() + BUSY;
            match update {
                Update::Event(LanguageEvent::Diagnostics {
                    path,
                    version,
                    list,
                }) => {
                    let path = Path::new(&path);
                    self.problems.remove(path);
                    let known: usize = self.problems.values().map(Vec::len).sum();
                    let room = MAX_PROBLEMS.saturating_sub(known);
                    if !list.is_empty() && room > 0 {
                        let list = list.iter().take(room).cloned().collect();
                        self.problems.insert(path.to_owned(), list);
                    }
                    if !matches!(news.last(), Some(News::Problems)) {
                        news.push(News::Problems);
                    }
                    if let Some(sent) = self.sent.values_mut().find(|sent| sent.path == path) {
                        sent.mark(version, list);
                    }
                }
                Update::Event(LanguageEvent::Server {
                    name,
                    state,
                    reason,
                }) => {
                    news.push(News::Message(match state {
                        ServerState::Ready => format!("{name} is ready"),
                        ServerState::Restarting => format!("{name} starts again: {reason}"),
                        ServerState::Off => format!("{name} is off: {reason}"),
                    }));
                }
                Update::Event(LanguageEvent::Places { id, places }) => {
                    news.extend(self.answered(id, |question| News::Places(question, places)));
                }
                Update::Event(LanguageEvent::Text { id, text }) => {
                    news.extend(self.answered(id, |_| News::Text(text)));
                }
                Update::Event(LanguageEvent::Edits { id, files }) => {
                    news.extend(self.answered(id, |question| News::Edits(question, files)));
                }
                Update::Event(LanguageEvent::Completions {
                    id,
                    incomplete,
                    items,
                }) => {
                    let list = |_| News::Completions { incomplete, items };
                    news.extend(self.answered(id, list));
                }
                Update::Event(LanguageEvent::Failure { id, reason }) => {
                    news.extend(self.answered(id, |_| News::NoAnswer(reason)));
                }
                Update::Restarted(reason) => {
                    self.sent.clear();
                    self.problems.clear();
                    news.push(News::Problems);
                    let reason = format!("language servers start again: {reason}");
                    news.push(match self.asked.take() {
                        Some(_) => News::NoAnswer(reason),
                        None => News::Message(reason),
                    });
                }
                Update::Off(reason) => {
                    self.off = true;
                    self.sent.clear();
                    self.problems.clear();
                    news.push(News::Problems);
                    let reason = format!("language servers are off: {reason}");
                    news.push(match self.asked.take() {
                        Some(_) => News::NoAnswer(reason),
                        None => News::Message(reason),
                    });
                }
            }
        }
        news
    }

    pub fn marks(&self, document: usize) -> &[Mark] {
        self.sent.get(&document).map_or(&[], |sent| &sent.marks)
    }

    /// How soon the view may show something new. 0 means never.
    pub fn refresh_ms(&self) -> u16 {
        if self.sent.is_empty() {
            0
        } else if Instant::now() < self.busy_until {
            BUSY_REFRESH_MS
        } else {
            QUIET_REFRESH_MS
        }
    }
}

impl Sent {
    fn change(&mut self, version: u64, edits: &[TextEdit]) {
        for mark in &mut self.marks {
            mark.range = moved(mark.range.clone(), edits);
        }
        self.version = version;
        self.past.push_back((version, edits.to_vec()));
        if self.past.len() > MAX_PAST {
            self.oldest = self
                .past
                .pop_front()
                .map_or(version, |(version, _)| version);
        }
    }

    /// Takes a list for this version or an earlier one, whose places move with the edits since.
    fn mark(&mut self, version: u64, list: Vec<Diagnostic>) {
        // The server ended. Its problems go whatever the text is, and the next one reports anew.
        if version == 0 && list.is_empty() {
            self.marks.clear();
            return;
        }
        if version < self.oldest || version > self.version {
            return;
        }
        while self.past.front().is_some_and(|(made, _)| *made <= version) {
            self.past.pop_front();
        }
        self.oldest = version;
        let place = |offset| usize::try_from(offset).unwrap_or(usize::MAX);
        let marks = list.into_iter().map(|item| {
            let range = place(item.start)..place(item.end);
            let later = self.past.iter();
            Mark {
                range: later.fold(range, |range, (_, edits)| moved(range, edits)),
                severity: item.severity,
                message: item.message,
            }
        });
        self.marks = marks.collect();
    }
}

fn text_edit(edit: &Edit) -> TextEdit {
    let (range, text) = match edit {
        Edit::Insert { at, text } => (*at..*at, text.clone()),
        Edit::Delete { range } => (range.clone(), String::new()),
    };
    TextEdit {
        start: range.start as u64,
        end: range.end as u64,
        text,
    }
}

/// Where a range is after the edits. Text typed at either end stays outside.
pub(crate) fn moved(range: Range<usize>, edits: &[TextEdit]) -> Range<usize> {
    edits.iter().fold(range, |range, edit| {
        let (from, to) = (edit.start as usize, edit.end as usize);
        let new = edit.text.chars().count();
        let after = |at: usize| at - (to - from) + new;
        let start = match range.start {
            at if at >= to => after(at),
            at => at.min(from),
        };
        let end = match range.end {
            at if at <= from => at,
            at if at >= to => after(at),
            _ => from,
        };
        start..end.max(start)
    })
}

/// Keeps a host running and carries messages, so the core never waits for it.
fn work(root: &Path, commands: &Receiver<LanguageCommand>, updates: &Sender<Update>) {
    let mut ends: VecDeque<Instant> = VecDeque::new();
    loop {
        let reason = match Host::start("nvide-lang", "NVIDE_LANG_BIN", Some(root)) {
            Ok(host) => match talk(host, commands, updates) {
                Ok(()) => return,
                Err(error) => error.to_string(),
            },
            // Trying again would not help.
            Err(error) => {
                let _ = updates.send(Update::Off(error.to_string()));
                return;
            }
        };
        let now = Instant::now();
        ends.push_back(now);
        ends.retain(|end| now.duration_since(*end) <= RESTART_WINDOW);
        if ends.len() >= MAX_ENDS {
            let _ = updates.send(Update::Off(reason));
            return;
        }
        thread::sleep(Duration::from_millis(100 << ends.len()));
        if updates.send(Update::Restarted(reason)).is_err() {
            return;
        }
    }
}

/// Returns `Ok` when the core wants no more language features.
fn talk(
    mut host: Host,
    commands: &Receiver<LanguageCommand>,
    updates: &Sender<Update>,
) -> Result<(), Box<dyn Error>> {
    let mut wait = SHORTEST_WAIT;
    loop {
        let mut batch = match commands.recv_timeout(wait) {
            Ok(command) => vec![command],
            Err(RecvTimeoutError::Timeout) => Vec::new(),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let mut bytes: usize = batch.iter().map(size).sum();
        while bytes < MAX_TEXT {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            bytes += size(&command);
            batch.push(command);
        }
        let deadline = Instant::now() + PATIENCE;
        let events = host.client.language_before(&batch, deadline)?;
        wait = if batch.is_empty() && events.is_empty() {
            (wait * 2).min(LONGEST_WAIT)
        } else {
            SHORTEST_WAIT
        };
        for event in events {
            if updates.send(Update::Event(event)).is_err() {
                return Ok(());
            }
        }
    }
}

fn size(command: &LanguageCommand) -> usize {
    match &command.action {
        LanguageAction::Open { text, .. } => text.len(),
        LanguageAction::Change(edits) => edits.iter().map(|edit| edit.text.len() + 64).sum(),
        _ => 64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(start: u64, end: u64, text: &str) -> TextEdit {
        TextEdit {
            start,
            end,
            text: text.to_owned(),
        }
    }

    #[test]
    fn old_answers_are_dropped_and_a_server_that_ends_keeps_the_problems_of_others(
    ) -> std::io::Result<()> {
        let (commands, _received) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let mut servers = Servers {
            root: PathBuf::new(),
            commands,
            updates,
            sent: BTreeMap::new(),
            problems: BTreeMap::new(),
            version: 0,
            busy_until: Instant::now(),
            asked: None,
            questions: 0,
            off: false,
        };
        let root = std::env::temp_dir().join(format!("nvide-old-answers-{}", std::process::id()));
        servers.root.clone_from(&root);
        std::fs::create_dir_all(&root)?;
        let mut documents = BTreeMap::new();
        for (id, name) in ["a.rs", "b.rs"].iter().enumerate() {
            std::fs::write(root.join(name), "text")?;
            let document = Document::open(&root.join(name)).map_err(std::io::Error::other)?;
            documents.insert(id, document);
        }
        servers.sync(&documents, &BTreeMap::new());
        let insert = Edit::Insert {
            at: 0,
            text: "x".to_owned(),
        };
        // The text asked about, another one, and none of them changes before the answer.
        for changed in [Some(0), Some(1), None] {
            assert!(servers.ask(0, Question::Definition, 0, String::new()));
            let edits = changed.map(|id| (id, vec![insert.clone()]));
            servers.sync(&documents, &edits.into_iter().collect());
            let _ = sender.send(Update::Event(LanguageEvent::Places {
                id: servers.questions,
                places: Vec::new(),
            }));
            let news = servers.poll();
            let dropped = matches!(&news[..], [News::NoAnswer(_)]);
            let taken = matches!(&news[..], [News::Places(..)]);
            assert_eq!((dropped, taken), (changed.is_some(), changed.is_none()));
        }

        let _ = sender.send(Update::Event(LanguageEvent::Diagnostics {
            path: "/c.rs".to_owned(),
            version: 0,
            list: vec![Diagnostic {
                start: 0,
                end: 1,
                line: 0,
                column: 0,
                severity: Severity::Error,
                message: String::new(),
            }],
        }));
        let _ = sender.send(Update::Event(LanguageEvent::Server {
            name: "another".to_owned(),
            state: ServerState::Off,
            reason: String::new(),
        }));
        servers.poll();
        assert_eq!(servers.problems().count(), 1);

        // The server of an open file ends, which takes its problems back whatever the text is.
        let path = root.join("a.rs").display().to_string();
        let version = servers.version(0).unwrap_or_default();
        for (version, count) in [(version, 1), (0, 0)] {
            let problem = Diagnostic {
                start: 0,
                end: 1,
                line: 0,
                column: 0,
                severity: Severity::Error,
                message: String::new(),
            };
            let _ = sender.send(Update::Event(LanguageEvent::Diagnostics {
                path: path.clone(),
                version,
                list: vec![problem; count],
            }));
            servers.poll();
            assert_eq!(servers.marks(0).len(), count);
        }
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn ranges_move_with_the_text_around_them() {
        for (change, expected) in [
            (edit(0, 0, "é😀"), 6..9),
            (edit(4, 4, "x"), 5..8),
            (edit(5, 5, "x"), 4..8),
            (edit(7, 7, "x"), 4..7),
            (edit(0, 2, ""), 2..5),
            (edit(2, 5, "x"), 2..5),
            (edit(6, 9, "x"), 4..6),
            (edit(3, 8, "x"), 3..3),
            (edit(8, 9, ""), 4..7),
        ] {
            assert_eq!(
                moved(4..7, std::slice::from_ref(&change)),
                expected,
                "{change:?}"
            );
        }
        assert_eq!(moved(4..7, &[edit(0, 0, "ab"), edit(6, 7, "")]), 6..8);
    }

    #[test]
    fn late_diagnostics_land_in_the_current_text() {
        let mut sent = Sent {
            path: PathBuf::new(),
            version: 5,
            on_disk: None,
            oldest: 5,
            past: VecDeque::new(),
            marks: Vec::new(),
        };
        let list = |start| {
            vec![Diagnostic {
                start,
                end: start + 1,
                line: 0,
                column: 0,
                severity: Severity::Error,
                message: String::new(),
            }]
        };
        let at = |sent: &Sent| sent.marks.iter().map(|m| m.range.start).collect::<Vec<_>>();
        sent.change(6, &[edit(0, 0, "a")]);
        sent.change(9, &[edit(0, 0, "bc")]);
        for (version, expected) in [(5, 13), (6, 12), (9, 10)] {
            sent.mark(version, list(10));
            assert_eq!(at(&sent), [expected]);
        }
        // Lists for a text from before or after what is known change nothing.
        for version in [5, 6, 10] {
            sent.mark(version, Vec::new());
            assert_eq!(at(&sent), [10]);
        }
        for version in 10..10 + MAX_PAST as u64 + 1 {
            sent.change(version, &[edit(0, 0, "x")]);
        }
        sent.mark(9, Vec::new());
        assert_eq!(at(&sent), [10 + MAX_PAST + 1], "too old to place");
        sent.mark(0, list(1));
        assert_eq!(at(&sent), [10 + MAX_PAST + 1], "not a list for this text");
    }
}
