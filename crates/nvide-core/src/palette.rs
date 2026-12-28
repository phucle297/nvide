//! The command palette over the center of the window (P2.2).

use crate::{
    editor::{displayed, scroll, Key, Visible},
    places::step,
};
use nvide_ipc::schema::{ColoredSpan, Span};
use nvide_search::{Files, Listed};
use std::path::{Path, PathBuf, MAIN_SEPARATOR, MAIN_SEPARATOR_STR};

/// Behind the whole palette, as 0xFFRRGGBB.
const BACKGROUND: u32 = 0xff25_2833;
/// How many events one answer reads. Each brings many files to rank, so there are fewer than for a
/// search.
const EVENTS_PER_ANSWER: usize = 8;

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    /// Close the palette and type these keys.
    Use(Vec<Key>),
    /// Close the palette and open this file.
    Open(PathBuf),
    Close,
}

#[derive(Debug)]
struct Entry {
    /// What is typed. It ends with a space when the argument needs one before it.
    key: &'static str,
    argument: &'static str,
    description: &'static str,
    /// Only fills the command line.
    line: bool,
}

const fn run(key: &'static str, description: &'static str) -> Entry {
    Entry {
        key,
        argument: "",
        description,
        line: false,
    }
}

const fn line(key: &'static str, argument: &'static str, description: &'static str) -> Entry {
    Entry {
        key,
        argument,
        description,
        line: true,
    }
}

/// The inventory of P2.2, in its order.
const COMMANDS: &[Entry] = &[
    run(":w", "save the file"),
    run(":wa", "save every file"),
    line(":w ", "path", "save under another name"),
    line(":w!", "", "save over an external change"),
    line(":e ", "path", "open a file"),
    line(":e!", "", "discard changes and read the file again"),
    run(":q", "close the tab"),
    run(":wq", "save the file and close the tab"),
    line(":q!", "", "discard changes and close the tab"),
    run(":qa", "exit"),
    line(":qa!", "", "discard all changes and exit"),
    run(":sp", "split the window below"),
    run(":vs", "split the window to the right"),
    run("gt", "next tab"),
    run("gT", "previous tab"),
    run("Ctrl-E", "open or leave the explorer"),
    run("Ctrl-T", "open the terminal or go to it"),
    run(":term", "show or hide the terminal"),
    line(":grep ", "text", "search the project"),
    line(":s/", "old/new/", "replace on the line"),
    line(":%s/", "old/new/g", "replace in the file"),
    run("gd", "go to the definition"),
    run("gr", "list the references"),
    run("K", "explain the symbol"),
    line(":rename ", "name", "rename the symbol"),
    run(":format", "format the file"),
    run(":problems", "show or hide the problems"),
    run(":git", "show or hide the changed files"),
    line(":commit ", "message", "commit what is staged"),
    run(":push", "push commits"),
    run(":pull", "pull commits"),
    run(":trust", "trust the project"),
    run(":trust off", "stop trusting the project"),
    run(":reload", "load the configuration again"),
];

impl Entry {
    fn keys(&self) -> Vec<Key> {
        if let Some(letter) = self.key.strip_prefix("Ctrl-") {
            return letter.to_lowercase().chars().map(Key::Ctrl).collect();
        }
        let mut keys: Vec<Key> = self.key.chars().map(Key::Char).collect();
        if self.key.starts_with(':') && !self.line {
            keys.push(Key::Enter);
        }
        keys
    }

    fn rank(&self, query: &str) -> Option<usize> {
        let texts = [self.key, self.description];
        let ranks = texts.map(|text| rank(&text.to_lowercase(), query));
        ranks.into_iter().flatten().min()
    }
}

struct File {
    /// The path from the root.
    path: PathBuf,
    /// The path in lower case, and where the name begins in it.
    text: String,
    name: usize,
}

impl File {
    fn new(path: &Path) -> Self {
        let text = path.to_string_lossy().to_lowercase();
        Self {
            path: path.to_owned(),
            name: text.rfind(MAIN_SEPARATOR).map_or(0, |at| at + 1),
            text,
        }
    }

    fn rank(&self, query: &str) -> Option<usize> {
        match rank(&self.text[self.name..], query) {
            Some(rank) if rank < 2 => Some(rank),
            // Only the name has words.
            _ => Some(rank(&self.text, query)?.max(1)),
        }
    }
}

/// How well a text fits the query, both in lower case; less is better, and 2 is the worst.
/// Searches for characters, which is quick for many files also in an unoptimized build.
fn rank(text: &str, query: &str) -> Option<usize> {
    let Some(first) = query.chars().next() else {
        return Some(0);
    };
    let mut rest = text;
    for c in query.chars() {
        rest = &rest[rest.find(c)? + c.len_utf8()..];
    }
    let mut rank = 2;
    for (at, _) in text.match_indices(first) {
        if text[at..].starts_with(query) {
            if !text[..at].ends_with(char::is_alphanumeric) {
                return Some(0);
            }
            rank = 1;
        }
    }
    Some(rank)
}

#[derive(Clone, Copy)]
enum Found {
    Command(&'static Entry),
    /// An index of `files`.
    File(usize),
}

pub struct Palette {
    query: String,
    root: PathBuf,
    /// `None` once the walk ended.
    walk: Option<Files>,
    /// Whether `files` has every file when the walk ended.
    complete: bool,
    /// Sorted by path, as the walk finds them.
    files: Vec<File>,
    /// The entries that fit the query, by their rank.
    found: [Vec<Found>; 3],
    selected: usize,
    /// The user moved the selection, so it stays on its entry when others come before it.
    chosen: bool,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    rows: usize,
}

impl Palette {
    /// `walk` lists the files under `root`. Without it there are only commands.
    pub fn new(root: PathBuf, walk: Option<Files>) -> Self {
        let mut palette = Self {
            query: String::new(),
            root,
            complete: walk.is_some(),
            walk,
            files: Vec::new(),
            found: Default::default(),
            selected: 0,
            chosen: false,
            top: 0,
            rows: 1,
        };
        palette.find();
        palette
    }

    /// Takes what the walk found meanwhile, and tells whether it still runs.
    pub fn poll(&mut self) -> bool {
        for _ in 0..EVENTS_PER_ANSWER {
            match self.walk.as_ref().and_then(Files::poll) {
                Some(Listed::Files(paths)) => self.add(&paths),
                Some(Listed::Finished { complete }) => {
                    self.walk = None;
                    self.complete = complete;
                }
                None => break,
            }
        }
        self.walk.is_some()
    }

    fn add(&mut self, paths: &[PathBuf]) {
        let query = self.file_query();
        for path in paths {
            let file = File::new(path.strip_prefix(&self.root).unwrap_or(path));
            let rank = query.as_ref().and_then(|query| file.rank(query));
            self.files.push(file);
            if let Some(rank) = rank {
                self.insert(rank, Found::File(self.files.len() - 1));
            }
        }
    }

    /// What files must fit, or `None` when they are not listed.
    fn file_query(&self) -> Option<String> {
        let query = self.query.to_lowercase().replace('/', MAIN_SEPARATOR_STR);
        (!query.is_empty()).then_some(query)
    }

    fn insert(&mut self, rank: usize, found: Found) {
        let at: usize = self.found[..=rank].iter().map(Vec::len).sum();
        if self.chosen && at <= self.selected {
            self.selected += 1;
        }
        self.found[rank].push(found);
    }

    fn count(&self) -> usize {
        self.found.iter().map(Vec::len).sum()
    }

    fn find(&mut self) {
        self.found = Default::default();
        (self.selected, self.top, self.chosen) = (0, 0, false);
        let query = self.query.to_lowercase();
        for entry in COMMANDS {
            if let Some(rank) = entry.rank(&query) {
                self.insert(rank, Found::Command(entry));
            }
        }
        let Some(query) = self.file_query() else {
            return;
        };
        for at in 0..self.files.len() {
            if let Some(rank) = self.files[at].rank(&query) {
                self.insert(rank, Found::File(at));
            }
        }
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        let key = match key {
            Key::Ctrl('n') => Key::Down,
            Key::Ctrl('p') => Key::Up,
            key => key,
        };
        match key {
            Key::Char(c) => {
                self.query.push(c);
                self.find();
            }
            Key::Backspace => {
                if self.query.pop().is_some() {
                    self.find();
                }
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                let selected = step(key, self.selected, self.rows, self.count());
                let selected = selected.unwrap_or(self.selected);
                self.chosen |= selected != self.selected;
                self.selected = selected;
            }
            Key::Enter => match self.found.iter().flatten().nth(self.selected) {
                Some(Found::Command(entry)) => return Choice::Use(entry.keys()),
                Some(Found::File(at)) => {
                    return Choice::Open(self.root.join(&self.files[*at].path));
                }
                None => {}
            },
            Key::Escape | Key::Ctrl('P') => return Choice::Close,
            _ => {}
        }
        Choice::None
    }

    pub fn title(&self) -> String {
        let more = match (self.walk.is_some(), self.complete) {
            (true, _) => ", searching",
            (false, false) => ", not all",
            (false, true) => "",
        };
        let count = self.count();
        if self.query.is_empty() {
            format!("commands ({count}{more})")
        } else {
            format!("commands and files: {} ({count}{more})", self.query)
        }
    }

    /// The colors hide what is below, also in rows without an entry.
    pub fn view(&mut self, rows: usize, columns: usize) -> (Visible, Vec<ColoredSpan>) {
        if rows == 0 {
            return Default::default();
        }
        self.rows = rows;
        self.top = scroll(self.top, self.selected, rows);
        let widths = COMMANDS.iter().map(|e| e.key.len() + e.argument.len());
        let width = widths.max().unwrap_or(0);
        let shown = self.found.iter().flatten().skip(self.top).take(rows);
        let lines = shown.map(|found| {
            let line = match found {
                Found::Command(entry) => {
                    let key = format!("{}{}", entry.key, entry.argument);
                    format!("{key:width$}  {}", entry.description)
                }
                Found::File(at) => self.files[*at].path.display().to_string(),
            };
            displayed(&line, 4).take(columns).collect()
        });
        let cell = |value| u16::try_from(value).unwrap_or(u16::MAX);
        let whole = |row| Span {
            row: cell(row),
            start: 0,
            end: cell(columns),
        };
        let visible = Visible {
            lines: lines.collect(),
            selections: if self.count() == 0 {
                Vec::new()
            } else {
                vec![whole(self.selected - self.top)]
            },
            ..Visible::default()
        };
        let colors = (0..rows).map(|row| ColoredSpan {
            span: whole(row),
            foreground: 0,
            background: BACKGROUND,
        });
        (visible, colors.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Editor, Effect, Register};

    /// A palette whose walk ended without files.
    fn find(query: &str) -> Palette {
        let mut palette = Palette::new(PathBuf::from("root"), None);
        palette.complete = true;
        for c in query.chars() {
            assert_eq!(palette.handle(Key::Char(c)), Choice::None);
        }
        palette
    }

    fn add(palette: &mut Palette, paths: &[&str]) {
        // Joined by parts, so they get the separators of the platform.
        let paths = paths.iter().map(|path| {
            let parts = path.split('/');
            Path::new("root").join(parts.collect::<PathBuf>())
        });
        palette.add(&paths.collect::<Vec<_>>());
    }

    fn names(palette: &Palette) -> Vec<String> {
        let found = palette.found.iter().flatten().map(|found| match found {
            Found::Command(entry) => entry.key.to_owned(),
            Found::File(at) => {
                let path = palette.files[*at].path.display().to_string();
                path.replace(MAIN_SEPARATOR, "/")
            }
        });
        found.collect()
    }

    #[test]
    fn files_are_ranked_by_their_name_and_come_after_commands() {
        let paths = [
            "a/ma/x.rs",
            "format.rs",
            "m/a.rs",
            "src/a-Main.rs",
            "src/main.rs",
            "zz.rs",
        ];
        let expected = [
            "src/a-Main.rs",
            "src/main.rs",
            ":format",
            "a/ma/x.rs",
            "format.rs",
            "Ctrl-T",
            ":term",
            ":commit ",
            "m/a.rs",
        ];
        // The order is the same whether the files or the query came first.
        let mut late = find("MA");
        add(&mut late, &paths);
        assert_eq!(names(&late), expected);
        assert_eq!(late.title(), "commands and files: MA (9)");
        let mut early = find("");
        add(&mut early, &paths);
        assert_eq!(early.title(), "commands (34)");
        for c in "MA".chars() {
            early.handle(Key::Char(c));
        }
        assert_eq!(names(&early), expected);

        let mut palette = find("src/ma");
        add(&mut palette, &paths);
        assert_eq!(names(&palette), ["src/main.rs", "src/a-Main.rs"]);
        // A piece can start a word where it overlaps one that does not.
        assert_eq!(rank("ba-a-a", "a-a"), Some(0));
    }

    #[test]
    fn the_selection_stays_on_its_entry_while_files_arrive() {
        let mut palette = find("ma");
        // The first entry stays selected, also when the key cannot move.
        palette.handle(Key::Up);
        add(&mut palette, &["b/main.rs"]);
        let first = Path::new("root").join("b").join("main.rs");
        assert_eq!(palette.handle(Key::Enter), Choice::Open(first));

        palette.handle(Key::Down);
        let chosen = palette.handle(Key::Enter);
        assert!(matches!(chosen, Choice::Use(_)));
        add(&mut palette, &["c/format.rs", "c/main.rs", "d/main.rs"]);
        assert_eq!(names(&palette)[palette.selected], ":format");
        assert_eq!((palette.selected, palette.handle(Key::Enter)), (3, chosen));

        palette.handle(Key::Backspace);
        assert_eq!((palette.selected, palette.chosen), (0, false));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_unicode_still_opens() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new("root").join(std::ffi::OsStr::from_bytes(b"zz\xff.rs"));
        let mut palette = find("zz");
        palette.add(std::slice::from_ref(&path));
        assert_eq!(palette.view(1, 20).0.lines, ["zz\u{fffd}.rs"]);
        assert_eq!(palette.handle(Key::Enter), Choice::Open(path));
    }

    #[test]
    fn the_best_entries_come_first() {
        let keys = |query| names(&find(query));
        // The start of a word, then one piece, then letters with others between them.
        let expected = [
            "Ctrl-T",
            ":term",
            ":w!",
            ":w ",
            ":vs",
            "Ctrl-E",
            ":grep ",
            "gr",
            ":problems",
            ":trust",
            ":trust off",
            ":reload",
        ];
        assert_eq!(keys("TER"), expected);
        assert_eq!(keys("").len(), COMMANDS.len());
        assert!(keys("zz").is_empty());
        // A typed space asks for the entry with an argument.
        assert_eq!(keys(":w "), [":w "]);
    }

    #[test]
    fn keys_move_and_choose() {
        let mut palette = find("tab");
        assert_eq!(palette.title(), "commands and files: tab (5)");
        let (visible, colors) = palette.view(2, 24);
        let lines = [":q               close t", ":wq              save th"];
        assert_eq!(visible.lines, lines);
        assert_eq!(colors.len(), 2);
        for (key, selected) in [
            (Key::Up, 0),
            (Key::Down, 1),
            (Key::Ctrl('n'), 2),
            (Key::PageDown, 4),
            (Key::Down, 4),
            (Key::Ctrl('p'), 3),
            (Key::PageUp, 1),
            (Key::PageDown, 3),
        ] {
            assert_eq!(palette.handle(key), Choice::None);
            assert_eq!(palette.selected, selected, "{key:?}");
        }
        let (visible, _) = palette.view(2, 24);
        assert_eq!(
            (visible.selections[0].row, visible.selections[0].end),
            (1, 24)
        );
        let keys = vec![Key::Char('g'), Key::Char('t')];
        assert_eq!(palette.handle(Key::Enter), Choice::Use(keys));

        palette.handle(Key::Backspace);
        assert_eq!((palette.query.as_str(), palette.selected), ("ta", 0));
        assert_eq!(find("zz").handle(Key::Enter), Choice::None);
        for key in [Key::Escape, Key::Ctrl('P')] {
            assert_eq!(palette.handle(key), Choice::Close);
        }
    }

    #[test]
    fn the_editor_accepts_every_entry_that_runs_at_once() {
        // The workspace takes the keys with Ctrl before the editor.
        let typed = |entry: &&Entry| !entry.line && !entry.key.starts_with("Ctrl-");
        for entry in COMMANDS.iter().filter(typed) {
            let mut editor = Editor::default();
            let mut effect = Effect::None;
            for key in entry.keys() {
                effect = editor.handle(key, &mut Register::default());
            }
            assert_ne!(effect, Effect::None, "{entry:?}");
            assert_eq!(editor.message(), "", "{entry:?}");
        }
    }
}
