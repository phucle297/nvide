//! The list of places in files below the editor, such as the matches of a project search.

use crate::editor::{displayed, scroll, Key, Visible};
use nvide_ipc::schema::Span;
use nvide_search::{Event, Match, Search};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

/// How many events one answer reads, so a fast search cannot hold back typing.
const EVENTS_PER_ANSWER: usize = 64;

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    Open {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    Leave,
    Close,
}

/// Where a key moves the selection in a list, or `None` when it does not move it.
pub(crate) fn step(key: Key, selected: usize, rows: usize, count: usize) -> Option<usize> {
    let last = count.saturating_sub(1);
    Some(match key {
        Key::Char('j') | Key::Down => (selected + 1).min(last),
        Key::Char('k') | Key::Up => selected.saturating_sub(1),
        Key::PageDown => (selected + rows).min(last),
        Key::PageUp => selected.saturating_sub(rows),
        Key::Home => 0,
        Key::End => last,
        _ => return None,
    })
}

pub struct Places {
    root: PathBuf,
    title: String,
    query: String,
    /// `None` once the search ended.
    search: Option<Search>,
    found: Vec<Match>,
    unreadable: Vec<String>,
    complete: bool,
    selected: usize,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    rows: usize,
}

impl Places {
    /// Starts to search `root`. `open` is the text of files with unsaved changes.
    pub fn search(root: &Path, query: &str, open: HashMap<PathBuf, String>) -> io::Result<Self> {
        Ok(Self {
            root: root.to_owned(),
            title: format!("search: {query}"),
            query: query.to_owned(),
            search: Some(Search::start(root, query, open)?),
            found: Vec::new(),
            unreadable: Vec::new(),
            complete: true,
            selected: 0,
            top: 0,
            rows: 1,
        })
    }

    /// A list that is complete from the start.
    pub fn list(root: &Path, title: &str, found: Vec<Match>) -> Self {
        Self {
            root: root.to_owned(),
            title: title.to_owned(),
            query: String::new(),
            search: None,
            found,
            unreadable: Vec::new(),
            complete: true,
            selected: 0,
            top: 0,
            rows: 1,
        }
    }

    /// Takes what the search found meanwhile. Returns a report when the search just ended.
    pub fn poll(&mut self) -> Option<String> {
        for _ in 0..EVENTS_PER_ANSWER {
            match self.search.as_ref()?.poll()? {
                Event::Matches(found) => self.found.extend(found),
                Event::Unreadable(problem) => self.unreadable.push(problem),
                Event::Finished { complete } => {
                    self.search = None;
                    self.complete = complete;
                    return Some(self.report());
                }
            }
        }
        None
    }

    fn report(&self) -> String {
        let mut report = match (self.found.len(), self.complete) {
            (0, true) => format!("not found: {}", self.query),
            (count, true) => format!("{count} matches"),
            (count, false) => format!("stopped after {count} matches"),
        };
        if let Some(first) = self.unreadable.first() {
            report.push_str(&format!("; {} not read: {first}", self.unreadable.len()));
        }
        report
    }

    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// Shows other places under the same title.
    pub fn replace(&mut self, found: Vec<Match>) {
        self.found = found;
        self.selected = self.selected.min(self.found.len().saturating_sub(1));
    }

    /// Whether this is the list that was made with `title`.
    pub fn is_list(&self, title: &str) -> bool {
        self.query.is_empty() && self.title == title
    }

    pub fn title(&self) -> String {
        let more = match (self.is_searching(), self.complete) {
            (true, _) => ", searching",
            (false, false) => ", not all",
            (false, true) => "",
        };
        format!("{} ({}{more})", self.title, self.found.len())
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        if let Some(selected) = step(key, self.selected, self.rows, self.found.len()) {
            self.selected = selected;
            return Choice::None;
        }
        match key {
            Key::Enter => match self.found.get(self.selected) {
                Some(found) => Choice::Open {
                    path: found.path.clone(),
                    line: found.line,
                    column: found.column,
                },
                None => Choice::None,
            },
            Key::Escape => Choice::Leave,
            Key::Char('q') => Choice::Close,
            _ => Choice::None,
        }
    }

    pub fn view(&mut self, rows: usize, columns: usize, focused: bool) -> Visible {
        if rows == 0 {
            return Visible::default();
        }
        self.rows = rows;
        self.top = scroll(self.top, self.selected, rows);
        let shown = self.found.iter().skip(self.top).take(rows);
        let lines = shown.map(|found| {
            let path = found.path.strip_prefix(&self.root).unwrap_or(&found.path);
            let text = found.text.trim_start();
            let line = format!("{}:{}: {text}", path.display(), found.line + 1);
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
            selections: if focused && !self.found.is_empty() {
                vec![selected]
            } else {
                Vec::new()
            },
            ..Visible::default()
        }
    }
}
