//! What a project looked like, kept so it can be opened again (ADR-0028), and the edits made since
//! (ADR-0029).

use crate::{
    document::Fingerprint,
    layout::{Layout, WindowId},
};
use nvide_buffer::{Buffer, CursorSnapshot, Edit, EditBatch, RopeBuffer};
use nvide_ipc::FileLock;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const HEADER: &str = "nvide-session 2\n";
/// The first format had one snapshot in a file and its edits in another.
const FIRST_HEADER: &str = "nvide-session 1";
const FIRST_LOG_HEADER: &str = "nvide-log 1";
/// How the record of a snapshot starts. That of edits starts with a number.
const SNAPSHOT: &str = "7:session";
/// A record starts with its length and a hash of that, in 16 digits each.
const PREFIX: usize = 32;
const HASH: usize = 16;
/// Splits can nest no deeper in a file than any screen allows.
const MAX_DEPTH: usize = 64;
/// How often and how long to wait for an editor that is just closing.
const LOCK_RETRIES: u32 = 10;
const LOCK_WAIT: Duration = Duration::from_millis(30);
/// The UI restarts a core that is silent for five seconds, so a busy disk gets less.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// A file is replaced when it has this many times the last snapshot, and `SPARE` bytes.
const MAX_GROWTH: usize = 4;
const SPARE: usize = 1024 * 1024;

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

/// The session file of one project. Only one editor at a time can hold it. The caller never waits
/// for a file to be created or removed, because a busy disk can take seconds for that. It only adds
/// to an open file.
pub struct Store {
    /// The files are this path with a number as extension. The highest one is in use.
    base: PathBuf,
    _lock: FileLock,
    /// Without it nothing can be logged.
    file: Option<fs::File>,
    number: u64,
    /// The highest number so far. None is used twice, because removing a file can take long.
    highest: u64,
    len: usize,
    /// How much of the file is edits after the last snapshot.
    logged: usize,
    /// The hash of the last snapshot, so an unchanged session is not written again.
    written: Option<u64>,
    next: Option<Next>,
    /// How long to wait for the next file when there is no other.
    until: Instant,
    /// Files that the current one replaces, the oldest first.
    old: Vec<PathBuf>,
    /// The end of the last removal, with what is left of it.
    removed: Option<Receiver<Vec<PathBuf>>>,
    /// What to rename before the next file is created, because it is not to be replaced.
    aside: Vec<(PathBuf, PathBuf)>,
}

/// A session once its files are open and read. `None` when another editor holds it.
pub type Opened = Option<(Store, Found)>;

enum Next {
    Creating(u64, Receiver<io::Result<fs::File>>),
    Ready(u64, fs::File),
}

pub enum Found {
    Nothing,
    Session {
        session: Session,
        /// Where a file is kept that could be read only in part.
        damaged: Option<PathBuf>,
    },
    /// The file cannot be used and is kept at this path.
    Damaged(PathBuf),
}

impl Store {
    /// Opens and reads the session of `project`. That creates a file, and can rename one, so the
    /// answer can come late.
    pub fn find(directory: PathBuf, project: PathBuf) -> io::Result<Receiver<io::Result<Opened>>> {
        in_background(move || {
            let Some(mut store) = Self::open(&directory, &project)? else {
                return Ok(None);
            };
            let found = store.read()?;
            Ok(Some((store, found)))
        })
    }

    /// Returns `None` when another editor holds the session of `project`.
    fn open(directory: &Path, project: &Path) -> io::Result<Option<Self>> {
        let until = Instant::now() + PATIENCE;
        create_private(directory)?;
        let name = format!("{:016x}", hash(project.as_os_str().as_encoded_bytes()));
        let base = directory.join(name);
        for _ in 0..LOCK_RETRIES {
            if let Some(lock) = FileLock::try_lock(&base.with_extension("lock"))? {
                return Ok(Some(Self {
                    base,
                    _lock: lock,
                    file: None,
                    number: 0,
                    highest: 0,
                    len: 0,
                    logged: 0,
                    written: None,
                    next: None,
                    until,
                    old: Vec::new(),
                    removed: None,
                    aside: Vec::new(),
                }));
            }
            thread::sleep(LOCK_WAIT);
        }
        Ok(None)
    }

    /// Finds the last session, and goes on in its file.
    fn read(&mut self) -> io::Result<Found> {
        let mut files = self.numbered()?;
        self.highest = files.last().map_or(0, |(number, _)| *number);
        let mut damaged = None;
        let mut begun = None;
        let mut last = None;
        while let Some((number, path)) = files.pop() {
            let bytes = fs::read(&path)?;
            let read = read_records(&bytes);
            if let Some(session) = read.session {
                last = Some((number, path, session, read.len, bytes.len()));
                if read.is_damaged {
                    damaged = last
                        .as_ref()
                        .map(|(_, path, ..)| self.keep(path, true))
                        .transpose()?;
                }
                break;
            }
            if read.is_damaged {
                damaged = Some(self.keep(&path, false)?);
            } else {
                begun = begun.or((bytes.len() > HEADER.len()).then(|| path.clone()));
                self.old.push(path);
            }
        }
        self.old.extend(files.into_iter().map(|(_, path)| path));

        // An older NVide knows only the first format, so the newer session is the last one. A file
        // that was just begun says nothing about that.
        if let Some(first) = modified(&self.base)? {
            let is_last = match &last {
                Some((_, path, ..)) => modified(path)?.is_some_and(|last| last < first),
                None => true,
            };
            if !is_last {
                self.old.extend([self.base.clone(), self.first_log()]);
            } else if let Some((session, damaged_log)) = self.read_first_format()? {
                self.old.extend(last.map(|(_, path, ..)| path));
                let damaged = damaged_log.or(damaged);
                return Ok(Found::Session { session, damaged });
            } else {
                damaged = Some(self.keep(&self.base, false)?);
            }
        }
        if let Some((number, path, session, len, size)) = last {
            // Windows neither cuts nor flushes a file that is open for appending only.
            let mut file = fs::OpenOptions::new().write(true).open(&path)?;
            // Nothing may follow half a record.
            if len < size {
                file.set_len(len as u64)?;
            }
            file.seek(io::SeekFrom::End(0))?;
            (self.file, self.number, self.len) = (Some(file), number, len);
            return Ok(Found::Session { session, damaged });
        }
        // Only the disk can have lost the rest of the only file.
        if let (None, Some(path)) = (&damaged, begun) {
            damaged = Some(self.keep(&path, false)?);
        }
        Ok(damaged.map_or(Found::Nothing, Found::Damaged))
    }

    /// Leaves the files of the session that `read` found alone, and goes on in a new one. Returns
    /// where they are then.
    pub fn set_aside(&mut self) -> PathBuf {
        let files = match self.file.take() {
            Some(_) => vec![self.numbered_path(self.number)],
            None => vec![self.base.clone(), self.first_log()],
        };
        self.number = 0;
        self.old.retain(|old| !files.contains(old));
        let kept = |path: &PathBuf| (path.clone(), kept_name(path, "kept"));
        self.aside = files.iter().map(kept).collect();
        self.aside[0].1.clone()
    }

    /// The files of the second format, in order.
    fn numbered(&self) -> io::Result<Vec<(u64, PathBuf)>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(self.base.with_file_name(""))? {
            let entry = entry?;
            let path = entry.path();
            let extension = path.extension().and_then(|extension| extension.to_str());
            let number = extension.and_then(|extension| extension.parse().ok());
            if let Some(number) = number.filter(|_| path.file_stem() == self.base.file_name()) {
                if entry.file_type()?.is_file() {
                    files.push((number, path));
                }
            }
        }
        files.sort_unstable();
        Ok(files)
    }

    fn numbered_path(&self, number: u64) -> PathBuf {
        self.base.with_extension(number.to_string())
    }

    fn first_log(&self) -> PathBuf {
        self.base.with_extension("log")
    }

    /// The session of the first format, and where its log is kept when that was damaged.
    fn read_first_format(&mut self) -> io::Result<Option<(Session, Option<PathBuf>)>> {
        let bytes = fs::read(&self.base)?;
        let log = match fs::read(self.first_log()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            log => log?,
        };
        let text = std::str::from_utf8(&bytes).ok();
        let mut session = text.and_then(decode_first_format);
        let is_read = session.is_some();
        let is_damaged = match edits_of(hash(&bytes), &log) {
            Ok(edits) if is_read => replay(&mut session, edits).1,
            Ok(_) => !log.is_empty(),
            Err(DamagedLog) => true,
        };
        let damaged = is_damaged
            .then(|| self.keep(&self.first_log(), false))
            .transpose()?;
        if is_read {
            self.old.extend([self.base.clone(), self.first_log()]);
        }
        Ok(session.map(|session| (session, damaged)))
    }

    /// Keeps a damaged file, or a copy of it when its good part is still used.
    fn keep(&self, path: &Path, copy: bool) -> io::Result<PathBuf> {
        let kept = kept_name(path, "damaged");
        if copy {
            fs::copy(path, &kept)?;
        } else {
            fs::rename(path, &kept)?;
        }
        Ok(kept)
    }

    /// Adds a snapshot. Everything before it is then of no use.
    pub fn write(&mut self, session: &Session) -> io::Result<()> {
        // Whoever removed the file would not find what goes on in it.
        if self.file.is_some() && !self.numbered_path(self.number).exists() {
            self.file = None;
        }
        let record = encode_snapshot(session)?;
        if self.file.is_none() && self.next.is_none() {
            // The first file shares the time with what the start already took.
            if self.number > 0 {
                self.until = Instant::now() + PATIENCE;
            }
            self.create()?;
        }
        let until = match self.file {
            Some(_) => Instant::now(),
            None => self.until,
        };
        let settled = self.settle(until);
        if let Some(Next::Ready(number, mut file)) = self.take_ready() {
            let begun = file
                .write_all(HEADER.as_bytes())
                .and_then(|()| file.write_all(record.as_bytes()));
            if begun.is_ok() {
                if self.number > 0 {
                    self.old.push(self.numbered_path(self.number));
                }
                (self.file, self.number, self.len) = (Some(file), number, HEADER.len());
                self.aside.clear();
                self.took(&record);
                return Ok(());
            }
            self.old.push(self.numbered_path(number));
            if self.file.is_none() {
                return begun;
            }
        }
        if self.file.is_none() {
            return settled.and_then(|()| Err(busy()));
        }
        let content = hash(record.as_bytes());
        if self.written == Some(content) && self.logged == 0 {
            return Ok(());
        }
        self.add(&record)?;
        self.took(&record);
        if self.next.is_none() && self.len > MAX_GROWTH * record.len() + SPARE {
            // The current file still works, so the next snapshot can try again.
            let _ = self.create();
        }
        Ok(())
    }

    /// Notes that the file ends with this snapshot, and removes the files before it.
    fn took(&mut self, record: &str) {
        self.written = Some(hash(record.as_bytes()));
        self.len += record.len();
        self.logged = 0;
        // What stays is older than this file, so the next start ignores and removes it.
        let _ = self.remove_old();
    }

    /// Hands the edits of one request to the operating system, so they outlive this process.
    pub fn append(&mut self, edits: &[(usize, Vec<Edit>)]) -> io::Result<()> {
        let record = encode_edits(edits);
        self.add(&record)?;
        self.len += record.len();
        self.logged += record.len();
        Ok(())
    }

    fn add(&mut self, record: &str) -> io::Result<()> {
        // Taken away unless all of the record is written, because nothing may follow half of one.
        let mut file = self
            .file
            .take()
            .ok_or_else(|| io::Error::other("no session"))?;
        if let Err(error) = file.write_all(record.as_bytes()) {
            self.old.push(self.numbered_path(self.number));
            return Err(error);
        }
        self.file = Some(file);
        Ok(())
    }

    pub fn logged(&self) -> usize {
        self.logged
    }

    /// Whether the disk has not created the next file yet.
    pub fn is_waiting(&mut self) -> bool {
        // An error comes again, and is reported, when a snapshot needs the file.
        let _ = self.settle(Instant::now());
        matches!(self.next, Some(Next::Creating(..)))
    }

    fn create(&mut self) -> io::Result<()> {
        self.highest += 1;
        let path = self.numbered_path(self.highest);
        let aside = self.aside.clone();
        let created = in_background(move || {
            for (path, kept) in aside {
                match fs::rename(path, kept) {
                    // Done by an earlier try, or there was no log.
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    _ => {}
                }
            }
            fs::File::create(path)
        })?;
        self.next = Some(Next::Creating(self.highest, created));
        Ok(())
    }

    /// Takes in what the disk said about the next file until then.
    fn settle(&mut self, until: Instant) -> io::Result<()> {
        if let Some(Next::Creating(number, answer)) = &self.next {
            if let Some(created) = wait(answer, until) {
                let number = *number;
                self.next = None;
                self.next = Some(Next::Ready(number, created?));
            }
        }
        Ok(())
    }

    fn take_ready(&mut self) -> Option<Next> {
        self.next.take_if(|next| matches!(next, Next::Ready(..)))
    }

    /// Removes the replaced files after the current one is safe on the disk. Older files go first,
    /// also those of an earlier call, because the newest one that is left is the session.
    fn remove_old(&mut self) -> io::Result<()> {
        if self.old.is_empty() {
            return Ok(());
        }
        let file = self.file.as_ref().map(fs::File::try_clone).transpose()?;
        let before = self.removed.take();
        let new = std::mem::take(&mut self.old);
        let (send, removed) = mpsc::channel();
        in_background(move || {
            let mut old = before
                .and_then(|before| before.recv().ok())
                .unwrap_or_default();
            old.extend(new);
            let is_safe = file.map_or(Ok(()), |file| file.sync_all()).is_ok();
            let is_gone = |path: &PathBuf| match fs::remove_file(path) {
                Err(error) => error.kind() == io::ErrorKind::NotFound,
                Ok(()) => true,
            };
            let gone = old
                .iter()
                .take_while(|path| is_safe && is_gone(path))
                .count();
            // Nobody listens after the end.
            let _ = send.send(old.split_off(gone));
            Ok(())
        })?;
        self.removed = Some(removed);
        Ok(())
    }

    /// Leaves only this session behind, or nothing when it is not to be kept.
    pub fn finish(mut self, session: &Session, keep: bool) -> io::Result<()> {
        let until = Instant::now() + PATIENCE;
        // First, because the disk may not do the rest in time.
        let written = match self.file {
            None if !keep => Ok(()),
            _ => self.write(session),
        };
        if keep {
            written?;
            if self.len > HEADER.len() + encode_snapshot(session)?.len() {
                if self.next.is_none() {
                    self.create()?;
                }
                self.settle(until)?;
                self.write(session)?;
            }
        } else {
            self.old.push(self.numbered_path(self.number));
            self.remove_old()?;
        }
        // What is late is older than this session, which has no discarded text.
        if let Some(removed) = &self.removed {
            let _ = removed.recv_timeout(until.saturating_duration_since(Instant::now()));
        }
        Ok(())
    }
}

/// Does `work` on another thread, which can take as long as the disk wants.
pub fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Receiver<io::Result<T>>> {
    let (send, answer) = mpsc::channel();
    thread::Builder::new()
        .name("nvide-disk".to_owned())
        .spawn(move || {
            // Nobody listens once it does not matter any more.
            let _ = send.send(work());
        })?;
    Ok(answer)
}

/// The answer, unless there is none until then.
pub fn wait<T>(answer: &Receiver<io::Result<T>>, until: Instant) -> Option<io::Result<T>> {
    match answer.recv_timeout(until.saturating_duration_since(Instant::now())) {
        Ok(answer) => Some(answer),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => Some(Err(io::Error::other("no answer"))),
    }
}

pub fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the disk is busy")
}

fn modified(path: &Path) -> io::Result<Option<SystemTime>> {
    match fs::metadata(path) {
        Ok(file) => file.modified().map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn kept_name(path: &Path, why: &str) -> PathBuf {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut kept = path.as_os_str().to_owned();
    kept.push(format!(".{why}-{}", now.unwrap_or_default().as_secs()));
    PathBuf::from(kept)
}

struct DamagedLog;

/// What the records of a file say.
#[derive(Default)]
struct Records {
    session: Option<Session>,
    /// How many bytes are whole and good. Less than all is what a crash or damage leaves.
    len: usize,
    is_damaged: bool,
}

fn read_records(bytes: &[u8]) -> Records {
    let header = HEADER.as_bytes();
    let mut read = Records::default();
    match bytes.strip_prefix(header) {
        Some(records) => {
            let (len, is_damaged) = replay(&mut read.session, records);
            (read.len, read.is_damaged) = (header.len() + len, is_damaged);
        }
        None => read.is_damaged = !header.starts_with(bytes),
    }
    read
}

/// Applies records to a session. Returns how many bytes were good, and whether damage follows.
fn replay(session: &mut Option<Session>, records: &[u8]) -> (usize, bool) {
    let mut rest = records;
    let mut buffers = BTreeMap::new();
    let mut is_damaged = false;
    // Less than a whole record is what a crash leaves of a request that was not answered.
    while rest.len() >= PREFIX {
        let (prefix, after) = rest.split_at(PREFIX);
        let Some(len) = record_len(prefix) else {
            is_damaged = true;
            break;
        };
        if after.len() < len.saturating_add(HASH) {
            break;
        }
        let (body, after) = after.split_at(len);
        let (check, after) = after.split_at(HASH);
        let body = (check == format!("{:016x}", hash(body)).as_bytes())
            .then(|| std::str::from_utf8(body).ok())
            .flatten();
        let applied = body.and_then(|body| match body.strip_prefix(SNAPSHOT) {
            Some(body) => {
                *session = Some(decode(body)?);
                buffers.clear();
                Some(())
            }
            None => apply(session.as_ref()?, &mut buffers, decode_edits(body)?),
        });
        if applied.is_none() {
            is_damaged = true;
            break;
        }
        rest = after;
    }
    for (id, buffer) in buffers {
        let document = session.as_mut().and_then(|s| s.documents.get_mut(&id));
        if let Some(unsaved) = document.and_then(|document| document.unsaved.as_mut()) {
            unsaved.text = buffer.text();
        }
    }
    (records.len() - rest.len(), is_damaged)
}

/// The records in a log of the first format, when it continues the session whose hash is `content`.
fn edits_of(content: u64, log: &[u8]) -> Result<&[u8], DamagedLog> {
    let expected = log_header(content);
    let Some((header, records)) = log.split_at_checked(expected.len()) else {
        // A crash can leave a log that was just begun.
        return if expected.as_bytes().starts_with(log) {
            Ok(&[])
        } else {
            Err(DamagedLog)
        };
    };
    if header == expected.as_bytes() {
        return Ok(records);
    }
    // A crash can also leave the log of the session before.
    let other = header
        .strip_prefix(FIRST_LOG_HEADER.as_bytes())
        .and_then(|rest| std::str::from_utf8(rest.get(1..=HASH)?).ok())
        .and_then(|other| u64::from_str_radix(other, 16).ok());
    match other {
        Some(other) if header == log_header(other).as_bytes() => Ok(&[]),
        _ => Err(DamagedLog),
    }
}

/// Names the session that a log continues, with a check.
fn log_header(content: u64) -> String {
    let content = format!("{content:016x}");
    format!(
        "{FIRST_LOG_HEADER} {content} {:016x}\n",
        hash(content.as_bytes())
    )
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

fn encode_edits(edits: &[(usize, Vec<Edit>)]) -> String {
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
    record(&body)
}

/// Frames a record, so that a reader finds its end and any damage.
fn record(body: &str) -> String {
    let len = format!("{:016x}", body.len());
    let check = hash(len.as_bytes());
    format!("{len}{check:016x}{body}{:016x}", hash(body.as_bytes()))
}

fn decode_edits(body: &str) -> Option<Vec<(usize, Vec<Edit>)>> {
    let mut values = Values(body);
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

// The body of a record is values in a fixed order. Each value is written as `length:value`, so text
// needs no escapes.

fn encode_snapshot(session: &Session) -> io::Result<String> {
    let mut body = String::from(SNAPSHOT);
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
    Ok(record(&body))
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

fn decode_first_format(text: &str) -> Option<Session> {
    let (header, body) = text.split_once('\n')?;
    (header == format!("{FIRST_HEADER} {:016x}", hash(body.as_bytes()))).then(|| decode(body))?
}

/// Returns `None` for anything `encode_snapshot` would not have written after its start.
fn decode(body: &str) -> Option<Session> {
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

    fn insert(at: usize, text: &str) -> Edit {
        Edit::Insert {
            at,
            text: text.to_owned(),
        }
    }

    /// The unsaved text of a session.
    fn text(session: &Session) -> Option<&str> {
        let documents = session.documents.values();
        let mut unsaved = documents.filter_map(|document| document.unsaved.as_ref());
        unsaved.next().map(|unsaved| unsaved.text.as_str())
    }

    #[test]
    fn a_file_gives_back_every_whole_record_and_no_damage_goes_unnoticed() -> TestResult {
        let mut later = session();
        later.focused = 2;
        let delete = Edit::Delete { range: 0..2 };
        let records = [
            (encode_snapshot(&session())?, "λ 3:x\r\n"),
            (
                encode_edits(&[(4, vec![insert(0, "é"), insert(1, "1:")])]),
                "é1:λ 3:x\r\n",
            ),
            (
                encode_edits(&[(4, vec![delete, insert(0, "z")])]),
                "z:λ 3:x\r\n",
            ),
            // A snapshot replaces what was before it.
            (encode_snapshot(&later)?, "λ 3:x\r\n"),
            (encode_edits(&[(4, vec![insert(0, "y")])]), "yλ 3:x\r\n"),
        ];
        let mut file = HEADER.as_bytes().to_vec();
        let mut ends = Vec::new();
        for (record, _) in &records {
            file.extend(record.bytes());
            ends.push(file.len());
        }
        let check = |bytes: &[u8], at: usize, is_damaged: bool| {
            let read = read_records(bytes);
            let whole = ends.iter().filter(|end| **end <= at).count();
            let expected = whole.checked_sub(1).map(|last| records[last].1);
            assert_eq!(read.session.as_ref().and_then(text), expected, "{at}");
            assert_eq!(read.is_damaged, is_damaged, "{at}");
            if let Some(last) = whole.checked_sub(1) {
                assert_eq!(read.len, ends[last], "{at}");
            }
            read.session
        };
        for cut in 0..=file.len() {
            check(&file[..cut], cut, false);
        }
        for at in 0..file.len() {
            let mut changed = file.clone();
            changed[at] ^= 1;
            check(&changed, at, true);
        }
        later.documents.insert(
            4,
            SavedDocument {
                path: None,
                unsaved: Some(Unsaved {
                    text: "yλ 3:x\r\n".to_owned(),
                    on_disk: Some(Fingerprint {
                        len: 9,
                        hash: u64::MAX,
                    }),
                }),
            },
        );
        assert_eq!(check(&file, file.len(), false), Some(later));

        // Edits that do not fit are damage, also when no snapshot is before them.
        for wrong in [(4, vec![insert(99, "a")]), (1, vec![insert(0, "a")])] {
            let wrong = [&file[..ends[0]], encode_edits(&[wrong]).as_bytes()].concat();
            check(&wrong, ends[0], true);
        }
        assert!(read_records(&[HEADER, &records[1].0].concat().into_bytes()).is_damaged);
        assert!(read_records(b"something else").is_damaged);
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
            let file = [HEADER, &encode_snapshot(&broken)?].concat();
            let read = read_records(file.as_bytes());
            assert_eq!(
                (read.session, read.is_damaged),
                (None, true),
                "case {index}"
            );
        }
        Ok(())
    }

    /// A directory for sessions that is gone after the test.
    struct Sessions(PathBuf);

    impl Sessions {
        fn new(name: &str) -> io::Result<Self> {
            let name = format!("nvide-store-{name}-{}", std::process::id());
            let directory = Self(std::env::temp_dir().join(name));
            create_private(&directory.0)?;
            Ok(directory)
        }

        fn open(&self) -> Result<Store, Box<dyn std::error::Error>> {
            Ok(Store::open(&self.0, Path::new("/project"))?.ok_or("the session is held")?)
        }

        /// What the next editor finds.
        fn found(&self) -> Result<Option<Session>, Box<dyn std::error::Error>> {
            match self.open()?.read()? {
                Found::Session {
                    session,
                    damaged: None,
                } => Ok(Some(session)),
                Found::Nothing => Ok(None),
                _ => Err("damaged".into()),
            }
        }
    }

    impl Sessions {
        /// Gives a slow disk time to remove what the end left to it.
        fn found_at_last(
            &self,
            expected: Option<&Session>,
        ) -> Result<Option<Session>, Box<dyn std::error::Error>> {
            for _ in 0..1_000 {
                if self.found()?.as_ref() == expected {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            self.found()
        }
    }

    impl Drop for Sessions {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn with_text(text: &str) -> Session {
        let mut session = session();
        for unsaved in session.documents.values_mut().flat_map(|d| &mut d.unsaved) {
            text.clone_into(&mut unsaved.text);
        }
        session
    }

    #[test]
    fn one_editor_holds_a_session_and_a_damaged_file_is_kept() -> TestResult {
        let directory = Sessions::new("held")?;
        let mut store = directory.open()?;
        assert!(Store::open(&directory.0, Path::new("/project"))?.is_none());
        assert!(Store::open(&directory.0, Path::new("/other"))?.is_some());

        assert!(matches!(store.read()?, Found::Nothing));
        store.write(&session())?;
        let path = store.numbered_path(1);
        drop(store);
        assert_eq!(directory.found()?, Some(session()));

        // The good part of a damaged file is used, and a copy of all is kept and named.
        let whole = fs::read(&path)?;
        let junk = b"junk that is longer than the start of a record";
        let damaged = [&whole[..], junk].concat();
        fs::write(&path, &damaged)?;
        let mut store = directory.open()?;
        let Found::Session {
            session: found,
            damaged: Some(kept),
        } = store.read()?
        else {
            return Err("the damage went unnoticed".into());
        };
        assert_eq!((found, fs::read(kept)?), (session(), damaged));
        store.append(&[(4, vec![insert(0, "a")])])?;
        drop(store);
        let found = directory.found()?.ok_or("nothing found")?;
        assert_eq!(text(&found), Some("aλ 3:x\r\n"));

        for junk in [&b"nvide-session 2 junk"[..], &whole[..whole.len() - 1]] {
            fs::write(&path, junk)?;
            let Found::Damaged(kept) = directory.open()?.read()? else {
                return Err("a damaged session was accepted".into());
            };
            assert_eq!(fs::read(kept)?, junk);
            assert_eq!(directory.found()?, None);
        }
        Ok(())
    }

    /// Waits until only `path` is left of the session files.
    fn only(store: &Store, path: &Path) -> io::Result<bool> {
        for _ in 0..1_000 {
            let files = store.numbered()?;
            if matches!(&files[..], [(_, file)] if file == path) && !store.base.exists() {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(false)
    }

    #[test]
    fn a_long_file_is_replaced_and_every_step_can_be_the_last() -> TestResult {
        let directory = Sessions::new("long")?;
        let mut store = directory.open()?;
        store.read()?;
        let long = "x".repeat(SPARE);
        for round in 0..8 {
            let expected = format!("{round}{long}");
            store.write(&with_text(&expected))?;
            store.append(&[(4, vec![insert(0, "e")])])?;
            // As if the process ended here.
            let files = store.numbered()?;
            let (_, last) = files.last().ok_or("no file")?;
            let mut copies = Vec::new();
            for (_, path) in &files {
                // The other thread can remove an old one at any time.
                if let Ok(bytes) = fs::read(path) {
                    copies.push(read_records(&bytes).session);
                }
            }
            let found = copies.iter().rev().flatten().next();
            assert_eq!(found.and_then(text), Some(&*format!("e{expected}")));
            assert!(fs::metadata(last)?.len() < 9 * SPARE as u64);
        }
        assert!(store.number > 1, "never replaced");
        let path = store.numbered_path(store.number);
        while store.is_waiting() {}
        store.next = None;
        for (number, begun) in store.numbered()? {
            if number > store.number {
                fs::remove_file(begun)?;
            }
        }
        assert!(only(&store, &path)?);

        // A newer file that was just begun does not hide the one in use, and goes.
        drop(store);
        for begun in ["", "nvide-ses", HEADER, "nvide-session 2\n00000000"] {
            fs::write(path.with_extension("99"), begun)?;
            let found = directory.found()?.ok_or("nothing found")?;
            assert_eq!(text(&found).map(|text| &text[..2]), Some("e7"), "{begun}");
        }
        let mut store = directory.open()?;
        store.read()?;
        // The long file is replaced again, because this snapshot is short.
        store.write(&session())?;
        while store.is_waiting() {}
        store.write(&session())?;
        assert_eq!(store.number, 100);
        assert!(only(&store, &store.numbered_path(100))?);

        // A normal end leaves one short file without what was discarded.
        store.write(&with_text(&long))?;
        store.finish(&with_text("kept"), true)?;
        let store = directory.open()?;
        let files = store.numbered()?;
        let [(_, path)] = &files[..] else {
            return Err(format!("{files:?}").into());
        };
        assert!(fs::metadata(path)?.len() < 2_000);
        drop(store);
        assert_eq!(directory.found()?, Some(with_text("kept")));
        let mut store = directory.open()?;
        store.read()?;
        store.finish(&with_text("x"), false)?;
        assert_eq!(directory.found_at_last(None)?, None);
        Ok(())
    }

    #[test]
    fn a_session_of_the_first_format_is_read_and_replaced() -> TestResult {
        let directory = Sessions::new("first")?;
        let body = &encode_snapshot(&session())?[PREFIX + SNAPSHOT.len()..];
        let body = &body[..body.len() - HASH];
        let first = format!("{FIRST_HEADER} {:016x}\n{body}", hash(body.as_bytes()));
        let edits = encode_edits(&[(4, vec![insert(0, "e")])]);
        let log = |of: &str, records: &str| [&*log_header(hash(of.as_bytes())), records].concat();
        let whole = log(&first, &edits);
        for (log, expected, is_damaged) in [
            (whole.clone(), "eλ 3:x\r\n", false),
            (whole[..whole.len() - 1].to_owned(), "λ 3:x\r\n", false),
            (whole[..9].to_owned(), "λ 3:x\r\n", false),
            // The log of the session before.
            (log("another", &edits), "λ 3:x\r\n", false),
            (whole.replace("1:e", "1:f"), "λ 3:x\r\n", true),
            (
                "something else, and longer than a header".repeat(2),
                "λ 3:x\r\n",
                true,
            ),
        ] {
            let mut store = directory.open()?;
            // Also when a file of the second format is there, which is older then.
            thread::sleep(Duration::from_millis(20));
            fs::write(&store.base, &first)?;
            fs::write(store.first_log(), &log)?;
            let Found::Session {
                session: found,
                damaged,
            } = store.read()?
            else {
                return Err("not read".into());
            };
            assert_eq!(
                (text(&found), damaged.is_some()),
                (Some(expected), is_damaged)
            );
            if let Some(kept) = damaged {
                assert_eq!(fs::read_to_string(kept)?, log);
            }
            store.write(&found)?;
            assert!(only(&store, &store.numbered_path(store.number))?);
            for _ in 0..1_000 {
                if !store.first_log().exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(!store.first_log().exists());
            drop(store);
            assert_eq!(directory.found()?, Some(found));
        }
        let mut store = directory.open()?;
        fs::write(&store.base, "nvide-session 1 junk")?;
        thread::sleep(Duration::from_millis(20));
        fs::write(&store.base, "nvide-session 1 junk")?;
        store.read()?;
        assert!(!store.base.exists() && store.file.is_some());
        Ok(())
    }

    #[test]
    fn a_file_that_was_just_begun_hides_no_session_of_the_first_format() -> TestResult {
        let body = &encode_snapshot(&with_text("last"))?[PREFIX + SNAPSHOT.len()..];
        let body = &body[..body.len() - HASH];
        let first = format!("{FIRST_HEADER} {:016x}\n{body}", hash(body.as_bytes()));
        // After an upgrade that did not end, and with a session from before a downgrade too.
        for with_older in [false, true] {
            let directory = Sessions::new(&format!("begun-{with_older}"))?;
            let mut store = directory.open()?;
            if with_older {
                store.write(&with_text("oldest"))?;
                thread::sleep(Duration::from_millis(20));
            }
            fs::write(&store.base, &first)?;
            thread::sleep(Duration::from_millis(20));
            for begun in ["", HEADER, "nvide-session 2\n0000"] {
                fs::write(store.numbered_path(2), begun)?;
                assert_eq!(found_again(&mut store)?, Some(with_text("last")), "{begun}");
            }
            store.write(&with_text("last"))?;
            store.append(&[(4, vec![insert(0, "e")])])?;
            // The older one can stay for a while, and does not count any more.
            assert!(only(&store, &store.numbered_path(3))?);
            fs::write(&store.base, &first)?;
            thread::sleep(Duration::from_millis(20));
            store.append(&[(4, vec![insert(0, "h")])])?;
            assert_eq!(found_again(&mut store)?, Some(with_text("helast")));
            store.write(&with_text("last"))?;
            assert_eq!(found_again(&mut store)?, Some(with_text("last")));
        }
        Ok(())
    }

    #[test]
    fn discarded_text_does_not_come_back_when_an_earlier_removal_is_late() -> TestResult {
        for is_in_time in [false, true] {
            let directory = Sessions::new(&format!("discard-{is_in_time}"))?;
            let mut store = directory.open()?;
            store.write(&with_text("discarded"))?;
            let older = store.numbered_path(1);
            fs::copy(&older, store.numbered_path(2))?;
            assert_eq!(found_again(&mut store)?, Some(with_text("discarded")));
            // The disk still works on the older file, or could not remove it.
            store.old.clear();
            let (send, removed) = mpsc::channel();
            store.removed = Some(removed);
            if is_in_time {
                send.send(vec![older])?;
            }
            store.finish(&with_text("saved"), false)?;
            let expected = (!is_in_time).then(|| with_text("saved"));
            assert_eq!(directory.found_at_last(expected.as_ref())?, expected);
        }

        // The disk refuses to remove one, here because it is a directory. What is newer stays too.
        let directory = Sessions::new("discard-refused")?;
        let mut store = directory.open()?;
        store.write(&with_text("discarded"))?;
        fs::copy(store.numbered_path(1), store.numbered_path(2))?;
        found_again(&mut store)?;
        let refused = store.numbered_path(0);
        fs::create_dir(&refused)?;
        store.old = vec![refused, store.numbered_path(1)];
        store.finish(&with_text("saved"), false)?;
        assert_eq!(directory.found()?, Some(with_text("saved")));
        Ok(())
    }

    #[test]
    fn a_file_that_cannot_be_written_is_replaced() -> TestResult {
        let directory = Sessions::new("unwritable")?;
        let mut store = directory.open()?;
        store.write(&session())?;
        store.file = Some(fs::File::open(store.numbered_path(1))?);
        let edits = [(4, vec![insert(0, "e")])];
        assert!(store.append(&edits).is_err());
        assert!(store.append(&edits).is_err(), "half a record may be there");
        store.write(&with_text("all"))?;
        store.append(&edits)?;
        assert_eq!(found_again(&mut store)?, Some(with_text("eall")));
        Ok(())
    }

    /// What a store that is already held finds.
    fn found_again(store: &mut Store) -> Result<Option<Session>, Box<dyn std::error::Error>> {
        (store.file, store.number) = (None, 0);
        match store.read()? {
            Found::Session { session, .. } => Ok(Some(session)),
            Found::Nothing => Ok(None),
            Found::Damaged(kept) => Err(kept.display().to_string().into()),
        }
    }

    /// Makes creating this file wait, as a busy disk does, until someone reads it.
    #[cfg(unix)]
    fn block(path: &Path) -> TestResult {
        let made = std::process::Command::new("mkfifo").arg(path).status()?;
        assert!(made.success());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_that_creates_nothing_stops_neither_edits_nor_snapshots() -> TestResult {
        let directory = Sessions::new("busy")?;
        let mut store = directory.open()?;
        store.read()?;
        let long = "x".repeat(SPARE);
        store.write(&with_text(&long))?;
        let blocked = store.numbered_path(2);
        block(&blocked)?;
        for round in 0..8 {
            let started = Instant::now();
            store.write(&with_text(&format!("{round}{long}")))?;
            store.append(&[(4, vec![insert(0, "e")])])?;
            assert!(started.elapsed() < Duration::from_secs(1));
        }
        assert!(store.is_waiting() && store.number == 1);
        // The end waits, but not for ever.
        let started = Instant::now();
        store.finish(&with_text("last"), true)?;
        assert!(started.elapsed() < PATIENCE * 2);
        assert_eq!(directory.found()?, Some(with_text("last")));

        // Nothing is there to add to at the first start. Only one wait, and it ends well later.
        fs::remove_file(&blocked)?;
        fs::remove_file(blocked.with_extension("1"))?;
        let mut store = directory.open()?;
        block(&store.numbered_path(1))?;
        store.read()?;
        let started = Instant::now();
        for _ in 0..20 {
            let error = store.write(&session()).err().ok_or("written")?;
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
        assert!(started.elapsed() < PATIENCE + Duration::from_secs(1));
        assert!(store.append(&[]).is_err() && store.is_waiting());
        let reader = fs::File::open(store.numbered_path(1))?;
        for _ in 0..1_000 {
            if !store.is_waiting() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        store.write(&session())?;
        store.append(&[(4, vec![insert(0, "e")])])?;
        drop(reader);
        Ok(())
    }
}
