//! The core's side of the Git host process, and the list of changed files (ADR-0032).

use crate::{
    diff::Diff,
    editor::{displayed, scroll, Key, Visible},
    host::Host,
    places::step,
};
use nvide_ipc::schema::{ColoredSpan, FileState, GitAction, GitFile, GitReply, GitRequest, Span};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// A host that takes longer than this is lost. Only the background thread waits for it.
const PATIENCE: Duration = Duration::from_secs(60);
/// A write can run hooks or use the network.
const LONG_PATIENCE: Duration = Duration::from_secs(600);
const REFRESH_MS: u16 = 50;

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    Open {
        path: PathBuf,
        /// Where to go in the file, counted from zero.
        line: Option<usize>,
    },
    Ask(GitAction),
    /// Nothing was done, for this reason.
    Refuse(&'static str),
    Reread,
    Leave,
    Close,
}

pub struct Git {
    requests: Sender<GitRequest>,
    /// Whether the project is trusted now, which also counts for requests that still wait.
    trusted: Arc<AtomicBool>,
    replies: Receiver<GitReply>,
    /// The requests without a reply, which come in the same order.
    waiting: VecDeque<GitAction>,
    /// A pull ended, well or not, so files on the disk can be new.
    pub pulled: bool,
    /// Shown in place of the list.
    diff: Option<Diff>,
    root: PathBuf,
    branch: String,
    files: Vec<GitFile>,
    complete: bool,
    /// Why there is no list.
    failure: Option<String>,
    selected: usize,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    rows: usize,
}

impl Git {
    /// The host runs in `directory`, once there is something to ask.
    pub fn start(directory: &Path) -> io::Result<Self> {
        let (requests, received) = mpsc::channel();
        let (sender, replies) = mpsc::channel();
        let directory = directory.to_owned();
        let trusted = Arc::new(AtomicBool::new(false));
        let now = Arc::clone(&trusted);
        thread::Builder::new()
            .name("nvide-git".to_owned())
            .spawn(move || work(&directory, &now, &received, &sender))?;
        Ok(Self {
            requests,
            trusted,
            replies,
            waiting: VecDeque::new(),
            pulled: false,
            diff: None,
            root: PathBuf::new(),
            branch: String::new(),
            files: Vec::new(),
            complete: true,
            failure: None,
            selected: 0,
            top: 0,
            rows: 1,
        })
    }

    pub fn set_trusted(&mut self, trusted: bool) {
        self.trusted.store(trusted, Ordering::SeqCst);
    }

    pub fn ask(&mut self, trusted: bool, action: GitAction) {
        self.set_trusted(trusted);
        let request = GitRequest {
            trusted,
            action: action.clone(),
        };
        if self.requests.send(request).is_ok() {
            self.waiting.push_back(action);
        }
    }

    /// Reads everything that is shown again.
    pub fn reread(&mut self, trusted: bool) {
        self.ask(trusted, GitAction::Status);
        if let Some(diff) = &self.diff {
            let (path, staged) = (diff.path.clone(), diff.staged);
            self.ask(trusted, GitAction::Diff { path, staged });
        }
    }

    /// The diff that `action` asked for, if it is still shown.
    fn asked_by(&mut self, action: Option<&GitAction>) -> Option<&mut Diff> {
        let Some(GitAction::Diff { path, staged }) = action else {
            return None;
        };
        let diff = self.diff.as_mut();
        diff.filter(|diff| diff.path == *path && diff.staged == *staged)
    }

    /// Takes the replies that came. Returns what the user should know.
    pub fn poll(&mut self) -> Option<String> {
        let mut message = None;
        while let Ok(reply) = self.replies.try_recv() {
            let action = self.waiting.pop_front();
            self.pulled |= action == Some(GitAction::Pull);
            match reply {
                GitReply::Status {
                    root,
                    branch,
                    files,
                    complete,
                } => {
                    // The selection stays at its file, or at the place where that was.
                    let path = self.files.get(self.selected).map(|file| &file.path);
                    let same = files.iter().position(|file| Some(&file.path) == path);
                    let last = files.len().saturating_sub(1);
                    self.selected = same.unwrap_or(self.selected).min(last);
                    self.root = root.into();
                    self.branch = branch;
                    self.files = files;
                    self.complete = complete;
                    self.failure = None;
                }
                GitReply::Diff(hunks) => {
                    if let Some(diff) = self.asked_by(action.as_ref()) {
                        diff.set(hunks);
                    }
                }
                GitReply::Failure(reason) if action == Some(GitAction::Status) => {
                    self.files.clear();
                    self.failure = Some(reason);
                }
                GitReply::Failure(reason) => {
                    if matches!(action, Some(GitAction::Diff { .. })) {
                        if self.asked_by(action.as_ref()).is_none() {
                            continue;
                        }
                        self.diff = None;
                    }
                    message = Some(reason);
                }
                GitReply::Done(said) => {
                    message = Some(said).filter(|said| !said.is_empty());
                    self.reread(self.trusted.load(Ordering::SeqCst));
                }
            }
        }
        message
    }

    /// How soon it is worth asking for a view again.
    pub fn refresh_ms(&self) -> u16 {
        if self.waiting.is_empty() {
            0
        } else {
            REFRESH_MS
        }
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        match key {
            Key::Char('r') => return Choice::Reread,
            Key::Char('s') => return self.stage(false).unwrap_or_else(Choice::Refuse),
            Key::Char('u') => return self.stage(true).unwrap_or_else(Choice::Refuse),
            _ => {}
        }
        if let Some(diff) = &mut self.diff {
            if diff.handle(key) {
                return Choice::None;
            }
            match key {
                Key::Char('o') => {
                    return Choice::Open {
                        path: self.root.join(&diff.path),
                        line: Some(diff.line()),
                    }
                }
                Key::Tab => {
                    let (path, staged) = (diff.path.clone(), !diff.staged);
                    return self.open_diff(path, staged);
                }
                Key::Escape | Key::Char('q') => self.diff = None,
                _ => {}
            }
            return Choice::None;
        }
        if let Some(selected) = step(key, self.selected, self.rows, self.files.len()) {
            self.selected = selected;
            return Choice::None;
        }
        match key {
            Key::Char('o') => match self.files.get(self.selected) {
                Some(file) => Choice::Open {
                    path: self.root.join(&file.path),
                    line: None,
                },
                None => Choice::None,
            },
            Key::Enter => match self.files.get(self.selected) {
                Some(file) => {
                    // What is not staged yet comes first, because that is what one works on.
                    let staged = file.unstaged == FileState::Unchanged;
                    self.open_diff(file.path.clone(), staged)
                }
                None => Choice::None,
            },
            Key::Escape => Choice::Leave,
            Key::Char('q') => Choice::Close,
            _ => Choice::None,
        }
    }

    /// Takes the file, or what is chosen in its diff, into the index or out of it.
    fn stage(&mut self, unstage: bool) -> Result<Choice, &'static str> {
        let path = match &self.diff {
            Some(diff) => Some(&diff.path),
            None => self.files.get(self.selected).map(|file| &file.path),
        };
        let file = self.files.iter().find(|file| Some(&file.path) == path);
        let file = file.ok_or("there is no change here")?;
        let mut hunk = None;
        if let Some(diff) = &self.diff {
            if diff.staged != unstage {
                return Err("Tab shows the changes that this key is for");
            }
            // The lines on the screen may not be the ones in the index any more.
            if !self.waiting.is_empty() {
                return Err("still reading; try again");
            }
            let (chosen, all) = diff.chosen().ok_or("there is no change here")?;
            // A patch cannot tell an empty file from none, so a file comes or goes as a whole.
            let (comes, goes) = if unstage {
                (
                    file.staged == FileState::Deleted,
                    file.staged == FileState::Added,
                )
            } else {
                let new = matches!(file.unstaged, FileState::Untracked | FileState::Added);
                (new, file.unstaged == FileState::Deleted)
            };
            if comes && !all {
                return Err("the index does not have this file; take all of it first");
            }
            hunk = (!(all && (comes || goes))).then_some(chosen);
        } else if unstage && file.staged == FileState::Unchanged {
            return Err("nothing of this file is staged");
        } else if !unstage && file.unstaged == FileState::Unchanged {
            return Err("all of this file is staged");
        }
        Ok(Choice::Ask(GitAction::Stage {
            path: file.path.clone(),
            unstage,
            hunk,
        }))
    }

    fn open_diff(&mut self, path: String, staged: bool) -> Choice {
        self.diff = Some(Diff::new(path.clone(), staged));
        Choice::Ask(GitAction::Diff { path, staged })
    }

    pub fn title(&self) -> String {
        if let Some(diff) = &self.diff {
            return diff.title();
        }
        let place = match (&self.failure, self.branch.as_str()) {
            (Some(_), _) => return "Git".to_owned(),
            (None, "") => "changes".to_owned(),
            (None, branch) => format!("changes on {branch}"),
        };
        let more = match (self.waiting.is_empty(), self.complete) {
            (true, true) => "",
            (true, false) => ", not all",
            _ => ", reading",
        };
        format!("{place} ({}{more})", self.files.len())
    }

    pub fn view(
        &mut self,
        rows: usize,
        columns: usize,
        focused: bool,
    ) -> (Visible, Vec<ColoredSpan>) {
        match &mut self.diff {
            Some(diff) => diff.view(rows, columns, focused),
            None => (self.view_files(rows, columns, focused), Vec::new()),
        }
    }

    fn view_files(&mut self, rows: usize, columns: usize, focused: bool) -> Visible {
        if rows == 0 {
            return Visible::default();
        }
        if let Some(failure) = &self.failure {
            let lines = failure.lines().take(rows);
            return Visible {
                lines: lines
                    .map(|line| displayed(line, 4).take(columns).collect())
                    .collect(),
                ..Visible::default()
            };
        }
        self.rows = rows;
        self.top = scroll(self.top, self.selected, rows);
        let shown = self.files.iter().skip(self.top).take(rows);
        let lines = shown.map(|file| {
            let line = format!("{} {}", letters(file), file.path);
            displayed(&line, 4).take(columns).collect()
        });
        let cell = |value| u16::try_from(value).unwrap_or(u16::MAX);
        let selected = Span {
            row: cell(self.selected - self.top),
            start: 0,
            end: cell(columns),
        };
        Visible {
            lines: lines.collect(),
            selections: if focused && !self.files.is_empty() {
                vec![selected]
            } else {
                Vec::new()
            },
            ..Visible::default()
        }
    }
}

/// The state as `git status --short` shows it: what is staged, then what is not.
fn letters(file: &GitFile) -> &'static str {
    use FileState::{Added, Conflicted, Deleted, Modified, Unchanged, Untracked};
    match (file.staged, file.unstaged) {
        (_, Conflicted) | (Conflicted, _) => "UU",
        (Unchanged, Untracked) => "??",
        (Unchanged, Added) => " A",
        (Unchanged, Modified) => " M",
        (Unchanged, Deleted) => " D",
        (Added, Unchanged) => "A ",
        (Added, Deleted) => "AD",
        (Added, _) => "AM",
        (Modified, Unchanged) => "M ",
        (Modified, Deleted) => "MD",
        (Modified, _) => "MM",
        // The file was removed from the index and is still on the disk.
        (Deleted, Untracked | Added) => "D?",
        (Deleted, _) => "D ",
        (Unchanged | Untracked, _) => "  ",
    }
}

fn work(
    directory: &Path,
    trusted: &AtomicBool,
    requests: &Receiver<GitRequest>,
    replies: &Sender<GitReply>,
) {
    let mut host = None;
    while let Ok(mut request) = requests.recv() {
        // The user can have withdrawn the trust while the request waited.
        request.trusted &= trusted.load(Ordering::SeqCst);
        // A host that failed starts again with the next request, which only the user causes.
        let mut running = match host.take() {
            Some(running) => Ok(running),
            None => Host::start("nvide-git", "NVIDE_GIT_BIN", Some(directory)),
        };
        let reply = match &mut running {
            Ok(running) => {
                let patience = match request.action {
                    GitAction::Status | GitAction::Diff { .. } => PATIENCE,
                    _ => LONG_PATIENCE,
                };
                let deadline = Instant::now() + patience;
                let reply = running.client.git_before(&request, deadline);
                reply.map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        if reply.is_ok() {
            host = running.ok();
        }
        let reply = reply.unwrap_or_else(|error| GitReply::Failure(format!("no Git: {error}")));
        if replies.send(reply).is_err() {
            return;
        }
    }
}
