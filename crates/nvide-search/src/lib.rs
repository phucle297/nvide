//! Literal search through the files of a project on a background thread (ADR-0030).

use ignore::WalkBuilder;
use regex::{Regex, RegexBuilder};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread,
};

/// A search stops here, because nobody reads more and each match takes memory.
pub const MAX_MATCHES: usize = 10_000;
/// Longer files are skipped, because a file is read whole.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// A NUL this early marks a binary file, as in Git.
const BINARY_PROBE: usize = 8_000;
const MAX_LINE_CHARS: usize = 300;
/// How much a line shows before a match that is far to the right.
const LEAD_CHARS: usize = 40;
/// Unread messages. A full queue makes the search wait for its reader.
const QUEUE: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Match {
    pub path: PathBuf,
    /// Counted from zero.
    pub line: usize,
    /// The first matched character of the line, counted from zero.
    pub column: usize,
    /// The part of the line around the match.
    pub text: String,
}

/// What a search says while it runs. Matches come sorted by path and line.
#[derive(Debug, Eq, PartialEq)]
pub enum Event {
    Matches(Vec<Match>),
    /// A file or directory that could not be read. The search goes on.
    Unreadable(String),
    /// The search ended. `complete` is false when it stopped at `MAX_MATCHES`.
    Finished {
        complete: bool,
    },
}

/// A running search. Dropping it stops the work.
pub struct Search {
    events: Receiver<Event>,
    canceled: Arc<AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}

impl Search {
    /// Searches the files under `root`. `open` replaces the content of files that have unsaved
    /// changes. Case matters only when `text` has an uppercase letter.
    pub fn start(root: &Path, text: &str, open: HashMap<PathBuf, String>) -> io::Result<Self> {
        let pattern = RegexBuilder::new(&regex::escape(text))
            .case_insensitive(!text.chars().any(char::is_uppercase))
            .build()
            .map_err(io::Error::other)?;
        let (sender, events) = mpsc::sync_channel(QUEUE);
        let root = root.to_owned();
        let canceled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&canceled);
        thread::Builder::new()
            .name("nvide-search".to_owned())
            .spawn(move || {
                // An error means that the reader is gone.
                let _ = run(&root, &pattern, &open, &sender, &stop);
            })?;
        Ok(Self { events, canceled })
    }

    /// The next event that is ready.
    pub fn poll(&self) -> Option<Event> {
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            // The thread always finishes with an event unless it broke down.
            Err(TryRecvError::Disconnected) => Some(Event::Finished { complete: false }),
        }
    }
}

fn run(
    root: &Path,
    pattern: &Regex,
    open: &HashMap<PathBuf, String>,
    events: &SyncSender<Event>,
    canceled: &AtomicBool,
) -> Result<(), mpsc::SendError<Event>> {
    let mut left = MAX_MATCHES;
    let walk = WalkBuilder::new(root)
        .hidden(false)
        // Ignore files count without a repository too.
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(std::cmp::Ord::cmp)
        .build();
    for entry in walk {
        if canceled.load(Ordering::Relaxed) {
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                events.send(Event::Unreadable(error.to_string()))?;
                continue;
            }
        };
        // Links are not followed, so a loop or a file outside the project is never read.
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let read;
        let text = match open.get(path) {
            Some(text) => text.as_str(),
            None => match read_text(path) {
                Ok(Some(text)) => {
                    read = text;
                    &read
                }
                Ok(None) => continue,
                Err(error) => {
                    events.send(Event::Unreadable(format!("{}: {error}", path.display())))?;
                    continue;
                }
            },
        };
        let mut found = matches(path, text, pattern, left + 1);
        let complete = found.len() <= left;
        found.truncate(left);
        left -= found.len();
        if !found.is_empty() {
            events.send(Event::Matches(found))?;
        }
        if !complete {
            return events.send(Event::Finished { complete: false });
        }
    }
    events.send(Event::Finished { complete: true })
}

/// Returns `None` for files that hold no text NVide could open.
fn read_text(path: &Path) -> io::Result<Option<String>> {
    if fs::metadata(path)?.len() > MAX_FILE_BYTES {
        return Ok(None);
    }
    let bytes = fs::read(path)?;
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

fn matches(path: &Path, text: &str, pattern: &Regex, most: usize) -> Vec<Match> {
    let (mut line, mut line_start) = (0, 0);
    let mut found = Vec::new();
    for hit in pattern.find_iter(text).take(most) {
        let before = &text[line_start..hit.start()];
        line += before.matches('\n').count();
        if let Some(at) = before.rfind('\n') {
            line_start += at + 1;
        }
        let column = text[line_start..hit.start()].chars().count();
        let rest = text[line_start..].split(['\n', '\r']).next().unwrap_or("");
        let hidden = if column > MAX_LINE_CHARS - LEAD_CHARS {
            column - LEAD_CHARS
        } else {
            0
        };
        found.push(Match {
            path: path.to_owned(),
            line,
            column,
            text: rest.chars().skip(hidden).take(MAX_LINE_CHARS).collect(),
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn directory(name: &str) -> io::Result<PathBuf> {
        let path = std::env::temp_dir().join(format!("nvide-search-{name}-{}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Everything a search says, with paths below `root` as `path:line:column`.
    fn all(root: &Path, search: &Search) -> Result<(Vec<String>, Vec<String>, bool), String> {
        let (mut found, mut unreadable) = (Vec::new(), Vec::new());
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            match search.poll() {
                Some(Event::Matches(matches)) => found.extend(matches.into_iter().map(|m| {
                    let path = m.path.strip_prefix(root).unwrap_or(&m.path);
                    let path = path.display().to_string().replace('\\', "/");
                    format!("{path}:{}:{}", m.line, m.column)
                })),
                Some(Event::Unreadable(problem)) => unreadable.push(problem),
                Some(Event::Finished { complete }) => return Ok((found, unreadable, complete)),
                None => thread::sleep(Duration::from_millis(1)),
            }
        }
        Err("the search did not end".to_owned())
    }

    #[test]
    fn matches_come_in_order_and_ignored_binary_and_linked_files_are_left_out() -> TestResult {
        let root = directory("tree")?;
        for name in [".git", "skipped", "src/deep"] {
            fs::create_dir_all(root.join(name))?;
        }
        fs::write(root.join(".gitignore"), "skipped/\n*.log\n")?;
        fs::write(root.join(".git/config"), "needle")?;
        fs::write(root.join("skipped/a.txt"), "needle")?;
        fs::write(root.join("a.log"), "needle")?;
        fs::write(root.join(".hidden"), "needle")?;
        fs::write(root.join("binary"), b"needle\0")?;
        fs::write(root.join("latin1"), b"needle \xe9")?;
        fs::write(root.join("src/b.rs"), "é Needle needle\r\n\nNEEDLE\n")?;
        fs::write(root.join("src/deep/a.rs"), "x\nneedle")?;
        fs::write(root.join("src/open.rs"), "on disk")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("src/loop"))?;
        let open = HashMap::from([(root.join("src/open.rs"), "a needle".to_owned())]);

        let (found, unreadable, complete) = all(&root, &Search::start(&root, "needle", open)?)?;
        let expected = [
            ".hidden:0:0",
            "src/b.rs:0:2",
            "src/b.rs:0:9",
            "src/b.rs:2:0",
            "src/deep/a.rs:1:0",
            "src/open.rs:0:2",
        ];
        assert_eq!(found, expected);
        assert!(unreadable.is_empty() && complete, "{unreadable:?}");

        // An uppercase letter makes case matter, and nothing in the text is a pattern.
        let search = Search::start(&root, "Needle", HashMap::new())?;
        assert_eq!(all(&root, &search)?.0, ["src/b.rs:0:2"]);
        let search = Search::start(&root, "need.e", HashMap::new())?;
        assert!(all(&root, &search)?.0.is_empty());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn a_missing_root_is_reported_and_the_search_ends() -> TestResult {
        let root = directory("missing")?;
        fs::remove_dir_all(&root)?;
        let (found, unreadable, complete) =
            all(&root, &Search::start(&root, "x", HashMap::new())?)?;
        assert!(found.is_empty() && complete);
        assert_eq!(unreadable.len(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_do_not_stop_the_search() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let root = directory("unreadable")?;
        for name in ["a", "b", "c"] {
            fs::write(root.join(name), "needle")?;
        }
        fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o000))?;
        // Root reads everything, so there is nothing to test then.
        let is_root = fs::read(root.join("b")).is_ok();
        let (found, unreadable, complete) =
            all(&root, &Search::start(&root, "needle", HashMap::new())?)?;
        if !is_root {
            assert_eq!(found, ["a:0:0", "c:0:0"]);
            assert_eq!(unreadable.len(), 1);
        }
        assert!(complete);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn a_search_stops_at_its_limit_and_when_nobody_listens() -> TestResult {
        let root = directory("limit")?;
        for index in 0..QUEUE * 2 {
            fs::write(root.join(format!("{index:04}")), "a ".repeat(30))?;
        }
        let search = Search::start(&root, "a", HashMap::new())?;
        let (found, _, complete) = all(&root, &search)?;
        assert_eq!((found.len(), complete), (MAX_MATCHES, false));

        let (sender, events) = mpsc::sync_channel(1);
        let (nothing, stop) = (HashMap::new(), AtomicBool::new(false));
        drop(events);
        assert!(run(&root, &Regex::new("a")?, &nothing, &sender, &stop).is_err());
        // A canceled search reads no more files, even when it found nothing yet.
        let (sender, events) = mpsc::sync_channel(1);
        let search = Search {
            events,
            canceled: Arc::new(stop),
        };
        let stop = Arc::clone(&search.canceled);
        drop(search);
        assert!(stop.load(Ordering::Relaxed));
        assert!(run(&root, &Regex::new("a")?, &nothing, &sender, &stop).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn a_long_line_shows_the_part_around_its_match() -> TestResult {
        let text = format!("{}needle{}", "é".repeat(1_000), "x".repeat(1_000));
        let found = matches(Path::new("a"), &text, &Regex::new("needle")?, 9);
        assert_eq!(found[0].column, 1_000);
        assert_eq!(found[0].text.chars().count(), MAX_LINE_CHARS);
        assert_eq!(found[0].text.find("needle"), Some(LEAD_CHARS * 2));
        Ok(())
    }
}
