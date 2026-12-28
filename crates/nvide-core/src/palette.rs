//! The command palette over the center of the window (P2.2).

use crate::{
    editor::{displayed, scroll, Key, Visible},
    places::step,
};
use nvide_ipc::schema::{ColoredSpan, Span};

/// Behind the whole palette, as 0xFFRRGGBB.
const BACKGROUND: u32 = 0xff25_2833;

/// What a key press asks the workspace to do.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    None,
    /// Close the palette and type these keys.
    Use(Vec<Key>),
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

    fn rank(&self, query: &str) -> Option<u8> {
        let texts = [self.key, self.description];
        let ranks = texts.map(|text| rank(&text.to_lowercase(), query));
        ranks.into_iter().flatten().min()
    }
}

/// How well a text fits the query, both in lower case; less is better.
fn rank(text: &str, query: &str) -> Option<u8> {
    let mut rest = text.chars();
    if !query.chars().all(|c| rest.any(|t| t == c)) {
        return None;
    }
    let starts_word = text.char_indices().any(|(at, _)| {
        text[at..].starts_with(query) && !text[..at].ends_with(char::is_alphanumeric)
    });
    Some(match (starts_word, text.contains(query)) {
        (true, _) => 0,
        (false, true) => 1,
        (false, false) => 2,
    })
}

pub struct Palette {
    query: String,
    /// The entries that fit the query, the best first.
    found: Vec<&'static Entry>,
    selected: usize,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    rows: usize,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            query: String::new(),
            found: COMMANDS.iter().collect(),
            selected: 0,
            top: 0,
            rows: 1,
        }
    }
}

impl Palette {
    fn find(&mut self) {
        let query = self.query.to_lowercase();
        let ranked = COMMANDS.iter().filter_map(|e| Some((e.rank(&query)?, e)));
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        self.found = ranked.into_iter().map(|(_, entry)| entry).collect();
        (self.selected, self.top) = (0, 0);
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
                let selected = step(key, self.selected, self.rows, self.found.len());
                self.selected = selected.unwrap_or(self.selected);
            }
            Key::Enter => {
                if let Some(entry) = self.found.get(self.selected) {
                    return Choice::Use(entry.keys());
                }
            }
            Key::Escape | Key::Ctrl('P') => return Choice::Close,
            _ => {}
        }
        Choice::None
    }

    pub fn title(&self) -> String {
        let count = self.found.len();
        if self.query.is_empty() {
            format!("commands ({count})")
        } else {
            format!("commands: {} ({count})", self.query)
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
        let lines = self.found.iter().skip(self.top).take(rows).map(|entry| {
            let key = format!("{}{}", entry.key, entry.argument);
            let line = format!("{key:width$}  {}", entry.description);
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
            selections: if self.found.is_empty() {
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

    fn find(query: &str) -> Palette {
        let mut palette = Palette::default();
        for c in query.chars() {
            assert_eq!(palette.handle(Key::Char(c)), Choice::None);
        }
        palette
    }

    #[test]
    fn the_best_entries_come_first() {
        let keys = |query| -> Vec<_> { find(query).found.iter().map(|e| e.key).collect() };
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
        assert_eq!(palette.title(), "commands: tab (5)");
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
