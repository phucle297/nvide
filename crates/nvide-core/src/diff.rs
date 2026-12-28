//! The changes inside one file, shown in place of the list of changed files (ADR-0032).

use crate::{
    editor::{displayed, scroll, Key, Visible},
    places::step,
};
use nvide_ipc::schema::{ColoredSpan, DiffLine, Hunk, LineKind, Span};

const ADDED_COLOR: u32 = 0xff22_4a30;
const REMOVED_COLOR: u32 = 0xff5a_2730;

enum Row {
    /// The start of a hunk, by its number.
    Hunk(usize),
    /// A line of a hunk, by the number of both.
    Line(usize, usize),
}

pub struct Diff {
    pub path: String,
    /// The index compared with the last commit, and not the disk with the index.
    pub staged: bool,
    /// `None` until the host answers.
    hunks: Option<Vec<Hunk>>,
    rows: Vec<Row>,
    selected: usize,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    visible: usize,
}

impl Diff {
    pub fn new(path: String, staged: bool) -> Self {
        Self {
            path,
            staged,
            hunks: None,
            rows: Vec::new(),
            selected: 0,
            top: 0,
            visible: 1,
        }
    }

    pub fn set(&mut self, hunks: Vec<Hunk>) {
        self.rows.clear();
        for (at, hunk) in hunks.iter().enumerate() {
            self.rows.push(Row::Hunk(at));
            let lines = 0..hunk.lines.len();
            self.rows.extend(lines.map(|line| Row::Line(at, line)));
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.hunks = Some(hunks);
    }

    /// Returns whether the key moved the selection.
    pub fn handle(&mut self, key: Key) -> bool {
        let next = step(key, self.selected, self.visible, self.rows.len());
        self.selected = next.unwrap_or(self.selected);
        next.is_some()
    }

    /// The line of the new text at the selection, counted from zero.
    pub fn line(&self) -> usize {
        let Some(hunks) = &self.hunks else {
            return 0;
        };
        let (at, before) = match self.rows.get(self.selected) {
            Some(Row::Hunk(at)) => (*at, 0),
            Some(Row::Line(at, line)) => (*at, *line),
            None => return 0,
        };
        let is_new = |line: &&DiffLine| line.kind != LineKind::Removed;
        let lines = &hunks[at].lines;
        let start = (hunks[at].new_start as usize).saturating_sub(1);
        start + lines[..before].iter().filter(is_new).count()
    }

    /// The hunk or the line at the selection as a change of the index, and whether that is
    /// everything the diff has. `None` when there is no change.
    pub fn chosen(&self) -> Option<(Hunk, bool)> {
        let hunks = self.hunks.as_ref()?;
        let (at, line) = match *self.rows.get(self.selected)? {
            Row::Hunk(at) => (at, None),
            Row::Line(at, line) if hunks[at].lines[line].kind == LineKind::Context => (at, None),
            Row::Line(at, line) => (at, Some(line)),
        };
        let is_chosen = |index| line.is_none_or(|line| line == index);
        let hunk = &hunks[at];
        // A change that is left out is still, or already, in the index.
        let kept = if self.staged {
            LineKind::Added
        } else {
            LineKind::Removed
        };
        let mut all = hunks.len() == 1;
        let mut lines = Vec::new();
        for (index, line) in hunk.lines.iter().enumerate() {
            if line.kind == LineKind::Context || is_chosen(index) {
                lines.push(line.clone());
                continue;
            }
            all = false;
            if line.kind == kept {
                lines.push(DiffLine {
                    kind: LineKind::Context,
                    ..line.clone()
                });
            }
        }
        let hunk = Hunk { lines, ..*hunk };
        let changes = hunk.lines.iter().any(|line| line.kind != LineKind::Context);
        changes.then_some((hunk, all))
    }

    pub fn title(&self) -> String {
        let side = if self.staged { "staged" } else { "not staged" };
        let count = match &self.hunks {
            None => "reading".to_owned(),
            Some(hunks) if hunks.is_empty() => "no changes".to_owned(),
            Some(hunks) if hunks.len() == 1 => "1 hunk".to_owned(),
            Some(hunks) => format!("{} hunks", hunks.len()),
        };
        format!("{}, {side} ({count})", self.path)
    }

    pub fn view(
        &mut self,
        rows: usize,
        columns: usize,
        focused: bool,
    ) -> (Visible, Vec<ColoredSpan>) {
        let (mut visible, mut colors) = (Visible::default(), Vec::new());
        let Some(hunks) = self.hunks.as_ref().filter(|_| rows > 0) else {
            return (visible, colors);
        };
        self.visible = rows;
        self.top = scroll(self.top, self.selected, rows);
        let cell = |value| u16::try_from(value).unwrap_or(u16::MAX);
        for (at, row) in self.rows.iter().skip(self.top).take(rows).enumerate() {
            let (line, background) = match row {
                Row::Hunk(hunk) => (format!("line {}", hunks[*hunk].new_start), 0),
                Row::Line(hunk, line) => {
                    let line = &hunks[*hunk].lines[*line];
                    let (sign, background) = match line.kind {
                        LineKind::Context => (' ', 0),
                        LineKind::Removed => ('-', REMOVED_COLOR),
                        LineKind::Added => ('+', ADDED_COLOR),
                    };
                    let text = line.text.trim_end_matches('\r');
                    let end = if line.unended { " (no line end)" } else { "" };
                    (format!("{sign}{text}{end}"), background)
                }
            };
            let span = Span {
                row: cell(at),
                start: 0,
                end: cell(columns),
            };
            if background != 0 {
                colors.push(ColoredSpan {
                    span,
                    foreground: 0,
                    background,
                });
            }
            if focused && self.top + at == self.selected {
                visible.selections.push(span);
            }
            let line = displayed(&line, 4).take(columns).collect();
            visible.lines.push(line);
        }
        (visible, colors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_knows_its_line_in_the_file() {
        let line = |kind, text: &str| DiffLine {
            kind,
            text: text.to_owned(),
            unended: false,
        };
        let mut diff = Diff::new("a".to_owned(), false);
        assert_eq!(diff.title(), "a, not staged (reading)");
        assert!(diff.view(9, 9, true).0.lines.is_empty());
        diff.set(vec![Hunk {
            old_start: 5,
            new_start: 6,
            lines: vec![
                line(LineKind::Context, "one"),
                line(LineKind::Removed, "two\r"),
                line(LineKind::Added, "\t2"),
                line(LineKind::Context, "three"),
            ],
        }]);
        assert_eq!(diff.title(), "a, not staged (1 hunk)");
        let (visible, colors) = diff.view(9, 6, true);
        assert_eq!(visible.lines, ["line 6", " one", "-two", "+   2", " three"]);
        assert_eq!(colors.len(), 2);
        assert_eq!(colors[1].span.row, 3);
        let mut lines = vec![diff.line()];
        while diff.selected < 4 {
            assert!(diff.handle(Key::Down));
            lines.push(diff.line());
        }
        assert_eq!(lines, [5, 5, 6, 6, 7]);
        // The other change stays as the index has it: the old lines before staging, and the new
        // ones after it.
        let mut chosen = |staged, row| {
            (diff.staged, diff.selected) = (staged, row);
            let (hunk, all) = diff.chosen()?;
            let sign = |line: &DiffLine| match line.kind {
                LineKind::Context => ' ',
                LineKind::Removed => '-',
                LineKind::Added => '+',
            };
            Some((hunk.lines.iter().map(sign).collect::<String>(), all))
        };
        for (staged, row, lines, all) in [
            (false, 0, " -+ ", true),
            (false, 1, " -+ ", true),
            (false, 2, " - ", false),
            (false, 3, "  + ", false),
            (true, 2, " -  ", false),
            (true, 3, " + ", false),
        ] {
            assert_eq!(chosen(staged, row), Some((lines.to_owned(), all)));
        }
        diff.staged = false;
        // A shorter answer keeps the selection inside.
        diff.set(Vec::new());
        assert_eq!((diff.selected, diff.line()), (0, 0));
        assert_eq!(diff.chosen(), None);
        assert_eq!(diff.title(), "a, not staged (no changes)");
    }
}
