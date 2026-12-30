//! One buffer and the local file behind it.

use crate::session::{in_background, wait};
use nvide_buffer::{Buffer, BufferError, Edit, EditBatch, EditOutcome, RopeBuffer, UndoNodeId};
use std::{
    collections::BTreeSet,
    fmt,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{mpsc::Receiver, Arc, Mutex, PoisonError},
    time::Instant,
};

/// How messages begin that are true only while a save runs.
pub const STILL_WRITING: &str = "the disk is still writing";

#[derive(Debug)]
pub enum DocumentError {
    Io { path: PathBuf, error: io::Error },
    NotAFile(PathBuf),
    NotUtf8(PathBuf),
    ChangedOnDisk,
    AlreadyExists(PathBuf),
    NoPath,
    StillSaving,
    AlreadySaving(PathBuf),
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
            Self::StillSaving => write!(formatter, "{STILL_WRITING} the last save"),
            Self::AlreadySaving(path) => write!(
                formatter,
                "another file is just being saved as {}",
                path.display()
            ),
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

/// A save that another thread does.
#[derive(Debug)]
struct Saving {
    path: PathBuf,
    text: Arc<String>,
    node: UndoNodeId,
    answer: Receiver<io::Result<Result<(), DocumentError>>>,
}

#[derive(Debug)]
pub struct Document {
    buffer: RopeBuffer,
    path: Option<PathBuf>,
    /// Content last read from or written to `path`; `None` when the file did not exist.
    on_disk: Option<Fingerprint>,
    node: UndoNodeId,
    /// `None` when no undo step leads to the saved text.
    saved_node: Option<UndoNodeId>,
    saving: Option<Saving>,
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
            saving: None,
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

    /// Whether the file may lack this text. That holds also while a save runs.
    pub fn is_dirty(&self) -> bool {
        self.saving.is_some() || Some(self.node) != self.saved_node
    }

    pub fn apply(&mut self, batch: EditBatch) -> Result<EditOutcome, BufferError> {
        let edits = batch.edits.clone();
        let outcome = self.buffer.apply_batch(batch)?;
        self.edits.extend(edits);
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Applies a batch to the current undo node, unless that node is saved or being saved.
    pub fn amend(&mut self, batch: EditBatch) -> Result<EditOutcome, BufferError> {
        let saving = self.saving.as_ref().map(|saving| saving.node);
        if [self.saved_node, saving].contains(&Some(self.node)) {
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

    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Where the running save puts which text, and the content that the file had before.
    pub fn being_saved(&self) -> Option<(&Path, &str, Option<Fingerprint>)> {
        let saving = self.saving.as_ref()?;
        let is_own = self.path.as_ref() == Some(&saving.path);
        let on_disk = self.on_disk.filter(|_| is_own);
        Some((&saving.path, &saving.text, on_disk))
    }

    /// How the running save ended. `None` when none runs, or when it takes longer than `until`.
    pub fn finish_save(&mut self, until: Instant) -> Option<Result<(), DocumentError>> {
        let answer = wait(&self.saving.as_ref()?.answer, until)?;
        let saving = self.saving.take()?;
        let result = answer.unwrap_or_else(|error| Err(io_error(&saving.path, error)));
        if result.is_ok() {
            self.on_disk = Some(Fingerprint::of(saving.text.as_bytes()));
            self.path = Some(saving.path);
            self.saved_node = Some(saving.node);
        }
        Some(result)
    }

    /// Saves to the document's own path. `force` overwrites an external change. The save goes on
    /// when it takes longer than `until`, and `is_saving` tells so.
    pub fn save(&mut self, force: bool, until: Instant) -> Result<(), DocumentError> {
        let path = self.path.clone().ok_or(DocumentError::NoPath)?;
        let on_disk = self.on_disk;
        self.write(path, until, move |path| {
            if !force && fingerprint(path)? != on_disk {
                return Err(DocumentError::ChangedOnDisk);
            }
            Ok(())
        })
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
        self.write(path, until, move |path| {
            if !force && fingerprint(path)?.is_some() {
                return Err(DocumentError::AlreadyExists(path.to_owned()));
            }
            Ok(())
        })
    }

    /// `check` says whether the file may be replaced.
    fn write(
        &mut self,
        path: PathBuf,
        until: Instant,
        check: impl Fn(&Path) -> Result<(), DocumentError> + Send + 'static,
    ) -> Result<(), DocumentError> {
        if self.saving.is_some() {
            return Err(DocumentError::StillSaving);
        }
        let text = Arc::new(self.buffer.text());
        let (target, content) = (path.clone(), Arc::clone(&text));
        let answer = in_background(move || {
            let result = Claim::new(&target).and_then(|_claim| {
                check(&target)?;
                let failed = |error| io_error(&target, error);
                let new = Replacement::write(&target, content.as_bytes()).map_err(failed)?;
                // The disk can have taken long.
                check(&target)?;
                new.replace().map_err(failed)
            });
            Ok(result.map(|directory| sync_directory(&directory)))
        });
        self.saving = Some(Saving {
            answer: answer.map_err(|error| io_error(&path, error))?,
            path,
            text,
            node: self.node,
        });
        self.finish_save(until).unwrap_or(Ok(()))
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

/// The only save of this process that may write to a file now. Without it, two documents could both
/// find that a new file does not exist, and the later one would replace the other's text.
struct Claim(PathBuf);

static CLAIMED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

impl Claim {
    fn new(path: &Path) -> Result<Self, DocumentError> {
        // One file can have several names. That of a new one is in a directory that exists.
        let real =
            fs::canonicalize(path).or_else(|error| match (path.parent(), path.file_name()) {
                (Some(directory), Some(name)) => Ok(fs::canonicalize(directory)?.join(name)),
                _ => Err(error),
            });
        let real = real.map_err(|error| io_error(path, error))?;
        let mut claimed = CLAIMED.lock().unwrap_or_else(PoisonError::into_inner);
        if !claimed.insert(real.clone()) {
            return Err(DocumentError::AlreadySaving(path.to_owned()));
        }
        Ok(Self(real))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut claimed = CLAIMED.lock().unwrap_or_else(PoisonError::into_inner);
        claimed.remove(&self.0);
    }
}

/// New content that is on the disk beside the file it will replace. Without `replace` it goes away.
pub(crate) struct Replacement {
    /// `None` once it has replaced the target.
    temporary: Option<PathBuf>,
    target: PathBuf,
}

impl Replacement {
    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<Self> {
        // Renaming over a symbolic link would replace the link instead of the file it names.
        let target = match fs::canonicalize(path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
                path.to_owned()
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::new(
                    error.kind(),
                    "this is a link to a file that does not exist",
                ));
            }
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
        let new = Self {
            temporary: Some(temporary),
            target,
        };
        // Before the content, so that nobody can read it who could not read the file.
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(new)
    }

    /// Replaces the file in one rename, so a failure leaves the previous content in place. Returns
    /// the directory, which is not flushed yet.
    pub fn replace(mut self) -> io::Result<PathBuf> {
        let Some(temporary) = &self.temporary else {
            return Err(io::Error::other("there is no new content"));
        };
        fs::rename(temporary, &self.target)?;
        // The name is free now, and the next save can already use it.
        self.temporary = None;
        self.target.pop();
        Ok(std::mem::take(&mut self.target))
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if let Some(temporary) = &self.temporary {
            // Something else failed, and that error matters more.
            let _ = fs::remove_file(temporary);
        }
    }
}

/// Best effort: the new content is in place, so a failure must not report a failed save.
#[cfg(unix)]
pub(crate) fn sync_directory(directory: &Path) {
    let _ = fs::File::open(directory).and_then(|directory| directory.sync_all());
}

#[cfg(not(unix))]
pub(crate) fn sync_directory(_directory: &Path) {}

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

    /// A pipe in place of the file holds a save up until someone reads it.
    #[cfg(unix)]
    fn block(path: &Path) -> io::Result<()> {
        let _ = fs::remove_file(path);
        let made = std::process::Command::new("mkfifo").arg(path).status()?;
        assert!(made.success());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_save_is_not_waited_for_and_counts_only_when_done() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        let mut document = Document::open(&path)?;
        insert(&mut document, "a")?;
        block(&path)?;
        document.save(true, Instant::now())?;
        assert!(document.is_saving() && document.is_dirty());
        assert!(document.finish_save(Instant::now()).is_none());
        assert!(matches!(
            document.save(true, Instant::now()),
            Err(DocumentError::StillSaving)
        ));
        // Typing goes on in a step of its own, because this one is what will be saved.
        document.amend(EditBatch {
            edits: vec![Edit::Insert {
                at: 0,
                text: "b".to_owned(),
            }],
            before: CursorSnapshot::default(),
            after: CursorSnapshot::default(),
        })?;
        let saved = document.being_saved().map(|(_, text, _)| text.to_owned());
        assert_eq!(saved.as_deref(), Some("a"));

        let _reader = fs::File::open(&path)?;
        assert!(matches!(document.finish_save(soon()), Some(Ok(()))));
        assert_eq!(fs::read_to_string(&path)?, "a");
        assert!(!document.is_saving() && document.is_dirty());
        assert!(!document.changed_on_disk()?);
        document.undo()?;
        assert_eq!(document.buffer().text(), "a");
        assert!(!document.is_dirty());
        assert_eq!(directory.names()?, ["a.txt"]);

        // Text that is safe in one file is not yet in the other.
        let copy = directory.file("copy.txt");
        block(&copy)?;
        document.save_as(&copy, true, Instant::now())?;
        assert!(document.is_dirty() && document.path() == Some(&path));
        // What the old file had says nothing about the new one.
        assert_eq!(document.being_saved(), Some((&*copy, "a", None)));
        let _reader = fs::File::open(&copy)?;
        assert!(matches!(document.finish_save(soon()), Some(Ok(()))));
        assert!(!document.is_dirty() && document.path() == Some(&copy));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn two_documents_are_not_saved_to_one_file_at_once() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        block(&path)?;
        let (mut first, mut second) = (Document::default(), Document::default());
        insert(&mut first, "first")?;
        insert(&mut second, "second")?;
        first.save_as(&path, true, Instant::now())?;
        // The list is that of all tests, so only the whole path tells.
        let real = fs::canonicalize(&path)?;
        while !CLAIMED.lock().map_err(|_| "poisoned")?.contains(&real) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let link = TestDirectory::new()?;
        std::os::unix::fs::symlink(&directory.0, link.file("link"))?;
        let other_name = link.file("link").join("a.txt");
        let shortly = Instant::now() + Duration::from_secs(10);
        assert!(matches!(
            second.save_as(&other_name, true, shortly),
            Err(DocumentError::AlreadySaving(_))
        ));
        assert!(second.is_dirty());
        let _reader = fs::File::open(&path)?;
        assert!(matches!(first.finish_save(soon()), Some(Ok(()))));
        assert!(second.save_as(&path, false, soon()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "first");
        second.save_as(&path, true, soon())?;
        assert_eq!(fs::read_to_string(&path)?, "second");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_save_overwrites_nothing_that_came_meanwhile() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("a.txt");
        let new = Replacement::write(&path, b"mine")?;
        assert_eq!(directory.names()?.len(), 1);
        drop(new);
        assert!(directory.names()?.is_empty(), "nothing is left behind");

        // The check passes, then the pipe holds the save up while another program writes.
        let mut document = Document::default();
        insert(&mut document, "mine")?;
        let target = directory.file("b.txt");
        block(&target)?;
        let checks = std::sync::atomic::AtomicUsize::new(0);
        document.write(target.clone(), Instant::now(), move |path| {
            if checks.fetch_add(1, Ordering::Relaxed) == 0 {
                return Ok(());
            }
            Err(DocumentError::AlreadyExists(path.to_owned()))
        })?;
        assert!(document.is_saving());
        let _reader = fs::File::open(&target)?;
        assert!(matches!(
            document.finish_save(soon()),
            Some(Err(DocumentError::AlreadyExists(_)))
        ));
        assert!(document.is_dirty() && document.path().is_none());
        assert_eq!(directory.names()?, ["b.txt"], "the pipe is still there");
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

    #[cfg(unix)]
    #[test]
    fn a_link_to_nothing_is_not_replaced() -> TestResult {
        let directory = TestDirectory::new()?;
        let link = directory.file("link");
        std::os::unix::fs::symlink(directory.file("nothing"), &link)?;
        let mut document = Document::open(&link)?;
        insert(&mut document, "x")?;
        assert!(document.save(true, soon()).is_err());
        assert!(document.is_dirty() && link.is_symlink());
        fs::write(directory.file("nothing"), "")?;
        document.save(true, soon())?;
        assert_eq!(fs::read_to_string(directory.file("nothing"))?, "x");
        assert!(link.is_symlink());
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
