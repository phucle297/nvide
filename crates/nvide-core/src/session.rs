//! What a project looked like, kept so it can be opened again (ADR-0028).

use crate::{
    document::{write_atomically, Fingerprint},
    layout::{Layout, WindowId},
};
use nvide_ipc::FileLock;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HEADER: &str = "nvide-session 1";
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
}

pub enum Found {
    Nothing,
    Session(Session),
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
        if let Some(session) = std::str::from_utf8(&bytes).ok().and_then(decode) {
            return Ok(Found::Session(session));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let seconds = now.unwrap_or_default().as_secs();
        let kept = self.file.with_extension(format!("damaged-{seconds}"));
        fs::rename(&self.file, &kept)?;
        Ok(Found::Damaged(kept))
    }

    pub fn write(&mut self, session: &Session) -> io::Result<()> {
        let text = encode(session)?;
        let content = hash(text.as_bytes());
        if self.written != Some(content) {
            // Typing must not wait for a busy disk. A crash of the editor does not need it either.
            write_atomically(&self.file, text.as_bytes(), false)?;
            self.written = Some(content);
        }
        Ok(())
    }

    pub fn remove(self) -> io::Result<()> {
        match fs::remove_file(&self.file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Unsaved text can be private, so only the user may look inside.
fn create_private(directory: &Path) -> io::Result<()> {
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

fn put(body: &mut String, value: &str) {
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

struct Values<'a>(&'a str);

impl<'a> Values<'a> {
    fn next(&mut self) -> Option<&'a str> {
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
        assert!(matches!(store.read()?, Found::Session(found) if found == session()));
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
