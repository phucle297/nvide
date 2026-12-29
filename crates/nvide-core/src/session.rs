//! What a project looked like, kept so it can be opened again (ADR-0028), and the edits made since
//! (ADR-0029).

use crate::{
    document::{write_atomically, Fingerprint},
    layout::{Layout, WindowId},
};
use nvide_buffer::{Buffer, CursorSnapshot, Edit, EditBatch, RopeBuffer};
use nvide_ipc::FileLock;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HEADER: &str = "nvide-session 1";
const LOG_HEADER: &str = "nvide-log 1";
/// A record starts with its length and a hash of that, in 16 digits each.
const PREFIX: usize = 32;
const HASH: usize = 16;
/// Splits can nest no deeper in a file than any screen allows.
const MAX_DEPTH: usize = 64;
/// How often and how long to wait for an editor that is just closing.
const LOCK_RETRIES: u32 = 10;
const LOCK_WAIT: Duration = Duration::from_millis(30);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unsaved {
    pub text: String,
    /// The file content the text started from.
    pub on_disk: Option<Fingerprint>,
}

/// Without a path the document is Untitled.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SavedDocument {
    pub path: Option<PathBuf>,
    pub unsaved: Option<Unsaved>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedTab {
    pub document: usize,
    pub offset: usize,
    pub top: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedWindow {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub documents: BTreeMap<usize, SavedDocument>,
    pub windows: BTreeMap<WindowId, SavedWindow>,
    pub layout: Layout,
    pub focused: WindowId,
    pub explorer: Option<PathBuf>,
    pub in_explorer: bool,
}

/// The session file of one project. Only one editor at a time can hold it.
pub struct Store {
    file: PathBuf,
    _lock: FileLock,
    /// The content last written, so an unchanged session is not written again.
    written: Option<u64>,
    /// Continues the session last written. Without it nothing can be logged.
    log: Option<fs::File>,
    logged: usize,
}

pub enum Found {
    Nothing,
    Session {
        session: Session,
        /// Where a log is kept that could be read only in part.
        damaged_log: Option<PathBuf>,
    },
    /// The file cannot be used and is kept at this path.
    Damaged(PathBuf),
}

impl Store {
    /// Returns `None` when another editor holds the session of `project`.
    pub fn open(directory: &Path, project: &Path) -> io::Result<Option<Self>> {
        create_private(directory)?;
        let name = format!("{:016x}", hash(project.as_os_str().as_encoded_bytes()));
        let lock = directory.join(format!("{name}.lock"));
        for _ in 0..LOCK_RETRIES {
            if let Some(lock) = FileLock::try_lock(&lock)? {
                return Ok(Some(Self {
                    file: directory.join(name),
                    _lock: lock,
                    written: None,
                    log: None,
                    logged: 0,
                }));
            }
            thread::sleep(LOCK_WAIT);
        }
        Ok(None)
    }

    pub fn read(&self) -> io::Result<Found> {
        let bytes = match fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Nothing),
            Err(error) => return Err(error),
        };
        let log = match fs::read(self.log_file()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            log => log?,
        };
        if let Some(mut session) = std::str::from_utf8(&bytes).ok().and_then(decode) {
            let damaged = replay(&mut session, hash(&bytes), &log).is_err();
            return Ok(Found::Session {
                session,
                damaged_log: damaged.then(|| self.keep_damaged_log()).transpose()?,
            });
        }
        if !log.is_empty() {
            self.keep_damaged_log()?;
        }
        let kept = self.file.with_extension(damaged_name());
        fs::rename(&self.file, &kept)?;
        Ok(Found::Damaged(kept))
    }

    fn log_file(&self) -> PathBuf {
        self.file.with_extension("log")
    }

    fn keep_damaged_log(&self) -> io::Result<PathBuf> {
        let kept = self.file.with_extension(format!("log.{}", damaged_name()));
        fs::rename(self.log_file(), &kept)?;
        Ok(kept)
    }

    /// Stores a session and starts an empty log after it.
    pub fn write(&mut self, session: &Session) -> io::Result<()> {
        let text = encode(session)?;
        let content = hash(text.as_bytes());
        if self.written == Some(content) && self.log.is_some() && self.logged == 0 {
            return Ok(());
        }
        self.log = None;
        // Typing must not wait for a busy disk. A crash of the editor does not need it either.
        write_atomically(&self.file, text.as_bytes(), None)?;
        self.written = Some(content);
        // Until here the old log continues another session, so a crash in between ignores it.
        let mut log = fs::File::create(self.log_file())?;
        log.write_all(log_header(content).as_bytes())?;
        self.log = Some(log);
        self.logged = 0;
        Ok(())
    }

    /// Hands the edits of one request to the operating system, so they outlive this process.
    pub fn append(&mut self, edits: &[(usize, Vec<Edit>)]) -> io::Result<()> {
        // Taken away unless all of the record is written, because nothing may follow half of one.
        let mut log = self
            .log
            .take()
            .ok_or_else(|| io::Error::other("no session"))?;
        let record = encode_record(edits);
        log.write_all(record.as_bytes())?;
        self.logged += record.len();
        self.log = Some(log);
        Ok(())
    }

    pub fn logged(&self) -> usize {
        self.logged
    }

    pub fn remove(mut self) -> io::Result<()> {
        self.log = None;
        // The log means nothing without its session, so the session goes first.
        for file in [self.file.clone(), self.log_file()] {
            match fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }
}

fn damaged_name() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    format!("damaged-{}", now.unwrap_or_default().as_secs())
}

struct DamagedLog;

/// Applies the log to the unsaved text of the session whose hash is `content`.
fn replay(session: &mut Session, content: u64, log: &[u8]) -> Result<(), DamagedLog> {
    let expected = log_header(content);
    let Some((header, mut rest)) = log.split_at_checked(expected.len()) else {
        // A crash can leave a log that was just begun.
        return if expected.as_bytes().starts_with(log) {
            Ok(())
        } else {
            Err(DamagedLog)
        };
    };
    if header != expected.as_bytes() {
        // A crash can also leave the log of the session before.
        let other = header
            .strip_prefix(LOG_HEADER.as_bytes())
            .and_then(|rest| std::str::from_utf8(rest.get(1..=HASH)?).ok())
            .and_then(|other| u64::from_str_radix(other, 16).ok());
        let is_whole = other.is_some_and(|other| header == log_header(other).as_bytes());
        return if is_whole { Ok(()) } else { Err(DamagedLog) };
    }
    let mut buffers = BTreeMap::new();
    let mut result = Ok(());
    // Less than a whole record is what a crash leaves of a request that was not answered.
    while rest.len() >= PREFIX {
        let (prefix, after) = rest.split_at(PREFIX);
        let Some(len) = record_len(prefix) else {
            result = Err(DamagedLog);
            break;
        };
        if after.len() < len.saturating_add(HASH) {
            break;
        }
        let (body, after) = after.split_at(len);
        let (check, after) = after.split_at(HASH);
        let edits = (check == format!("{:016x}", hash(body)).as_bytes())
            .then(|| decode_record(body))
            .flatten();
        let applied = edits.and_then(|edits| apply(session, &mut buffers, edits));
        if applied.is_none() {
            result = Err(DamagedLog);
            break;
        }
        rest = after;
    }
    for (id, buffer) in buffers {
        let document = session.documents.get_mut(&id);
        if let Some(unsaved) = document.and_then(|document| document.unsaved.as_mut()) {
            unsaved.text = buffer.text();
        }
    }
    result
}

/// Names the session that a log continues, with a check.
fn log_header(content: u64) -> String {
    let content = format!("{content:016x}");
    format!("{LOG_HEADER} {content} {:016x}\n", hash(content.as_bytes()))
}

fn record_len(prefix: &[u8]) -> Option<usize> {
    let (len, check) = prefix.split_at(PREFIX / 2);
    if check != format!("{:016x}", hash(len)).as_bytes() {
        return None;
    }
    usize::from_str_radix(std::str::from_utf8(len).ok()?, 16).ok()
}

fn apply(
    session: &Session,
    buffers: &mut BTreeMap<usize, RopeBuffer>,
    edits: Vec<(usize, Vec<Edit>)>,
) -> Option<()> {
    for (id, edits) in edits {
        let unsaved = session.documents.get(&id)?.unsaved.as_ref()?;
        let buffer = buffers
            .entry(id)
            .or_insert_with(|| RopeBuffer::new(&unsaved.text));
        buffer
            .apply_batch(EditBatch {
                edits,
                before: CursorSnapshot::default(),
                after: CursorSnapshot::default(),
            })
            .ok()?;
    }
    Some(())
}

fn encode_record(edits: &[(usize, Vec<Edit>)]) -> String {
    let mut body = String::new();
    put_number(&mut body, edits.len());
    for (id, edits) in edits {
        put_number(&mut body, *id);
        put_number(&mut body, edits.len());
        for edit in edits {
            match edit {
                Edit::Insert { at, text } => {
                    put(&mut body, "insert");
                    put_number(&mut body, *at);
                    put(&mut body, text);
                }
                Edit::Delete { range } => {
                    put(&mut body, "delete");
                    put_number(&mut body, range.start);
                    put_number(&mut body, range.end);
                }
            }
        }
    }
    let len = format!("{:016x}", body.len());
    let check = hash(len.as_bytes());
    format!("{len}{check:016x}{body}{:016x}", hash(body.as_bytes()))
}

fn decode_record(body: &[u8]) -> Option<Vec<(usize, Vec<Edit>)>> {
    let mut values = Values(std::str::from_utf8(body).ok()?);
    let mut record = Vec::new();
    for _ in 0..values.number()? {
        let id = values.number()?;
        let mut edits = Vec::new();
        for _ in 0..values.number()? {
            edits.push(match values.next()? {
                "insert" => Edit::Insert {
                    at: values.number()?,
                    text: values.next()?.to_owned(),
                },
                "delete" => Edit::Delete {
                    range: values.number()?..values.number()?,
                },
                _ => return None,
            });
        }
        record.push((id, edits));
    }
    values.0.is_empty().then_some(record)
}

/// Unsaved text can be private, so only the user may look inside.
pub(crate) fn create_private(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

/// FNV-1a. File names and checks need a hash that stays the same in every release.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

// The file is a header line with a hash of the rest, then values in a fixed order. Each value is
// written as `length:value`, so text needs no escapes.

fn encode(session: &Session) -> io::Result<String> {
    let mut body = String::new();
    put_number(&mut body, session.documents.len());
    for (id, document) in &session.documents {
        put_number(&mut body, *id);
        put_path(&mut body, document.path.as_deref())?;
        put_number(&mut body, usize::from(document.unsaved.is_some()));
        if let Some(unsaved) = &document.unsaved {
            put(&mut body, &unsaved.text);
            let (len, hash) = unsaved.on_disk.map_or((0, 0), |disk| (disk.len, disk.hash));
            put_number(&mut body, usize::from(unsaved.on_disk.is_some()));
            put_number(&mut body, len);
            put(&mut body, &hash.to_string());
        }
    }
    put_number(&mut body, session.windows.len());
    for (id, window) in &session.windows {
        put_number(&mut body, *id);
        put_number(&mut body, window.active);
        put_number(&mut body, window.tabs.len());
        for tab in &window.tabs {
            put_number(&mut body, tab.document);
            put_number(&mut body, tab.offset);
            put_number(&mut body, tab.top);
        }
    }
    put_layout(&mut body, &session.layout);
    put_number(&mut body, session.focused);
    put_path(&mut body, session.explorer.as_deref())?;
    put_number(&mut body, usize::from(session.in_explorer));
    Ok(format!("{HEADER} {:016x}\n{body}", hash(body.as_bytes())))
}

pub(crate) fn put(body: &mut String, value: &str) {
    body.push_str(&value.len().to_string());
    body.push(':');
    body.push_str(value);
}

fn put_number(body: &mut String, value: usize) {
    put(body, &value.to_string());
}

fn put_path(body: &mut String, path: Option<&Path>) -> io::Result<()> {
    let text = path.map_or(Some(""), Path::to_str);
    put(
        body,
        text.ok_or_else(|| io::Error::other("a path is not UTF-8"))?,
    );
    Ok(())
}

fn put_layout(body: &mut String, layout: &Layout) {
    match layout {
        Layout::Window(id) => {
            put(body, "window");
            put_number(body, *id);
        }
        Layout::Split { vertical, children } => {
            put(body, if *vertical { "columns" } else { "rows" });
            put_number(body, children.len());
            for child in children {
                put_layout(body, child);
            }
        }
    }
}

/// Returns `None` for anything `encode` would not have written.
fn decode(text: &str) -> Option<Session> {
    let (header, body) = text.split_once('\n')?;
    if header != format!("{HEADER} {:016x}", hash(body.as_bytes())) {
        return None;
    }
    let mut values = Values(body);
    let mut documents = BTreeMap::new();
    for _ in 0..values.number()? {
        let id = values.number()?;
        let path = values.path()?;
        let unsaved = if values.flag()? {
            let text = values.next()?.to_owned();
            let exists = values.flag()?;
            let len = values.number()?;
            let hash = values.next()?.parse().ok()?;
            let on_disk = exists.then_some(Fingerprint { len, hash });
            Some(Unsaved { text, on_disk })
        } else {
            None
        };
        documents.insert(id, SavedDocument { path, unsaved });
    }
    let mut windows = BTreeMap::new();
    for _ in 0..values.number()? {
        let id = values.number()?;
        let active = values.number()?;
        let mut tabs = Vec::new();
        for _ in 0..values.number()? {
            tabs.push(SavedTab {
                document: values.number()?,
                offset: values.number()?,
                top: values.number()?,
            });
        }
        windows.insert(id, SavedWindow { tabs, active });
    }
    let session = Session {
        documents,
        windows,
        layout: values.layout(MAX_DEPTH)?,
        focused: values.number()?,
        explorer: values.path()?,
        in_explorer: values.flag()?,
    };
    (values.0.is_empty() && is_consistent(&session)).then_some(session)
}

/// Checks what the workspace relies on: every window is placed once and shows a known document.
fn is_consistent(session: &Session) -> bool {
    let mut placed = session.layout.windows();
    placed.sort_unstable();
    let windows = session.windows.values();
    let mut tabs = windows.clone().flat_map(|window| &window.tabs);
    let is_shown = |id: &usize| tabs.clone().any(|tab| tab.document == *id);
    placed.iter().eq(session.windows.keys())
        && session.windows.contains_key(&session.focused)
        && (session.explorer.is_some() || !session.in_explorer)
        && session.documents.keys().all(is_shown)
        && windows
            .clone()
            .all(|window| window.active < window.tabs.len())
        && tabs.all(|tab| session.documents.contains_key(&tab.document))
}

pub(crate) struct Values<'a>(pub &'a str);

impl<'a> Values<'a> {
    pub fn next(&mut self) -> Option<&'a str> {
        let (len, rest) = self.0.split_once(':')?;
        let len = len.parse().ok()?;
        let value = rest.get(..len)?;
        self.0 = &rest[len..];
        Some(value)
    }

    fn number(&mut self) -> Option<usize> {
        self.next()?.parse().ok()
    }

    fn flag(&mut self) -> Option<bool> {
        match self.next()? {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }

    fn path(&mut self) -> Option<Option<PathBuf>> {
        let path = self.next()?;
        Some((!path.is_empty()).then(|| PathBuf::from(path)))
    }

    fn layout(&mut self, depth: usize) -> Option<Layout> {
        let vertical = match self.next()? {
            "window" => return Some(Layout::Window(self.number()?)),
            "columns" => true,
            "rows" => false,
            _ => return None,
        };
        let depth = depth.checked_sub(1)?;
        let count = self.number()?;
        let children: Option<Vec<_>> = (0..count).map(|_| self.layout(depth)).collect();
        let children = children.filter(|children| children.len() > 1)?;
        Some(Layout::Split { vertical, children })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn session() -> Session {
        let tab = |document, offset| SavedTab {
            document,
            offset,
            top: 3,
        };
        let window = |tabs, active| SavedWindow { tabs, active };
        Session {
            documents: BTreeMap::from([
                (
                    1,
                    SavedDocument {
                        path: Some(PathBuf::from("/a/5:b\n.rs")),
                        unsaved: None,
                    },
                ),
                (
                    4,
                    SavedDocument {
                        path: None,
                        unsaved: Some(Unsaved {
                            text: "λ 3:x\r\n".to_owned(),
                            on_disk: Some(Fingerprint {
                                len: 9,
                                hash: u64::MAX,
                            }),
                        }),
                    },
                ),
            ]),
            windows: BTreeMap::from([
                (2, window(vec![tab(1, 7)], 0)),
                (3, window(vec![tab(1, 0), tab(4, 2)], 1)),
                (5, window(vec![tab(4, 0)], 0)),
            ]),
            layout: Layout::Split {
                vertical: true,
                children: vec![
                    Layout::Window(3),
                    Layout::Split {
                        vertical: false,
                        children: vec![Layout::Window(5), Layout::Window(2)],
                    },
                ],
            },
            focused: 5,
            explorer: Some(PathBuf::from("/a")),
            in_explorer: true,
        }
    }

    #[test]
    fn a_session_survives_a_round_trip_and_no_damage_goes_unnoticed() -> TestResult {
        let text = encode(&session())?;
        assert_eq!(decode(&text), Some(session()));
        for (at, _) in text.char_indices() {
            assert_eq!(decode(&text[..at]), None, "cut at {at}");
            let mut bytes = text.clone().into_bytes();
            bytes[at] ^= 1;
            let changed = String::from_utf8(bytes).ok();
            assert_eq!(changed.as_deref().and_then(decode), None, "changed at {at}");
        }
        Ok(())
    }

    /// The text of document 4 after recovery, and whether the log was damaged.
    fn recovered(log: &[u8]) -> Result<(String, bool), Box<dyn std::error::Error>> {
        let mut session = session();
        let content = hash(encode(&session)?.as_bytes());
        let damaged = replay(&mut session, content, log).is_err();
        let unsaved = session.documents.remove(&4).and_then(|d| d.unsaved);
        Ok((unsaved.ok_or("no unsaved text")?.text, damaged))
    }

    #[test]
    fn a_log_gives_back_every_whole_record_and_no_damage_goes_unnoticed() -> TestResult {
        let insert = |at, text: &str| Edit::Insert {
            at,
            text: text.to_owned(),
        };
        let delete = Edit::Delete { range: 0..2 };
        let requests = [
            vec![(4, vec![insert(0, "é"), insert(1, "1:")])],
            vec![(4, vec![delete, insert(0, "z")])],
        ];
        let texts = ["λ 3:x\r\n", "é1:λ 3:x\r\n", "z:λ 3:x\r\n"];
        let content = hash(encode(&session())?.as_bytes());
        let mut log = log_header(content).into_bytes();
        let mut ends = vec![log.len()];
        for request in &requests {
            log.extend(encode_record(request).into_bytes());
            ends.push(log.len());
        }
        for cut in 0..=log.len() {
            let whole = ends.iter().filter(|end| **end <= cut).count();
            let expected = texts[whole.saturating_sub(1)];
            assert_eq!(
                recovered(&log[..cut])?,
                (expected.to_owned(), false),
                "{cut}"
            );
        }
        for at in 0..log.len() {
            let mut changed = log.clone();
            changed[at] ^= 1;
            let (text, damaged) = recovered(&changed)?;
            let whole = ends.iter().filter(|end| **end <= at).count();
            assert_eq!(
                (text.as_str(), damaged),
                (texts[whole.saturating_sub(1)], true),
                "{at}"
            );
        }

        // The log of another session is old, and edits that do not fit are damage.
        let old = [log_header(7).as_bytes(), &log[ends[0]..]].concat();
        assert_eq!(recovered(&old)?, (texts[0].to_owned(), false));
        assert!(recovered(b"something else")?.1);
        for wrong in [(4, vec![insert(99, "a")]), (1, vec![insert(0, "a")])] {
            let mut log = log[..ends[0]].to_vec();
            log.extend(encode_record(&[wrong]).into_bytes());
            assert_eq!(recovered(&log)?, (texts[0].to_owned(), true));
        }
        Ok(())
    }

    #[test]
    fn a_session_the_workspace_could_not_show_is_refused() -> TestResult {
        let break_it: [fn(&mut Session); 7] = [
            |s| s.focused = 9,
            |s| s.layout = Layout::Window(5),
            |s| s.explorer = None,
            |s| {
                s.documents.remove(&4);
            },
            |s| {
                s.windows.insert(
                    2,
                    SavedWindow {
                        tabs: Vec::new(),
                        active: 0,
                    },
                );
            },
            |s| {
                s.windows.remove(&2);
            },
            |s| {
                s.layout = Layout::Split {
                    vertical: true,
                    children: Vec::new(),
                }
            },
        ];
        for (index, change) in break_it.iter().enumerate() {
            let mut broken = session();
            change(&mut broken);
            assert_eq!(decode(&encode(&broken)?), None, "case {index}");
        }
        Ok(())
    }

    #[test]
    fn one_editor_holds_a_session_and_a_damaged_file_is_kept() -> TestResult {
        let directory = std::env::temp_dir().join(format!("nvide-store-{}", std::process::id()));
        let project = Path::new("/project");
        let mut store = Store::open(&directory, project)?.ok_or("the session is held")?;
        assert!(Store::open(&directory, project)?.is_none());
        assert!(Store::open(&directory, Path::new("/other"))?.is_some());

        assert!(matches!(store.read()?, Found::Nothing));
        store.write(&session())?;
        assert!(matches!(
            store.read()?,
            Found::Session { session: found, damaged_log: None } if found == session()
        ));
        // A damaged log is kept beside the session and named.
        let whole = fs::read(store.log_file())?;
        let damaged = [
            &whole[..],
            b"junk that is longer than the start of a record",
        ]
        .concat();
        fs::write(store.log_file(), &damaged)?;
        let Found::Session { damaged_log, .. } = store.read()? else {
            return Err("the session was not found".into());
        };
        let kept = damaged_log.ok_or("the damage went unnoticed")?;
        assert_eq!(fs::read(kept)?, damaged);
        assert!(!store.log_file().exists());
        fs::write(&store.file, "nvide-session 1 junk")?;
        let Found::Damaged(kept) = store.read()? else {
            return Err("a damaged session was accepted".into());
        };
        assert_eq!(fs::read_to_string(kept)?, "nvide-session 1 junk");
        assert!(matches!(store.read()?, Found::Nothing));

        drop(store);
        let store = Store::open(&directory, project)?.ok_or("the session is still held")?;
        store.remove()?;
        fs::remove_dir_all(directory)?;
        Ok(())
    }
}
