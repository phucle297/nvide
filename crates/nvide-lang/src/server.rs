use crate::{message, text};
use nvide_ipc::schema::{
    Completion, Diagnostic, FileEdit, LanguageEvent, Place, Question, ServerState, Severity,
    TextEdit,
};
use ropey::Rope;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    ffi::OsString,
    fs, io,
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

/// Messages that wait for a slow server. A server that lets this many pile up is restarted.
const QUEUE: usize = 4_096;
const START_PATIENCE: Duration = Duration::from_secs(60);
/// How long a server may take to end after it was asked to.
const END_PATIENCE: Duration = Duration::from_millis(500);
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_ENDS: usize = 5;
const MAX_DIAGNOSTICS: usize = 2_000;
const MAX_DIAGNOSTIC_CHARS: usize = 1_000;
/// Earlier texts of a document, for diagnostics that come late.
const MAX_PAST: usize = 256;
/// Longer files are not read to place the diagnostics in them.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const INITIALIZE: u64 = 0;
const SHUTDOWN: u64 = 1;
/// Questions of the core are numbered after the requests above.
const FIRST_QUESTION: u64 = 2;
/// About as many references as anyone reads.
const MAX_PLACES: usize = 5_000;
const MAX_PLACE_CHARS: usize = 300;
const MAX_HOVER_CHARS: usize = 20_000;
const MAX_COMPLETIONS: usize = 1_000;
const MAX_LABEL_CHARS: usize = 300;
/// Bounds the changes of one answer well below the NRPC payload limit.
const MAX_EDIT_BYTES: usize = 4 * 1024 * 1024;

/// How to run the server of some languages.
#[derive(Clone, Debug)]
pub struct Program {
    pub name: &'static str,
    /// File extensions and the names that the protocol gives their languages.
    pub languages: &'static [(&'static str, &'static str)],
    pub path: Result<PathBuf, String>,
    pub arguments: Vec<OsString>,
    /// The `initializationOptions` of the protocol.
    pub options: Value,
}

impl Program {
    /// The servers that NVide knows, found in the absolute directories of `PATH`.
    pub fn known() -> Vec<Self> {
        vec![
            Self {
                name: "rust-analyzer",
                languages: &[("rs", "rust")],
                path: find("rust-analyzer"),
                arguments: Vec::new(),
                options: Value::Null,
            },
            Self {
                name: "typescript-language-server",
                languages: &[
                    ("ts", "typescript"),
                    ("mts", "typescript"),
                    ("cts", "typescript"),
                    ("tsx", "typescriptreact"),
                    ("js", "javascript"),
                    ("mjs", "javascript"),
                    ("cjs", "javascript"),
                    ("jsx", "javascriptreact"),
                ],
                path: find("typescript-language-server"),
                arguments: vec!["--stdio".into()],
                // NVide does not ask for the import that such a suggestion needs.
                options: json!({"preferences": {"includeCompletionsForModuleExports": false}}),
            },
        ]
    }

    fn language(&self, path: &Path) -> Option<&'static str> {
        let extension = path.extension()?.to_str()?;
        let mut languages = self.languages.iter();
        Some(languages.find(|(known, _)| *known == extension)?.1)
    }
}

/// A relative directory in `PATH` would let the project choose the program.
fn find(name: &str) -> Result<PathBuf, String> {
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| {
            endings
                .iter()
                .map(move |end| directory.join(format!("{name}{end}")))
        })
        .find(|path| is_program(path))
        .ok_or_else(|| format!("{name} is not installed"))
}

fn is_program(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 == 0 {
        return false;
    }
    metadata.is_file()
}

struct Document {
    path: PathBuf,
    uri: String,
    language: &'static str,
    server: usize,
    version: u64,
    text: Rope,
    past: VecDeque<(u64, Rope)>,
}

struct Asked {
    server: usize,
    question: Question,
    document: u64,
    offset: u64,
    uri: String,
    changes: u64,
}

/// The servers of one project and the documents they know.
pub struct Host {
    root: PathBuf,
    servers: Vec<Server>,
    documents: BTreeMap<u64, Document>,
    /// The questions without an answer.
    asked: BTreeMap<u64, Asked>,
    /// Counts what the core said about documents, to notice changes after a question.
    changes: u64,
    /// What to say about questions that no server got.
    failures: Vec<LanguageEvent>,
}

impl Host {
    pub fn new(root: PathBuf, programs: Vec<Program>) -> Self {
        let servers = programs.into_iter().map(|program| Server {
            program,
            state: State::Idle,
            ends: VecDeque::new(),
            reported: BTreeSet::new(),
        });
        Self {
            root,
            servers: servers.collect(),
            documents: BTreeMap::new(),
            asked: BTreeMap::new(),
            changes: 0,
            failures: Vec::new(),
        }
    }

    /// Opens a document, and starts its server when it is the first one. Returns false when no
    /// server takes it.
    pub fn open(&mut self, id: u64, path: &Path, version: u64, content: &str) -> bool {
        self.close(id);
        self.changes += 1;
        let mut servers = self.servers.iter().enumerate();
        let known = servers.find_map(|(at, server)| Some((at, server.program.language(path)?)));
        let (Some((server, language)), Some(uri)) = (known, text::to_uri(path)) else {
            return false;
        };
        if text::has_lone_return(content) {
            return false;
        }
        let document = Document {
            path: path.to_owned(),
            uri,
            language,
            server,
            version,
            text: Rope::from_str(content),
            past: VecDeque::new(),
        };
        self.servers[server].tell("textDocument/didOpen", opened(&document));
        self.documents.insert(id, document);
        if matches!(self.servers[server].state, State::Idle) {
            self.servers[server].state = State::Waiting(Instant::now());
        }
        true
    }

    /// Returns false when the edits do not fit, after which the document must be opened again.
    pub fn change(&mut self, id: u64, version: u64, edits: &[TextEdit]) -> bool {
        let Some(document) = self.documents.get_mut(&id) else {
            return false;
        };
        self.changes += 1;
        let before = document.text.clone();
        let Some(changes) = text::apply(&mut document.text, edits) else {
            return false;
        };
        document.past.push_back((document.version, before));
        if document.past.len() > MAX_PAST {
            document.past.pop_front();
        }
        document.version = version;
        let parameters = json!({
            "textDocument": {"uri": document.uri, "version": version},
            "contentChanges": changes,
        });
        self.servers[document.server].tell("textDocument/didChange", parameters);
        true
    }

    /// Some servers check the whole project only when a file is saved.
    pub fn save(&mut self, id: u64) {
        if let Some(document) = self.documents.get(&id) {
            let parameters = json!({"textDocument": {"uri": document.uri}});
            self.servers[document.server].tell("textDocument/didSave", parameters);
        }
    }

    pub fn close(&mut self, id: u64) {
        if let Some(document) = self.documents.remove(&id) {
            self.changes += 1;
            let parameters = json!({"textDocument": {"uri": document.uri}});
            self.servers[document.server].tell("textDocument/didClose", parameters);
        }
    }

    /// Asks about the symbol at a character of a document. `poll` returns the answer. `name` is
    /// the new name for `Rename`.
    pub fn ask(&mut self, id: u64, document: u64, question: Question, offset: u64, name: &str) {
        let reason = match self.try_ask(id, document, question, offset, name) {
            Ok(()) => return,
            Err(reason) => reason,
        };
        self.failures.push(LanguageEvent::Failure { id, reason });
    }

    fn try_ask(
        &mut self,
        id: u64,
        document: u64,
        question: Question,
        offset: u64,
        name: &str,
    ) -> Result<(), String> {
        let id_of_document = document;
        let document = self.documents.get(&document);
        let document = document.ok_or("no language server takes this file")?;
        let server = &mut self.servers[document.server];
        if !matches!(server.state, State::Running(_)) {
            return Err(format!("{} is not ready", server.program.name));
        }
        let position = usize::try_from(offset).ok();
        let position = position.and_then(|offset| text::to_lsp(&document.text, offset));
        let position = position.ok_or("the place is outside the text")?;
        let mut parameters = json!({
            "textDocument": {"uri": document.uri},
            "position": position,
        });
        let method = match question {
            Question::Definition => "textDocument/definition",
            Question::References => {
                parameters["context"] = json!({"includeDeclaration": true});
                "textDocument/references"
            }
            Question::Hover => "textDocument/hover",
            Question::Complete => "textDocument/completion",
            Question::Rename => {
                parameters["newName"] = json!(name);
                "textDocument/rename"
            }
            Question::Format => {
                let (spaces, width) = text::indentation(&document.text);
                parameters = json!({
                    "textDocument": {"uri": document.uri},
                    "options": {"tabSize": width, "insertSpaces": spaces},
                });
                "textDocument/formatting"
            }
        };
        server.send(json!({
            "jsonrpc": "2.0",
            "id": id + FIRST_QUESTION,
            "method": method,
            "params": parameters,
        }));
        let asked = Asked {
            server: document.server,
            question,
            document: id_of_document,
            offset,
            uri: document.uri.clone(),
            changes: self.changes,
        };
        self.asked.insert(id, asked);
        Ok(())
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(asked) = self.asked.remove(&id) {
            let parameters = json!({"id": id + FIRST_QUESTION});
            self.servers[asked.server].tell("$/cancelRequest", parameters);
        }
    }

    /// Does what is due and returns what the servers said since the last call. Never waits.
    pub fn poll(&mut self) -> Vec<LanguageEvent> {
        let mut events = Vec::new();
        for at in 0..self.servers.len() {
            self.poll_server(at, &mut events);
            if !matches!(self.servers[at].state, State::Running(_)) {
                // A server that starts again does not know what the last one was asked.
                self.asked.retain(|id, asked| {
                    if asked.server == at {
                        let reason = "the language server ended".to_owned();
                        events.push(LanguageEvent::Failure { id: *id, reason });
                    }
                    asked.server != at
                });
            }
        }
        events.append(&mut self.failures);
        events
    }

    fn poll_server(&mut self, at: usize, events: &mut Vec<LanguageEvent>) {
        let server = &mut self.servers[at];
        if matches!(server.state, State::Waiting(due) if Instant::now() >= due) {
            server.start(&self.root, events);
        }
        // One round is bounded, so a flood cannot hold back the other servers.
        for _ in 0..QUEUE {
            let received = match &self.servers[at].state {
                State::Starting(process, since) if since.elapsed() <= START_PATIENCE => {
                    process.received.try_recv()
                }
                State::Starting(..) => {
                    self.servers[at].ended("it did not start in time", events);
                    return;
                }
                State::Running(process) if process.overrun => {
                    self.servers[at].ended("it does not read its messages", events);
                    return;
                }
                State::Running(process) => process.received.try_recv(),
                State::Idle | State::Waiting(_) | State::Off => return,
            };
            match received {
                Ok(Ok(message)) => self.receive(at, &message, events),
                Ok(Err(reason)) => {
                    self.servers[at].ended(&reason, events);
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.servers[at].ended("it ended", events);
                    return;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
    }

    fn receive(&mut self, at: usize, message: &Value, events: &mut Vec<LanguageEvent>) {
        let server = &mut self.servers[at];
        match (message["method"].as_str(), message.get("id")) {
            (Some(method), Some(id)) => server.send(answer(method, id, &message["params"])),
            (Some("textDocument/publishDiagnostics"), None) => {
                let event = self.diagnostics(&message["params"]);
                if let Some(LanguageEvent::Diagnostics { path, list, .. }) = &event {
                    let reported = &mut self.servers[at].reported;
                    if list.is_empty() {
                        reported.remove(path);
                    } else {
                        reported.insert(path.clone());
                    }
                }
                events.extend(event);
            }
            (None, Some(id)) if id.as_u64() == Some(INITIALIZE) => {
                if message.get("result").is_none() {
                    let reason = message["error"]["message"].as_str();
                    let reason = reason.unwrap_or("it refused to start").to_owned();
                    server.ended(&reason, events);
                    return;
                }
                server.state = match std::mem::replace(&mut server.state, State::Off) {
                    State::Starting(process, _) => State::Running(process),
                    state => state,
                };
                server.tell("initialized", json!({}));
                // The same path brings a restarted server up to date.
                for document in self.documents.values().filter(|d| d.server == at) {
                    server.tell("textDocument/didOpen", opened(document));
                }
                events.push(happened(server.program.name, ServerState::Ready, ""));
            }
            (None, Some(id)) => {
                let id = id.as_u64().and_then(|id| id.checked_sub(FIRST_QUESTION));
                // The answer to a canceled question is not known here.
                let Some(id) = id.filter(|id| self.asked.get(id).is_some_and(|a| a.server == at))
                else {
                    return;
                };
                if let Some(asked) = self.asked.remove(&id) {
                    events.push(self.answered(id, &asked, message));
                }
            }
            _ => {}
        }
    }

    fn answered(&self, id: u64, asked: &Asked, message: &Value) -> LanguageEvent {
        let Some(result) = message.get("result") else {
            let reason = message["error"]["message"].as_str();
            let reason = reason.unwrap_or("the language server failed").to_owned();
            return LanguageEvent::Failure { id, reason };
        };
        match asked.question {
            Question::Definition | Question::References => LanguageEvent::Places {
                id,
                places: self.places(result),
            },
            Question::Hover => {
                let text = hover_text(&result["contents"]);
                // Some servers send Markdown to everyone. The fences would only be noise.
                let lines = text
                    .lines()
                    .filter(|line| !line.trim_start().starts_with("```"));
                let text = lines.collect::<Vec<_>>().join("\n");
                let text = text.trim().chars().take(MAX_HOVER_CHARS).collect();
                LanguageEvent::Text { id, text }
            }
            Question::Rename | Question::Format => match self.edits(asked, result) {
                Ok(files) => LanguageEvent::Edits { id, files },
                Err(reason) => LanguageEvent::Failure { id, reason },
            },
            Question::Complete => match self.documents.get(&asked.document) {
                Some(document) if asked.changes == self.changes => {
                    let (incomplete, items) = completions(&document.text, asked.offset, result);
                    LanguageEvent::Completions {
                        id,
                        incomplete,
                        items,
                    }
                }
                _ => LanguageEvent::Failure {
                    id,
                    reason: "the text changed meanwhile".to_owned(),
                },
            },
        }
    }

    /// Checks every change, because a part of them would leave the project broken.
    fn edits(&self, asked: &Asked, result: &Value) -> Result<Vec<FileEdit>, String> {
        if asked.changes != self.changes {
            return Err("the text changed meanwhile".to_owned());
        }
        let mut files: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        if let Some(edits) = result.as_array() {
            files.insert(&asked.uri, edits.iter().collect());
        }
        for change in result["documentChanges"].as_array().into_iter().flatten() {
            if change.get("kind").is_some() {
                return Err("this would create, rename, or delete files".to_owned());
            }
            let uri = change["textDocument"]["uri"].as_str();
            let edits = change["edits"].as_array().into_iter().flatten();
            let uri = uri.ok_or("the language server names no file")?;
            files.entry(uri).or_default().extend(edits);
        }
        if result.get("documentChanges").is_none() {
            for (uri, edits) in result["changes"].as_object().into_iter().flatten() {
                files.insert(uri, edits.as_array().into_iter().flatten().collect());
            }
        }
        let mut bytes = 0;
        let mut all = Vec::new();
        for (uri, edits) in files.into_iter().filter(|(_, edits)| !edits.is_empty()) {
            let file = self.file_edit(uri, &edits)?;
            bytes += file.edits.iter().map(|e| e.text.len() + 64).sum::<usize>();
            all.push(file);
        }
        if bytes > MAX_EDIT_BYTES {
            return Err("the changes are too large".to_owned());
        }
        Ok(all)
    }

    fn file_edit(&self, uri: &str, edits: &[&Value]) -> Result<FileEdit, String> {
        let path = text::from_uri(uri).ok_or_else(|| format!("{uri} is not a file"))?;
        let open = self.documents.values().find(|d| same_file(&d.path, &path));
        let from_disk;
        let (path, version, content) = match open {
            Some(document) => (document.path.clone(), document.version, &document.text),
            None => {
                let read = fs::read_to_string(&path);
                let read = read.map_err(|error| format!("{}: {error}", path.display()))?;
                if text::has_lone_return(&read) {
                    return Err(format!("{} has unusual line ends", path.display()));
                }
                from_disk = Rope::from(read);
                (path, 0, &from_disk)
            }
        };
        let place = |at| {
            let at = text::from_lsp(content, at)?;
            Some((content.line_to_char(at.line) + at.column) as u64)
        };
        let edits = edits.iter().map(|edit| {
            let start = place(&edit["range"]["start"])?;
            Some(TextEdit {
                start,
                end: place(&edit["range"]["end"]).filter(|end| start <= *end)?,
                text: edit["newText"].as_str()?.to_owned(),
            })
        });
        let outside = || format!("a change does not fit {}", path.display());
        let mut edits = edits.collect::<Option<Vec<_>>>().ok_or_else(outside)?;
        // Text inserted at one place keeps its order, and goes before what is replaced there.
        edits.sort_by_key(|edit| (edit.start, edit.end));
        if edits.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Err(outside());
        }
        edits.reverse();
        Ok(FileEdit {
            path: path.to_str().ok_or_else(outside)?.to_owned(),
            version,
            length: content.len_chars() as u64,
            edits,
        })
    }

    /// The places of one location or a list of them. Broken ones are left out.
    fn places(&self, result: &Value) -> Vec<Place> {
        let one = std::slice::from_ref(result);
        let locations = result.as_array().map_or(one, Vec::as_slice);
        // Many references are in one file, so each file is read once.
        let mut read: BTreeMap<PathBuf, Option<Rope>> = BTreeMap::new();
        let places = locations.iter().filter_map(|location| {
            let path = text::from_uri(location["uri"].as_str()?)?;
            let start = &location["range"]["start"];
            let mut documents = self.documents.values();
            let open = documents.find(|d| same_file(&d.path, &path));
            let content = match open {
                Some(document) => Some(&document.text),
                None => read
                    .entry(path.clone())
                    .or_insert_with(|| {
                        let length = fs::metadata(&path).ok()?.len();
                        let small = length <= MAX_FILE_BYTES;
                        Some(Rope::from(
                            fs::read_to_string(&path).ok().filter(|_| small)?,
                        ))
                    })
                    .as_ref(),
            };
            // A file that cannot be read still has a place.
            let at = match content {
                Some(content) => text::from_lsp(content, start)?,
                None => text::Position {
                    line: usize::try_from(start["line"].as_u64()?).ok()?,
                    column: usize::try_from(start["character"].as_u64()?).ok()?,
                },
            };
            let line = content.map(|content| content.line(at.line).to_string());
            let line = line.unwrap_or_default();
            Some(Place {
                path: open.map_or(path, |d| d.path.clone()).to_str()?.to_owned(),
                line: at.line as u64,
                column: at.column as u64,
                text: line.trim().chars().take(MAX_PLACE_CHARS).collect(),
            })
        });
        let mut places: Vec<_> = places.take(MAX_PLACES).collect();
        places.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
        places
    }

    /// `None` when the message is broken or for a text that nobody knows any more.
    fn diagnostics(&mut self, parameters: &Value) -> Option<LanguageEvent> {
        let path = text::from_uri(parameters["uri"].as_str()?)?;
        let list = parameters["diagnostics"].as_array()?;
        let mut documents = self.documents.values_mut();
        let from_disk;
        let (path, version, content) = match documents.find(|d| same_file(&d.path, &path)) {
            Some(document) => {
                let version = match &parameters["version"] {
                    // A server that names no version means the last one it was told.
                    Value::Null => document.version,
                    version => version.as_u64()?,
                };
                // Servers answer in order, so nothing asks for the older texts again.
                while document.past.front().is_some_and(|(old, _)| *old < version) {
                    document.past.pop_front();
                }
                let content = match document.past.front() {
                    Some((old, content)) if *old == version => content,
                    _ if document.version == version => &document.text,
                    _ => return None,
                };
                (document.path.clone(), version, content)
            }
            None => {
                from_disk = if list.is_empty() {
                    Rope::new()
                } else if fs::metadata(&path).ok()?.len() <= MAX_FILE_BYTES {
                    Rope::from(fs::read_to_string(&path).ok()?)
                } else {
                    return None;
                };
                (path, 0, &from_disk)
            }
        };
        let list = list.iter().take(MAX_DIAGNOSTICS).map(|item| {
            let (start, end) = (&item["range"]["start"], &item["range"]["end"]);
            let (start, end) = (
                text::from_lsp(content, start)?,
                text::from_lsp(content, end)?,
            );
            let offset = |at: text::Position| (content.line_to_char(at.line) + at.column) as u64;
            let message = item["message"].as_str()?;
            Some(Diagnostic {
                start: offset(start),
                end: offset(end).max(offset(start)),
                line: start.line as u64,
                column: start.column as u64,
                severity: match item["severity"].as_u64() {
                    Some(2) => Severity::Warning,
                    Some(3) => Severity::Information,
                    Some(4) => Severity::Hint,
                    _ => Severity::Error,
                },
                message: message.chars().take(MAX_DIAGNOSTIC_CHARS).collect(),
            })
        });
        Some(LanguageEvent::Diagnostics {
            path: path.to_str()?.to_owned(),
            version,
            list: list.collect::<Option<_>>()?,
        })
    }
}

/// Hover text comes as a string, an object with a value, or a list of those.
/// The suggestions that fit the text before `offset`, in the order of the server, and whether
/// there can be more.
fn completions(content: &Rope, offset: u64, result: &Value) -> (bool, Vec<Completion>) {
    let mut incomplete = result["isIncomplete"] == true;
    let list = result.as_array().or_else(|| result["items"].as_array());
    let mut list: Vec<&Value> = list.into_iter().flatten().collect();
    let order = |item: &Value| {
        let key = item["sortText"].as_str().or_else(|| item["label"].as_str());
        key.unwrap_or_default().to_owned()
    };
    list.sort_by_cached_key(|item| order(item));
    let mut items = Vec::new();
    let mut bytes = 0;
    for item in list {
        // An item that does not make sense is left out; the others are still useful.
        let Some(item) = completion(content, offset, item) else {
            continue;
        };
        bytes += completion_size(&item);
        if items.len() == MAX_COMPLETIONS || bytes > MAX_EDIT_BYTES {
            incomplete = true;
            break;
        }
        items.push(item);
    }
    (incomplete, items)
}

/// About how many bytes an item takes in a message.
pub fn completion_size(item: &Completion) -> usize {
    let texts = [&item.label, &item.detail, &item.filter, &item.edit.text];
    let others = item.others.iter().map(|edit| edit.text.len() + 64);
    texts.iter().map(|text| text.len()).sum::<usize>() + others.sum::<usize>() + 128
}

fn completion(content: &Rope, offset: u64, item: &Value) -> Option<Completion> {
    // The second format has placeholders. NVide told the server that it does not know them.
    if item["insertTextFormat"] == 2 {
        return None;
    }
    let label = item["label"].as_str()?;
    let place = |at: &Value| {
        let at = text::from_lsp(content, at)?;
        Some((content.line_to_char(at.line) + at.column) as u64)
    };
    let read = |edit: &Value| {
        Some(TextEdit {
            start: place(&edit["range"]["start"])?,
            end: place(&edit["range"]["end"])?,
            text: edit["newText"].as_str()?.to_owned(),
        })
    };
    let edit = if item["textEdit"].is_object() {
        read(&item["textEdit"])?
    } else {
        let mut start = usize::try_from(offset).ok()?;
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        while start > 0 && content.get_char(start - 1).is_some_and(is_word) {
            start -= 1;
        }
        TextEdit {
            start: start as u64,
            end: offset,
            text: item["insertText"].as_str().unwrap_or(label).to_owned(),
        }
    };
    let others = item["additionalTextEdits"].as_array();
    let others = others.into_iter().flatten().map(read);
    let mut others = others.collect::<Option<Vec<_>>>()?;
    others.sort_by_key(|edit| (edit.start, edit.end));
    let mut around: Vec<_> = others.iter().chain([&edit]).collect();
    around.sort_by_key(|edit| (edit.start, edit.end));
    let apart = around.windows(2).all(|pair| pair[0].end < pair[1].start);
    let ordered = around.iter().all(|edit| edit.start <= edit.end);
    if !(apart && ordered && (edit.start..=edit.end).contains(&offset)) {
        return None;
    }
    others.reverse();
    let short = |text: &str| text.chars().take(MAX_LABEL_CHARS).collect::<String>();
    let typed = content.get_slice(edit.start as usize..offset as usize)?;
    let item = Completion {
        label: short(label),
        detail: short(item["detail"].as_str().unwrap_or_default()),
        filter: short(item["filterText"].as_str().unwrap_or(label)),
        edit,
        others,
    };
    item.rank(&typed.to_string()).map(|_| item)
}

fn hover_text(contents: &Value) -> String {
    match contents {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let parts: Vec<String> = parts.iter().map(hover_text).collect();
            parts.join("\n")
        }
        _ => contents["value"].as_str().unwrap_or_default().to_owned(),
    }
}

fn happened(name: &str, state: ServerState, reason: &str) -> LanguageEvent {
    LanguageEvent::Server {
        name: name.to_owned(),
        state,
        reason: reason.to_owned(),
    }
}

fn same_file(ours: &Path, theirs: &Path) -> bool {
    ours == theirs
        || (cfg!(windows)
            && text::to_uri(ours)
                .and_then(|uri| text::from_uri(&uri))
                .is_some_and(|ours| ours == theirs))
}

fn opened(document: &Document) -> Value {
    json!({"textDocument": {
        "uri": document.uri,
        "languageId": document.language,
        "version": document.version,
        "text": document.text.to_string(),
    }})
}

/// Servers ask for settings and permissions while they run. NVide has none to give.
fn answer(method: &str, id: &Value, parameters: &Value) -> Value {
    let result = match method {
        "workspace/configuration" => {
            let count = parameters["items"].as_array().map_or(0, Vec::len);
            json!(vec![Value::Null; count])
        }
        "client/registerCapability"
        | "client/unregisterCapability"
        | "window/workDoneProgress/create"
        | "window/showMessageRequest" => Value::Null,
        "workspace/applyEdit" => json!({"applied": false}),
        _ => {
            let error = json!({"code": -32601, "message": "not supported"});
            return json!({"jsonrpc": "2.0", "id": id, "error": error});
        }
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

enum State {
    /// No document needed the server yet.
    Idle,
    /// Starts at this time.
    Waiting(Instant),
    /// The process runs and has not answered `initialize`.
    Starting(Process, Instant),
    Running(Process),
    Off,
}

struct Server {
    program: Program,
    state: State,
    /// When the server ended lately.
    ends: VecDeque<Instant>,
    /// The files that it reported problems for.
    reported: BTreeSet<String>,
}

impl Server {
    fn start(&mut self, root: &Path, events: &mut Vec<LanguageEvent>) {
        let name = self.program.name;
        let started = match (&self.program.path, text::to_uri(root)) {
            (Ok(path), Some(uri)) => Process::start(path, &self.program.arguments, root)
                .map(|process| (process, uri))
                .map_err(|error| error.to_string()),
            (Err(reason), _) => Err(reason.clone()),
            (_, None) => Err("the project path is not UTF-8".to_owned()),
        };
        match started {
            Ok((mut process, uri)) => {
                process.send(initialize(&uri, &self.program.options));
                self.state = State::Starting(process, Instant::now());
            }
            // Trying again would not help.
            Err(reason) => {
                self.state = State::Off;
                events.push(happened(name, ServerState::Off, &reason));
            }
        }
    }

    /// Plans the next start, or gives up when the server ended too often.
    fn ended(&mut self, reason: &str, events: &mut Vec<LanguageEvent>) {
        // The next one says nothing about a file that became fine meanwhile.
        let reported = std::mem::take(&mut self.reported).into_iter();
        events.extend(reported.map(|path| LanguageEvent::Diagnostics {
            path,
            version: 0,
            list: Vec::new(),
        }));
        let now = Instant::now();
        self.ends.push_back(now);
        while self
            .ends
            .front()
            .is_some_and(|end| now.duration_since(*end) > RESTART_WINDOW)
        {
            self.ends.pop_front();
        }
        let name = self.program.name;
        if self.ends.len() >= MAX_ENDS {
            self.state = State::Off;
            events.push(happened(name, ServerState::Off, reason));
        } else {
            let backoff = Duration::from_millis(100 << self.ends.len());
            self.state = State::Waiting(now + backoff);
            events.push(happened(name, ServerState::Restarting, reason));
        }
    }

    /// Notifies a running server. Any other one learns the same when it is ready.
    fn tell(&mut self, method: &str, parameters: Value) {
        if matches!(self.state, State::Running(_)) {
            self.send(json!({"jsonrpc": "2.0", "method": method, "params": parameters}));
        }
    }

    fn send(&mut self, message: Value) {
        if let State::Starting(process, _) | State::Running(process) = &mut self.state {
            process.send(message);
        }
    }
}

fn initialize(root: &str, options: &Value) -> Value {
    let name = root.rsplit('/').next();
    json!({"jsonrpc": "2.0", "id": INITIALIZE, "method": "initialize", "params": {
        "processId": std::process::id(),
        "clientInfo": {"name": "NVide"},
        "rootUri": root,
        "initializationOptions": options,
        "workspaceFolders": [{"uri": root, "name": name}],
        "capabilities": {
            "general": {"positionEncodings": ["utf-16"]},
            "textDocument": {
                "synchronization": {"didSave": true},
                "publishDiagnostics": {"versionSupport": true},
                "completion": {"completionItem": {"snippetSupport": false}},
                "definition": {},
                "references": {},
                "hover": {"contentFormat": ["plaintext"]},
                "rename": {},
                "formatting": {},
            },
            "workspace": {"configuration": true, "workspaceFolders": true},
        },
    }})
}

/// A running server. Dropping it ends the process.
struct Process {
    child: Child,
    /// `None` once the server was asked to end.
    sender: Option<SyncSender<Value>>,
    received: Receiver<Result<Value, String>>,
    overrun: bool,
}

impl Process {
    fn start(path: &Path, arguments: &[OsString], root: &Path) -> io::Result<Self> {
        let mut child = Command::new(path)
            .args(arguments)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (sender, outbox) = mpsc::sync_channel::<Value>(QUEUE);
        let (inbox, received) = mpsc::sync_channel(QUEUE);
        let (input, output) = (child.stdin.take(), child.stdout.take());
        // From here on, dropping the process ends the child.
        let process = Self {
            child,
            sender: Some(sender),
            received,
            overrun: false,
        };
        let (Some(input), Some(output)) = (input, output) else {
            return Err(io::Error::other("the server has no pipes"));
        };
        thread::Builder::new()
            .name("nvide-lang-write".to_owned())
            .spawn(move || {
                let mut input = BufWriter::new(input);
                for message in outbox {
                    if message::write(&mut input, &message).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("nvide-lang-read".to_owned())
            .spawn(move || {
                let mut output = BufReader::new(output);
                loop {
                    let message = match message::read(&mut output) {
                        Ok(Some(Ok(message))) => Ok(message),
                        // A body that is not JSON costs only itself.
                        Ok(Some(Err(_))) => continue,
                        Ok(None) => break,
                        Err(error) => Err(error.to_string()),
                    };
                    let broken = message.is_err();
                    if inbox.send(message).is_err() || broken {
                        break;
                    }
                }
            })?;
        Ok(process)
    }

    fn send(&mut self, message: Value) {
        // A closed queue means that the server ended, which its reader reports.
        if let Some(Err(mpsc::TrySendError::Full(_))) =
            self.sender.as_ref().map(|sender| sender.try_send(message))
        {
            self.overrun = true;
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.send(json!({"jsonrpc": "2.0", "id": SHUTDOWN, "method": "shutdown"}));
        self.send(json!({"jsonrpc": "2.0", "method": "exit"}));
        self.sender = None;
        // A server that does not read would never see the request to end.
        let patience = if self.overrun {
            Duration::ZERO
        } else {
            END_PATIENCE
        };
        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            // Its last messages must not keep the server from ending.
            while self.received.try_recv().is_ok() {}
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
