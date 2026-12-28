//! The core's side of the Git host process, and the list of changed files (ADR-0032).

use crate::{
    editor::{displayed, scroll, Key, Visible},
    host::Host,
    places::step,
};
use nvide_ipc::schema::{FileState, GitAction, GitFile, GitReply, GitRequest, Span};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

/// A host that reads for longer than this is lost. Only the background thread waits for it.
const PATIENCE: Duration = Duration::from_secs(60);
const REFRESH_MS: u16 = 50;

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    Open(PathBuf),
    Reread,
    Leave,
    Close,
}

pub struct Git {
    requests: Sender<GitRequest>,
    replies: Receiver<GitReply>,
    /// Requests without a reply.
    waiting: usize,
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
        thread::Builder::new()
            .name("nvide-git".to_owned())
            .spawn(move || work(&directory, &received, &sender))?;
        Ok(Self {
            requests,
            replies,
            waiting: 0,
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

    pub fn ask(&mut self, trusted: bool, action: GitAction) {
        if self.requests.send(GitRequest { trusted, action }).is_ok() {
            self.waiting += 1;
        }
    }

    /// Takes the replies that came.
    pub fn poll(&mut self) {
        while let Ok(reply) = self.replies.try_recv() {
            self.waiting = self.waiting.saturating_sub(1);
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
                GitReply::Failure(reason) => {
                    self.files.clear();
                    self.failure = Some(reason);
                }
                GitReply::Diff(_) => {}
            }
        }
    }

    /// How soon it is worth asking for a view again.
    pub fn refresh_ms(&self) -> u16 {
        if self.waiting > 0 {
            REFRESH_MS
        } else {
            0
        }
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        if let Some(selected) = step(key, self.selected, self.rows, self.files.len()) {
            self.selected = selected;
            return Choice::None;
        }
        match key {
            Key::Char('o') => match self.files.get(self.selected) {
                Some(file) => Choice::Open(self.root.join(&file.path)),
                None => Choice::None,
            },
            Key::Char('r') => Choice::Reread,
            Key::Escape => Choice::Leave,
            Key::Char('q') => Choice::Close,
            _ => Choice::None,
        }
    }

    pub fn title(&self) -> String {
        let place = match (&self.failure, self.branch.as_str()) {
            (Some(_), _) => return "Git".to_owned(),
            (None, "") => "changes".to_owned(),
            (None, branch) => format!("changes on {branch}"),
        };
        let more = match (self.waiting, self.complete) {
            (0, true) => "",
            (0, false) => ", not all",
            _ => ", reading",
        };
        format!("{place} ({}{more})", self.files.len())
    }

    pub fn view(&mut self, rows: usize, columns: usize, focused: bool) -> Visible {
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

fn work(directory: &Path, requests: &Receiver<GitRequest>, replies: &Sender<GitReply>) {
    let mut host = None;
    while let Ok(request) = requests.recv() {
        // A host that failed starts again with the next request, which only the user causes.
        let mut running = match host.take() {
            Some(running) => Ok(running),
            None => Host::start("nvide-git", "NVIDE_GIT_BIN", Some(directory)),
        };
        let reply = match &mut running {
            Ok(running) => {
                let reply = running
                    .client
                    .git_before(&request, Instant::now() + PATIENCE);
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
