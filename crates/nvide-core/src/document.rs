//! One buffer and the local file behind it.

use nvide_buffer::{Buffer, BufferError, Edit, EditBatch, EditOutcome, RopeBuffer, UndoNodeId};
use std::{
    fmt,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    thread,
    time::Instant,
};

#[derive(Debug)]
pub enum DocumentError {
    Io { path: PathBuf, error: io::Error },
    NotAFile(PathBuf),
    NotUtf8(PathBuf),
    ChangedOnDisk,
    AlreadyExists(PathBuf),
    NoPath,
}

impl fmt::Display for DocumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, error } => write!(formatter, "{}: {error}", path.display()),
            Self::NotAFile(path) => write!(formatter, "{} is not a regular file", path.display()),
            Self::NotUtf8(path) => write!(formatter, "{} is not valid UTF-8", path.display()),
            Self::ChangedOnDisk => {
                formatter.write_str("changed on disk; :w! overwrites, :e! reloads")
            }
            Self::AlreadyExists(path) => write!(
                formatter,
                "{} already exists; use :w! to overwrite",
                path.display()
            ),
            Self::NoPath => formatter.write_str("no file name; use :w path"),
        }
    }
}

impl std::error::Error for DocumentError {}

/// Identifies file content, so touching a file without changing it is not an external change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fingerprint {
    pub len: usize,
    pub hash: u64,
}

impl Fingerprint {
    fn of(bytes: &[u8]) -> Self {
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        Self {
            len: bytes.len(),
            hash: hasher.finish(),
        }
    }
}

type Unconfirmed = Receiver<io::Result<()>>;

#[derive(Debug)]
pub struct Document {
    buffer: RopeBuffer,
    path: Option<PathBuf>,
    /// Content last read from or written to `path`; `None` when the file did not exist.
    on_disk: Option<Fingerprint>,
    node: UndoNodeId,
    /// `None` when no undo step leads to the saved text.
    saved_node: Option<UndoNodeId>,
    /// The answer of a disk that was too slow to wait for when the document was saved.
    unconfirmed: Option<Unconfirmed>,
    /// What changed the text since `take_edits`.
    edits: Vec<Edit>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            buffer: RopeBuffer::default(),
            path: None,
            on_disk: None,
            node: UndoNodeId::default(),
            saved_node: Some(UndoNodeId::default()),
            unconfirmed: None,
            edits: Vec::new(),
        }
    }
}

impl Document {
    /// Opens a file, or an empty document that `path` will hold once saved.
    pub fn open(path: &Path) -> Result<Self, DocumentError> {
        let path = std::path::absolute(path).map_err(|error| io_error(path, error))?;
        let Some(bytes) = read_file(&path)? else {
            return Ok(Self {
                path: Some(path),
                ..Self::default()
            });
        };
        let on_disk = Some(Fingerprint::of(&bytes));
        let Ok(text) = String::from_utf8(bytes) else {
            return Err(DocumentError::NotUtf8(path));
        };
        Ok(Self {
            buffer: RopeBuffer::new(&text),
            path: Some(path),
            on_disk,
            ..Self::default()
        })
    }

    /// Brings back text that was never saved. `on_disk` is the content it started from, so a file
    /// that changed since then counts as an external change.
    pub fn with_unsaved(path: Option<PathBuf>, text: &str, on_disk: Option<Fingerprint>) -> Self {
        Self {
            buffer: RopeBuffer::new(text),
            path,
            on_disk,
            saved_node: None,
            ..Self::default()
        }
    }

    /// The file content last read or written.
    pub fn on_disk(&self) -> Option<Fingerprint> {
        self.on_disk
    }

    pub fn buffer(&self) -> &RopeBuffer {
        &self.buffer
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        Some(self.node) != self.saved_node
    }

    pub fn apply(&mut self, batch: EditBatch) -> Result<EditOutcome, BufferError> {
        let edits = batch.edits.clone();
        let outcome = self.buffer.apply_batch(batch)?;
        self.edits.extend(edits);
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Applies a batch to the current undo node, unless that node is the saved state.
    pub fn amend(&mut self, batch: EditBatch) -> Result<EditOutcome, BufferError> {
        if !self.is_dirty() {
            return self.apply(batch);
        }
        let edits = batch.edits.clone();
        let outcome = self.buffer.amend_batch(batch)?;
        self.edits.extend(edits);
        self.node = outcome.node;
        Ok(outcome)
    }

    pub fn undo(&mut self) -> Result<EditOutcome, BufferError> {
        let undone = self.node;
        let outcome = self.buffer.undo()?;
        if let Some((_, inverse)) = self.buffer.node_edits(undone) {
            self.edits.extend_from_slice(inverse);
        }
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Redoes the newest branch.
    pub fn redo(&mut self) -> Result<EditOutcome, BufferError> {
        let newest = self.buffer.redo_choices().last().copied();
        let outcome = self.buffer.redo(newest)?;
        if let Some((forward, _)) = self.buffer.node_edits(outcome.node) {
            self.edits.extend_from_slice(forward);
        }
        self.node = outcome.node;
        Ok(outcome)
    }

    /// The edits since the last call. Applied in order, they turn the text of then into this one.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        std::mem::take(&mut self.edits)
    }

    /// Whether the file no longer holds what this document last read or wrote.
    pub fn changed_on_disk(&self) -> Result<bool, DocumentError> {
        match &self.path {
            Some(path) => Ok(fingerprint(path)? != self.on_disk),
            None => Ok(false),
        }
    }

    /// Whether the disk has not yet said that the last save would survive a power loss.
    pub fn is_unconfirmed(&self) -> bool {
        self.unconfirmed.is_some()
    }

    /// Why the disk refused a save after nobody waited for it any more. The text counts as
    /// changed again.
    pub fn late_failure(&mut self) -> Option<io::Error> {
        let answer = match self.unconfirmed.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("the disk did not answer")),
            Ok(answer) => answer,
        };
        self.unconfirmed = None;
        let error = answer.err()?;
        self.saved_node = None;
        Some(error)
    }

    /// Saves to the document's own path. `force` overwrites an external change. The disk is waited
    /// for no longer than `until`.
    pub fn save(&mut self, force: bool, until: Instant) -> Result<(), DocumentError> {
        let path = self.path.clone().ok_or(DocumentError::NoPath)?;
        if !force && self.changed_on_disk()? {
            return Err(DocumentError::ChangedOnDisk);
        }
        self.write(path, until)
    }

    /// Saves to `path` and keeps it. `force` overwrites a different existing file.
    pub fn save_as(
        &mut self,
        path: &Path,
        force: bool,
        until: Instant,
    ) -> Result<(), DocumentError> {
        let path = std::path::absolute(path).map_err(|error| io_error(path, error))?;
        if self.path.as_ref() == Some(&path) {
            return self.save(force, until);
        }
        if !force && fingerprint(&path)?.is_some() {
            return Err(DocumentError::AlreadyExists(path));
        }
        self.write(path, until)
    }

    fn write(&mut self, path: PathBuf, until: Instant) -> Result<(), DocumentError> {
        let text = self.buffer.text();
        self.unconfirmed = write_atomically(&path, text.as_bytes(), Some(until))
            .map_err(|error| io_error(&path, error))?;
        self.on_disk = Some(Fingerprint::of(text.as_bytes()));
        self.path = Some(path);
        self.saved_node = Some(self.node);
        Ok(())
    }
}

fn io_error(path: &Path, error: io::Error) -> DocumentError {
    DocumentError::Io {
        path: path.to_owned(),
        error,
    }
}

/// Returns `None` when nothing exists at `path`. Devices and pipes are refused because reading them
/// may never end.
fn read_file(path: &Path) -> Result<Option<Vec<u8>>, DocumentError> {
    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(DocumentError::NotAFile(path.to_owned())),
        Ok(_) => fs::read(path)
            .map(Some)
            .map_err(|error| io_error(path, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, error)),
    }
}

fn fingerprint(path: &Path) -> Result<Option<Fingerprint>, DocumentError> {
    Ok(read_file(path)?.map(|bytes| Fingerprint::of(&bytes)))
}

/// Replaces `path` in one rename, so a failure leaves the previous content in place. With
/// `until`, the content is also made to survive a power loss. A busy disk can take seconds for that,
/// so its answer is returned as unconfirmed when it does not come in time.
pub(crate) fn write_atomically(
    path: &Path,
    bytes: &[u8],
    until: Option<Instant>,
) -> io::Result<Option<Unconfirmed>> {
    // Renaming over a symbolic link would replace the link instead of the file it names.
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error),
    };
    let permissions = match OpenOptions::new().write(true).open(&target) {
        // A rename needs only a writable directory, so check that the file itself is writable.
        Ok(file) => Some(file.metadata()?.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let (Some(directory), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path names no file",
        ));
    };
    let mut attempt = 0;
    let (temporary, mut file) = loop {
        let mut temporary_name = std::ffi::OsString::from(".");
        temporary_name.push(name);
        temporary_name.push(format!(".nvide-{}-{attempt}.tmp", std::process::id()));
        let temporary = directory.join(temporary_name);
        let options = OpenOptions::new().write(true).create_new(true).clone();
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            // A killed core with the same number left it.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 9 => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        // Before the content, so that nobody can read it who could not read the file.
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(bytes)?;
        let unconfirmed = match until {
            Some(until) => settle(move || file.sync_all(), until)?,
            None => {
                drop(file);
                None
            }
        };
        fs::rename(&temporary, &target)?;
        Ok(unconfirmed)
    })();
    if result.is_err() {
        // The save already failed; that error matters more than a leftover temporary file.
        let _ = fs::remove_file(&temporary);
        return result;
    }
    if let Some(until) = until {
        // Best effort: the new content is already in place, so this must not report a failed save.
        let directory = directory.to_owned();
        let _ = settle(move || sync_directory(&directory), until);
    }
    result
}

/// Does `work` on another thread. Returns its answer to come when there is none before `until`.
fn settle(
    work: impl FnOnce() -> io::Result<()> + Send + 'static,
    until: Instant,
) -> io::Result<Option<Unconfirmed>> {
    let (send, answer) = mpsc::channel();
    thread::Builder::new()
        .name("nvide-disk".to_owned())
        .spawn(move || {
            // Nobody listens once the document is closed.
            let _ = send.send(work());
        })?;
    match answer.recv_timeout(until.saturating_duration_since(Instant::now())) {
        Ok(done) => done.map(|()| None),
        Err(RecvTimeoutError::Timeout) => Ok(Some(answer)),
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("the disk did not answer")),
    }
}

#[cfg(unix)]
fn sync_directory(directory: &Path) -> io::Result<()> {
    fs::File::open(directory)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_directory: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvide_buffer::CursorSnapshot;
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> io::Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "nvide-document-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn names(&self) -> io::Result<Vec<String>> {
            fs::read_dir(&self.0)?
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect()
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn insert(document: &mut Document, text: &str) -> Result<(), BufferError> {
        document.apply(EditBatch {
            edits: vec![Edit::Insert {
                at: 0,
                text: text.to_owned(),
            }],
            before: CursorSnapshot::default(),
            after: CursorSnapshot::default(),
        })?;
        Ok(())
    }

    #[test]
    fn edits_save_and_reopen_with_the_right_dirty_state() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        fs::write(&path, "one\r\nλ")?;
        let mut document = Document::open(&path)?;
        assert!(!document.is_dirty());

        insert(&mut document, "x")?;
        assert!(document.is_dirty());
        document.undo()?;
        assert!(!document.is_dirty(), "undoing to the saved text is clean");
        document.redo()?;
        document.save(false, soon())?;
        assert!(!document.is_dirty());
        document.undo()?;
        assert!(document.is_dirty(), "undoing past the save is dirty");

        assert_eq!(Document::open(&path)?.buffer().text(), "xone\r\nλ");
        assert_eq!(directory.names()?, ["a.txt"]);
        Ok(())
    }

    #[test]
    fn a_slow_disk_is_not_waited_for_past_the_deadline() -> TestResult {
        let (finish, finished) = mpsc::channel::<()>();
        let slow = settle(
            move || {
                let _ = finished.recv();
                Err(io::Error::other("disk full"))
            },
            Instant::now(),
        )?;
        let slow = slow.ok_or("the work cannot be done yet")?;
        assert!(slow.try_recv().is_err());
        finish.send(())?;
        assert!(slow.recv()?.is_err());

        assert!(settle(|| Ok(()), soon())?.is_none());
        assert!(settle(|| Err(io::Error::other("disk full")), soon()).is_err());
        Ok(())
    }

    #[test]
    fn a_save_the_disk_refuses_later_is_dirty_again() -> TestResult {
        let directory = TestDirectory::new()?;
        let mut document = Document::open(&directory.file("a.txt"))?;
        insert(&mut document, "x")?;
        document.save(false, soon())?;
        assert!(!document.is_unconfirmed() && !document.is_dirty());

        let (disk, unconfirmed) = mpsc::channel();
        document.unconfirmed = Some(unconfirmed);
        assert!(document.late_failure().is_none());
        assert!(document.is_unconfirmed() && !document.is_dirty());
        disk.send(Err(io::Error::other("disk full")))?;
        assert!(document.late_failure().is_some());
        assert!(!document.is_unconfirmed() && document.is_dirty());

        document.save(false, soon())?;
        let (disk, unconfirmed) = mpsc::channel();
        document.unconfirmed = Some(unconfirmed);
        disk.send(Ok(()))?;
        assert!(document.late_failure().is_none());
        assert!(!document.is_unconfirmed() && !document.is_dirty());
        Ok(())
    }

    #[test]
    fn a_new_file_appears_only_when_saved() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("new.txt");
        let mut document = Document::open(&path)?;
        assert!(!document.is_dirty() && !path.exists());
        insert(&mut document, "x")?;
        document.save(false, soon())?;
        assert_eq!(fs::read_to_string(&path)?, "x");
        Ok(())
    }

    #[test]
    fn an_external_change_is_never_overwritten_silently() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        fs::write(&path, "one")?;
        let mut document = Document::open(&path)?;
        insert(&mut document, "mine ")?;

        fs::write(&path, "one")?;
        assert!(!document.changed_on_disk()?, "same content is no change");
        fs::write(&path, "two")?;
        assert!(document.changed_on_disk()?);
        assert!(matches!(
            document.save(false, soon()),
            Err(DocumentError::ChangedOnDisk)
        ));
        assert!(document.is_dirty());
        assert_eq!(fs::read_to_string(&path)?, "two");

        document.save(true, soon())?;
        assert!(!document.is_dirty());
        assert_eq!(fs::read_to_string(&path)?, "mine one");

        fs::remove_file(&path)?;
        assert!(document.changed_on_disk()?, "deletion is a change");
        Ok(())
    }

    #[test]
    fn saving_elsewhere_keeps_existing_files_and_untitled_has_no_path() -> TestResult {
        let directory = TestDirectory::new()?;
        let taken = directory.file("taken.txt");
        fs::write(&taken, "keep")?;
        let mut document = Document::default();
        insert(&mut document, "x")?;
        assert!(matches!(
            document.save(true, soon()),
            Err(DocumentError::NoPath)
        ));
        assert!(matches!(
            document.save_as(&taken, false, soon()),
            Err(DocumentError::AlreadyExists(_))
        ));
        assert_eq!(fs::read_to_string(&taken)?, "keep");
        assert!(document.is_dirty() && document.path().is_none());

        document.save_as(&directory.file("b.txt"), false, soon())?;
        assert_eq!(document.path(), Some(directory.file("b.txt").as_path()));
        assert!(!document.is_dirty());
        Ok(())
    }

    #[test]
    fn a_failed_save_stays_dirty_and_leaves_the_file() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        fs::write(&path, "one")?;
        let mut document = Document::open(&path)?;
        insert(&mut document, "x")?;
        // One file that a killed editor left does not matter. Occupying every temporary name
        // fails the save for every user, including root.
        let blockers = (0..10).map(|number| {
            directory.file(&format!(".a.txt.nvide-{}-{number}.tmp", std::process::id()))
        });
        let blockers: Vec<_> = blockers.collect();
        let blocker = &blockers[0];
        fs::write(blocker, "")?;
        document.save(false, soon())?;
        fs::write(&path, "one")?;
        let mut document = Document::open(&path)?;
        insert(&mut document, "x")?;
        for blocker in &blockers {
            fs::write(blocker, "")?;
        }
        assert!(matches!(
            document.save(false, soon()),
            Err(DocumentError::Io { .. })
        ));
        assert!(document.is_dirty());
        assert_eq!(fs::read_to_string(&path)?, "one");
        assert!(blocker.exists(), "a file this save did not create is kept");

        let missing = directory.file("missing").join("b.txt");
        assert!(document.save_as(&missing, false, soon()).is_err());
        assert_eq!(document.path(), Some(path.as_path()));
        Ok(())
    }

    #[test]
    fn unreadable_content_is_refused() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("binary");
        fs::write(&path, [0xff, 0xfe])?;
        assert!(matches!(
            Document::open(&path),
            Err(DocumentError::NotUtf8(_))
        ));
        assert!(matches!(
            Document::open(&directory.0),
            Err(DocumentError::NotAFile(_))
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_permissions_and_symbolic_links() -> TestResult {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let directory = TestDirectory::new()?;
        let path = directory.file("script.sh");
        let link = directory.file("link");
        fs::write(&path, "one")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
        symlink(&path, &link)?;

        let mut document = Document::open(&link)?;
        insert(&mut document, "x")?;
        document.save(false, soon())?;
        assert!(fs::symlink_metadata(&link)?.is_symlink());
        assert_eq!(fs::read_to_string(&path)?, "xone");
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o750);
        Ok(())
    }
}
