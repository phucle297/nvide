//! One buffer and the local file behind it.

use nvide_buffer::{Buffer, BufferError, EditBatch, EditOutcome, RopeBuffer, UndoNodeId};
use std::{
    fmt,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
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

#[derive(Debug)]
pub struct Document {
    buffer: RopeBuffer,
    path: Option<PathBuf>,
    /// Content last read from or written to `path`; `None` when the file did not exist.
    on_disk: Option<Fingerprint>,
    node: UndoNodeId,
    /// `None` when no undo step leads to the saved text.
    saved_node: Option<UndoNodeId>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            buffer: RopeBuffer::default(),
            path: None,
            on_disk: None,
            node: UndoNodeId::default(),
            saved_node: Some(UndoNodeId::default()),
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
        let outcome = self.buffer.apply_batch(batch)?;
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Applies a batch to the current undo node, unless that node is the saved state.
    pub fn amend(&mut self, batch: EditBatch) -> Result<EditOutcome, BufferError> {
        if !self.is_dirty() {
            return self.apply(batch);
        }
        let outcome = self.buffer.amend_batch(batch)?;
        self.node = outcome.node;
        Ok(outcome)
    }

    pub fn undo(&mut self) -> Result<EditOutcome, BufferError> {
        let outcome = self.buffer.undo()?;
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Redoes the newest branch.
    pub fn redo(&mut self) -> Result<EditOutcome, BufferError> {
        let newest = self.buffer.redo_choices().last().copied();
        let outcome = self.buffer.redo(newest)?;
        self.node = outcome.node;
        Ok(outcome)
    }

    /// Whether the file no longer holds what this document last read or wrote.
    pub fn changed_on_disk(&self) -> Result<bool, DocumentError> {
        match &self.path {
            Some(path) => Ok(fingerprint(path)? != self.on_disk),
            None => Ok(false),
        }
    }

    /// Saves to the document's own path. `force` overwrites an external change.
    pub fn save(&mut self, force: bool) -> Result<(), DocumentError> {
        let path = self.path.clone().ok_or(DocumentError::NoPath)?;
        if !force && self.changed_on_disk()? {
            return Err(DocumentError::ChangedOnDisk);
        }
        self.write(path)
    }

    /// Saves to `path` and keeps it. `force` overwrites a different existing file.
    pub fn save_as(&mut self, path: &Path, force: bool) -> Result<(), DocumentError> {
        let path = std::path::absolute(path).map_err(|error| io_error(path, error))?;
        if self.path.as_ref() == Some(&path) {
            return self.save(force);
        }
        if !force && fingerprint(&path)?.is_some() {
            return Err(DocumentError::AlreadyExists(path));
        }
        self.write(path)
    }

    fn write(&mut self, path: PathBuf) -> Result<(), DocumentError> {
        let text = self.buffer.text();
        write_atomically(&path, text.as_bytes(), true).map_err(|error| io_error(&path, error))?;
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

/// Replaces `path` in one rename, so a failure leaves the previous content in place. `durable`
/// also waits until the content survives a power loss, which can take seconds on a busy disk.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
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
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".nvide-{}.tmp", std::process::id()));
    let temporary = directory.join(temporary_name);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        if durable {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&temporary, &target)
    })();
    if result.is_err() {
        // The save already failed; that error matters more than a leftover temporary file.
        let _ = fs::remove_file(&temporary);
        return result;
    }
    if durable {
        sync_directory(directory);
    }
    Ok(())
}

/// Best effort: the new content is already in place, so this must not report a failed save.
#[cfg(unix)]
fn sync_directory(directory: &Path) {
    if let Ok(directory) = fs::File::open(directory) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_directory: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use nvide_buffer::{CursorSnapshot, Edit};
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        document.save(false)?;
        assert!(!document.is_dirty());
        document.undo()?;
        assert!(document.is_dirty(), "undoing past the save is dirty");

        assert_eq!(Document::open(&path)?.buffer().text(), "xone\r\nλ");
        assert_eq!(directory.names()?, ["a.txt"]);
        Ok(())
    }

    #[test]
    fn a_new_file_appears_only_when_saved() -> TestResult {
        let directory = TestDirectory::new()?;
        let path = directory.file("new.txt");
        let mut document = Document::open(&path)?;
        assert!(!document.is_dirty() && !path.exists());
        insert(&mut document, "x")?;
        document.save(false)?;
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
            document.save(false),
            Err(DocumentError::ChangedOnDisk)
        ));
        assert!(document.is_dirty());
        assert_eq!(fs::read_to_string(&path)?, "two");

        document.save(true)?;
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
        assert!(matches!(document.save(true), Err(DocumentError::NoPath)));
        assert!(matches!(
            document.save_as(&taken, false),
            Err(DocumentError::AlreadyExists(_))
        ));
        assert_eq!(fs::read_to_string(&taken)?, "keep");
        assert!(document.is_dirty() && document.path().is_none());

        document.save_as(&directory.file("b.txt"), false)?;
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
        // Occupying the temporary name fails the save for every user, including root.
        let blocker = directory.file(&format!(".a.txt.nvide-{}.tmp", std::process::id()));
        fs::write(&blocker, "")?;
        assert!(matches!(
            document.save(false),
            Err(DocumentError::Io { .. })
        ));
        assert!(document.is_dirty());
        assert_eq!(fs::read_to_string(&path)?, "one");
        assert!(blocker.exists(), "a file this save did not create is kept");

        let missing = directory.file("missing").join("b.txt");
        assert!(document.save_as(&missing, false).is_err());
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
        document.save(false)?;
        assert!(fs::symlink_metadata(&link)?.is_symlink());
        assert_eq!(fs::read_to_string(&path)?, "xone");
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o750);
        Ok(())
    }
}
