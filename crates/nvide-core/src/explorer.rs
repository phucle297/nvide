//! The file tree beside the editor. It never changes files.

use crate::editor::{Key, Visible};
use nvide_ipc::schema::Span;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const HIDDEN: [&str; 2] = [".git", "target"];

struct Entry {
    path: PathBuf,
    name: String,
    depth: usize,
    directory: bool,
}

pub struct Explorer {
    root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    entries: Vec<Entry>,
    selected: usize,
    top: usize,
}

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    Open(PathBuf),
    Leave,
    Report(String),
}

impl Explorer {
    pub fn new(root: &Path) -> io::Result<Self> {
        let mut explorer = Self {
            root: std::path::absolute(root)?,
            expanded: BTreeSet::new(),
            entries: Vec::new(),
            selected: 0,
            top: 0,
        };
        fs::read_dir(&explorer.root)?;
        explorer.refresh();
        Ok(explorer)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn title(&self) -> String {
        self.root.file_name().map_or_else(
            || self.root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// Reads the open directories again and keeps the selected path when it still exists.
    fn refresh(&mut self) -> Vec<String> {
        let selected = self.entries.get(self.selected).map(|e| e.path.clone());
        self.entries.clear();
        let mut problems = Vec::new();
        let root = self.root.clone();
        self.read(&root, 0, &mut problems);
        self.selected = selected
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .unwrap_or(self.selected.min(self.entries.len().saturating_sub(1)));
        problems
    }

    fn read(&mut self, directory: &Path, depth: usize, problems: &mut Vec<String>) {
        let read = fs::read_dir(directory).and_then(|entries| {
            entries
                .map(|entry| {
                    let path = entry?.path();
                    Ok((!path.is_dir(), path))
                })
                .collect::<io::Result<Vec<_>>>()
        });
        let mut found = match read {
            Ok(found) => found,
            Err(error) => {
                problems.push(format!("{}: {error}", directory.display()));
                return;
            }
        };
        found.sort();
        for (is_file, path) in found {
            let name = match path.file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => continue,
            };
            if HIDDEN.contains(&name.as_str()) {
                continue;
            }
            self.entries.push(Entry {
                path: path.clone(),
                name,
                depth,
                directory: !is_file,
            });
            if !is_file && self.expanded.contains(&path) {
                self.read(&path, depth + 1, problems);
            }
        }
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        let last = self.entries.len().saturating_sub(1);
        match key {
            Key::Char('j') | Key::Down => self.selected = (self.selected + 1).min(last),
            Key::Char('k') | Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Escape => return Choice::Leave,
            Key::Char('R') => return self.reread(),
            Key::Enter | Key::Char('l') | Key::Right => {
                let Some(entry) = self.entries.get(self.selected) else {
                    return Choice::None;
                };
                if !entry.directory {
                    return Choice::Open(entry.path.clone());
                }
                let path = entry.path.clone();
                if !self.expanded.remove(&path) {
                    self.expanded.insert(path);
                }
                return self.reread();
            }
            Key::Char('h') | Key::Left => {
                let Some(entry) = self.entries.get(self.selected) else {
                    return Choice::None;
                };
                // An open directory closes; anything else goes to its parent.
                if !self.expanded.remove(&entry.path) {
                    let parent = entry.path.parent();
                    if let Some(at) = self.entries.iter().position(|e| Some(&*e.path) == parent) {
                        self.selected = at;
                    }
                    return Choice::None;
                }
                return self.reread();
            }
            Key::Char(c) => return Choice::Report(format!("Unsupported: {c}")),
            Key::Ctrl(c) => {
                return Choice::Report(format!("Unsupported: Ctrl-{}", c.to_ascii_uppercase()));
            }
            key => return Choice::Report(format!("Unsupported: {key:?}")),
        }
        Choice::None
    }

    fn reread(&mut self) -> Choice {
        match self.refresh().first() {
            Some(problem) => Choice::Report(problem.clone()),
            None => Choice::None,
        }
    }

    pub fn view(&mut self, rows: usize, columns: usize, focused: bool) -> Visible {
        if rows == 0 {
            return Visible::default();
        }
        self.top = crate::editor::scroll(self.top, self.selected, rows);
        let lines = self
            .entries
            .iter()
            .skip(self.top)
            .take(rows)
            .map(|entry| {
                let mark = match (entry.directory, self.expanded.contains(&entry.path)) {
                    (true, true) => "- ",
                    (true, false) => "+ ",
                    (false, _) => "  ",
                };
                let indent = "  ".repeat(entry.depth);
                crate::editor::displayed(&format!("{indent}{mark}{}", entry.name), 4)
                    .take(columns)
                    .collect()
            })
            .collect();
        let row = Span {
            row: u16::try_from(self.selected - self.top).unwrap_or(u16::MAX),
            start: 0,
            end: u16::try_from(columns).unwrap_or(u16::MAX),
        };
        Visible {
            lines,
            cursors: Vec::new(),
            styles: Vec::new(),
            selections: if focused && !self.entries.is_empty() {
                vec![row]
            } else {
                Vec::new()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_open_close_and_files_are_chosen() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("nvide-explorer-{}", std::process::id()));
        fs::create_dir_all(root.join("src/deep"))?;
        fs::create_dir_all(root.join(".git"))?;
        fs::write(root.join("a.txt"), "")?;
        fs::write(root.join("src/lib.rs"), "")?;
        let mut explorer = Explorer::new(&root)?;
        let lines = |explorer: &mut Explorer| explorer.view(9, 40, true).lines;
        assert_eq!(lines(&mut explorer), ["+ src", "  a.txt"]);

        for (key, name) in [
            (Key::Char(':'), ":"),
            (Key::Ctrl('q'), "Ctrl-Q"),
            (Key::Tab, "Tab"),
        ] {
            let report = Choice::Report(format!("Unsupported: {name}"));
            assert_eq!(explorer.handle(key), report);
        }

        explorer.handle(Key::Enter);
        assert_eq!(
            lines(&mut explorer),
            ["- src", "  + deep", "    lib.rs", "  a.txt"]
        );
        explorer.handle(Key::Char('j'));
        explorer.handle(Key::Char('j'));
        assert_eq!(
            explorer.handle(Key::Enter),
            Choice::Open(root.join("src/lib.rs"))
        );
        // The selection follows its file when entries before it change.
        fs::write(root.join("src/aaa.rs"), "")?;
        explorer.handle(Key::Char('R'));
        assert_eq!(explorer.view(9, 40, true).selections[0].row, 3);
        assert_eq!(explorer.view(2, 40, true).selections[0].row, 1);

        explorer.handle(Key::Char('h'));
        explorer.handle(Key::Char('h'));
        assert_eq!(lines(&mut explorer), ["+ src", "  a.txt"]);
        assert_eq!(explorer.handle(Key::Escape), Choice::Leave);
        fs::remove_dir_all(&root)?;
        // A tree that vanished is reported and leaves nothing selected.
        assert!(matches!(explorer.handle(Key::Char('R')), Choice::Report(_)));
        assert_eq!(explorer.handle(Key::Enter), Choice::None);
        assert!(explorer.view(9, 40, true).selections.is_empty());
        assert!(Explorer::new(&root).is_err());
        Ok(())
    }
}
