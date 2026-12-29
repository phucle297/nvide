//! The P1.1 modal action and key matrix over one document.

use crate::{
    completion::Accepted,
    config::Options,
    document::{Document, DocumentError},
    language::moved,
};
use nvide_buffer::{Buffer, BufferError, CursorSnapshot, Edit, EditBatch};
use nvide_ipc::schema::{ColoredSpan, Question, Span, Style, TextEdit};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    time::Instant,
};

pub use nvide_ipc::schema::Mode;

const MAX_COUNT: usize = 99_999;
/// Bounds a counted put, which could otherwise exhaust memory in one key press.
const MAX_PUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Work the owner of the documents must do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Effect {
    None,
    Open(PathBuf),
    Reload,
    Close {
        force: bool,
    },
    CloseAll {
        force: bool,
    },
    Save {
        /// `None` saves to the document's own path.
        path: Option<PathBuf>,
        force: bool,
        then_close: bool,
    },
    SaveAll,
    /// Load the configuration again.
    ReloadConfig,
    /// Show or hide the terminal.
    Terminal,
    /// Search the project, or show the last search again.
    SearchProject(Option<String>),
    /// Show or hide the changed files.
    Git,
    /// Commit what is staged with this message.
    Commit(String),
    Push,
    Pull,
    /// Show or hide what the language servers complain about.
    Problems,
    /// Let programs run in the project, or stop that.
    Trust(bool),
    /// Ask the language server about the symbol under the cursor.
    /// The text is the new name for `Rename`.
    Ask(Question, String),
    Split {
        vertical: bool,
        path: Option<PathBuf>,
    },
    /// Move this many tabs, wrapping around.
    Tab(isize),
}

/// The part of a document inside a window.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Visible {
    pub lines: Vec<String>,
    /// The primary cursor is first when it is visible.
    pub cursors: Vec<Span>,
    pub selections: Vec<Span>,
    pub styles: Vec<(Span, Style)>,
}

/// Character offsets. Only `head` matters outside the visual modes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Cursor {
    pub anchor: usize,
    pub head: usize,
    wanted_column: usize,
}

impl Cursor {
    fn at(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
            wanted_column: 0,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

/// Text taken by the last delete, change, or yank: one entry per cursor.
#[derive(Clone, Debug, Default)]
pub struct Register {
    texts: Vec<String>,
    linewise: bool,
}

/// Replaces `range`, leaving the cursor `caret` characters after its start.
struct Change {
    range: Range<usize>,
    text: String,
    caret: usize,
}

#[derive(Default)]
struct Pending {
    count: Option<usize>,
    operator: Option<(char, Option<usize>)>,
    g: bool,
    keys: String,
}

/// How edits map to undo nodes.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Group {
    /// Every key press is its own node.
    #[default]
    Closed,
    /// The next edit starts the node of an insert session.
    Starting,
    /// Edits extend the insert session's node.
    Open,
}

pub struct Editor {
    pub options: Options,
    document: Document,
    /// The first cursor is the primary one. Never empty after `new`.
    cursors: Vec<Cursor>,
    mode: Mode,
    pending: Pending,
    group: Group,
    command: String,
    search: String,
    message: String,
    /// The first visible line and display column.
    top: usize,
    left: usize,
    /// How many lines the window showed last, which is one page.
    rows: usize,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(Document::default())
    }
}

impl Editor {
    pub fn new(document: Document) -> Self {
        Self {
            options: Options::default(),
            document,
            cursors: vec![Cursor::default()],
            mode: Mode::Normal,
            pending: Pending::default(),
            group: Group::default(),
            command: String::new(),
            search: String::new(),
            message: String::new(),
            top: 0,
            left: 0,
            rows: 1,
        }
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn cursors(&self) -> &[Cursor] {
        &self.cursors
    }

    /// Runs `act` on a document that other windows may share. Cursors that no longer fit move first.
    pub fn with_document<T>(
        &mut self,
        document: &mut Document,
        act: impl FnOnce(&mut Self) -> T,
    ) -> T {
        std::mem::swap(&mut self.document, document);
        let len = self.len();
        for cursor in &mut self.cursors {
            cursor.anchor = cursor.anchor.min(len);
        }
        self.clamp_cursors();
        let result = act(self);
        std::mem::swap(&mut self.document, document);
        result
    }

    /// An editor for another window that starts at the same cursor and scroll position.
    pub fn same_place(&self) -> Self {
        Self {
            cursors: vec![self.cursors[0]],
            options: self.options,
            search: self.search.clone(),
            top: self.top,
            left: self.left,
            rows: self.rows,
            ..Self::default()
        }
    }

    /// An editor that starts at a remembered place. Offsets past the end move back to it.
    pub fn at(offset: usize, top: usize) -> Self {
        Self {
            cursors: vec![Cursor::at(offset)],
            top,
            ..Self::default()
        }
    }

    /// Moves to a place found elsewhere. The text may have changed since, so it is only close.
    pub fn go_to(&mut self, line: usize, column: usize) {
        // From any mode to normal mode with one cursor.
        self.handle(Key::Escape, &mut Register::default());
        let line = line.min(self.document.buffer().line_count() - 1);
        let (start, end) = (self.line_start(line), self.line_end(line));
        self.cursors = vec![Cursor::at((start + column).min(end))];
    }

    /// Applies changes from outside as one undo step. The last place comes first. The cursor stays
    /// with the text around it.
    pub fn replace(&mut self, changes: &[TextEdit]) -> Result<(), BufferError> {
        let before = self.cursors[0].head;
        let after = moved(before..before, changes).start;
        let mut edits = Vec::new();
        for change in changes {
            let (start, end) = (change.start as usize, change.end as usize);
            if start < end {
                edits.push(Edit::Delete { range: start..end });
            }
            if !change.text.is_empty() {
                edits.push(Edit::Insert {
                    at: start,
                    text: change.text.clone(),
                });
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        self.document.apply(EditBatch {
            edits,
            before: snapshot(before),
            after: snapshot(after),
        })?;
        self.cursors = vec![Cursor::at(after)];
        self.clamp_cursors();
        Ok(())
    }

    /// Inserts a suggestion as a part of the insert session.
    pub fn accept(&mut self, accepted: Accepted) {
        let Accepted {
            edit,
            others,
            typed,
        } = accepted;
        let (start, end) = (edit.start as usize, edit.end as usize);
        // The cursor goes to the first change.
        let mut changes = vec![Change {
            range: start..end + typed,
            caret: edit.text.chars().count(),
            text: edit.text,
        }];
        changes.extend(others.into_iter().map(|other| {
            let moved = if other.start >= edit.end { typed } else { 0 };
            Change {
                range: other.start as usize + moved..other.end as usize + moved,
                text: other.text,
                caret: 0,
            }
        }));
        self.change(changes);
        self.cursors.truncate(1);
    }

    /// The primary cursor's offset and the first visible line.
    pub fn place(&self) -> (usize, usize) {
        (self.cursors[0].head, self.top)
    }

    /// Whether the next key belongs to a command that has begun, so it cannot start a mapping.
    pub fn is_mid_command(&self) -> bool {
        self.pending.operator.is_some() || self.pending.g
    }

    /// Whether the keys so far, also a count, wait for more.
    pub fn is_begun(&self) -> bool {
        !self.pending.keys.is_empty()
    }

    /// The primary cursor's line and column in the document, from 1.
    pub fn position(&self) -> (usize, usize) {
        let head = self.cursors[0].head;
        let line = self.line_of(head);
        (line + 1, head - self.line_start(line) + 1)
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
    }

    /// The command line including its `:` or `/`, or empty outside command mode.
    pub fn command_line(&self) -> &str {
        &self.command
    }

    /// The selected characters of each cursor in a visual mode.
    pub fn selections(&self) -> Vec<Range<usize>> {
        match self.mode {
            Mode::Visual | Mode::VisualLine => {
                self.cursors.iter().map(|c| self.selected(c)).collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn handle(&mut self, key: Key, register: &mut Register) -> Effect {
        self.message.clear();
        match self.mode {
            Mode::Insert if key == Key::Ctrl(' ') => {
                if self.cursors.len() == 1 {
                    return Effect::Ask(Question::Complete, String::new());
                }
                self.message = "suggestions need a single cursor".to_owned();
            }
            Mode::Insert => self.insert_key(key),
            Mode::Command => return self.command_key(key),
            // Only a workspace is ever in the terminal mode.
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::Terminal => {
                return self.normal_key(key, register);
            }
        }
        Effect::None
    }

    // Presentation

    /// Scrolls to the primary cursor and describes what is visible. `styles` colors a byte range.
    pub fn view(
        &mut self,
        rows: usize,
        columns: usize,
        styles: impl FnOnce(Range<usize>) -> Vec<(Range<usize>, Style)>,
    ) -> Visible {
        let (rows, columns) = (rows.max(1), columns.max(1));
        self.rows = rows;
        let gutter = self.gutter(columns);
        let (numbered, digits) = (gutter > 0, gutter.saturating_sub(1));
        let columns = columns - gutter;
        let head = self.cursors[0].head;
        let line = self.line_of(head);
        let column = self.display_column(line, head);
        // A window that grew shows more lines above instead of empty rows below the end.
        let lowest_top = self.document.buffer().line_count().saturating_sub(rows);
        self.top = scroll(self.top, line, rows).min(lowest_top);
        self.left = scroll(self.left, column, columns);

        let last = self.document.buffer().line_count().min(self.top + rows);
        let lines = (self.top..last)
            .map(|line| {
                let text = self.slice(self.line_start(line)..self.line_end(line));
                let number = match numbered {
                    true if line <= self.last_line() => format!("{:digits$} ", line + 1),
                    true => " ".repeat(gutter),
                    false => String::new(),
                };
                let text = displayed(&text, self.options.tabstop);
                number
                    .chars()
                    .chain(text.skip(self.left).take(columns))
                    .collect()
            })
            .collect();
        let width = |at: usize| self.display_width(at);
        let mut cursors: Vec<Span> = self
            .cursors
            .iter()
            .filter_map(|cursor| {
                let line = self.line_of(cursor.head);
                let start = self.display_column(line, cursor.head);
                self.span(line, start..start + width(cursor.head), rows, columns)
            })
            .collect();
        let mut selections = Vec::new();
        for selection in self.selections() {
            if selection.is_empty() {
                continue;
            }
            let first = self.line_of(selection.start).max(self.top);
            let end = (self.line_of(selection.end - 1) + 1).min(last);
            for line in first..end {
                let from = selection.start.max(self.line_start(line));
                let to = selection.end.min(self.line_end(line)).max(from);
                let start = self.display_column(line, from);
                // A selected line break shows as one cell, so empty lines are visible.
                let line_break = usize::from(selection.end > self.line_end(line));
                let end = self.display_column(line, to) + line_break;
                selections.extend(self.span(line, start..end, rows, columns));
            }
        }
        let buffer = self.document.buffer();
        let byte = |at| buffer.char_to_byte(at).unwrap_or(0);
        let shown = byte(self.line_start(self.top))..byte(self.line_start(last));
        let mut colored: Vec<(Span, Style)> = Vec::new();
        for (bytes, style) in styles(shown) {
            let (Ok(start), Ok(end)) = (
                buffer.byte_to_char(bytes.start),
                buffer.byte_to_char(bytes.end),
            ) else {
                continue;
            };
            for line in self.line_of(start)..=self.line_of(end) {
                let from = start.max(self.line_start(line));
                let to = end.min(self.line_end(line));
                if from < to {
                    let columns_shown =
                        self.display_column(line, from)..self.display_column(line, to);
                    let span = self.span(line, columns_shown, rows, columns);
                    colored.extend(span.map(|span| (span, style)));
                }
            }
        }
        if numbered {
            let spans = cursors.iter_mut().chain(&mut selections);
            for span in spans.chain(colored.iter_mut().map(|(span, _)| span)) {
                span.start += gutter as u16;
                span.end += gutter as u16;
            }
            colored.extend((0..last - self.top).map(|row| {
                let number = Span {
                    row: row as u16,
                    start: 0,
                    end: gutter as u16,
                };
                (number, Style::Comment)
            }));
            colored.sort_by_key(|(span, _)| (span.row, span.start));
        }
        Visible {
            lines,
            cursors,
            selections,
            styles: colored,
        }
    }

    /// Colors the background of ranges in the window that `view` just described, and of the numbers
    /// of their lines. A range over several lines colors its first one.
    pub fn backgrounds(
        &self,
        rows: usize,
        columns: usize,
        ranges: impl Iterator<Item = (Range<usize>, u32)>,
    ) -> Vec<ColoredSpan> {
        let gutter = self.gutter(columns);
        let spans = ranges.flat_map(|(range, background)| {
            let start = range.start.min(self.len());
            let line = self.line_of(start);
            let last = self.line_end(line).max(start);
            let from = self.display_column(line, start);
            // An empty range still shows, for example a missing character at the end of a line.
            let to = self.display_column(line, range.end.clamp(start, last));
            let mut text = self.span(line, from..to.max(from + 1), rows, columns - gutter);
            if let Some(span) = &mut text {
                span.start += gutter as u16;
                span.end += gutter as u16;
            }
            let row = line.checked_sub(self.top).filter(|&row| row < rows);
            // The number shows a problem that is beside the window too.
            let number = row.filter(|_| gutter > 0).map(|row| Span {
                row: row as u16,
                start: 0,
                end: gutter as u16 - 1,
            });
            [number, text]
                .into_iter()
                .flatten()
                .map(move |span| ColoredSpan {
                    span,
                    foreground: 0,
                    background,
                })
        });
        spans.collect()
    }

    /// Line numbers give way when they would leave no room for text.
    fn gutter(&self, columns: usize) -> usize {
        let digits = (self.last_line() + 1).to_string().len();
        if self.options.number && digits + 1 < columns {
            digits + 1
        } else {
            0
        }
    }

    /// Clips display columns of a line to the window.
    fn span(&self, line: usize, range: Range<usize>, rows: usize, columns: usize) -> Option<Span> {
        let row = line.checked_sub(self.top).filter(|&row| row < rows)?;
        let start = range.start.max(self.left) - self.left;
        let end = range.end.min(self.left + columns).checked_sub(self.left)?;
        (start < end).then_some(Span {
            row: row as u16,
            start: start as u16,
            end: end as u16,
        })
    }

    fn display_column(&self, line: usize, at: usize) -> usize {
        let start = self.line_start(line);
        displayed(&self.slice(start..at.max(start)), self.options.tabstop).count()
    }

    fn display_width(&self, at: usize) -> usize {
        if self.char_at(at) != Some('\t') {
            return 1;
        }
        let width = self.options.tabstop;
        width - self.display_column(self.line_of(at), at) % width
    }

    // Geometry

    fn len(&self) -> usize {
        self.document.buffer().len_chars()
    }

    fn char_at(&self, at: usize) -> Option<char> {
        self.document.buffer().char_at(at)
    }

    fn line_of(&self, at: usize) -> usize {
        self.document
            .buffer()
            .char_to_line(at.min(self.len()))
            .unwrap_or(0)
    }

    fn line_start(&self, line: usize) -> usize {
        self.document
            .buffer()
            .line_to_char(line)
            .unwrap_or(self.len())
    }

    /// The end of a line before its line break.
    fn line_end(&self, line: usize) -> usize {
        let next = self.line_start(line + 1);
        if line + 1 >= self.document.buffer().line_count() {
            return next;
        }
        let end = next - 1;
        if end > self.line_start(line) && self.char_at(end - 1) == Some('\r') {
            end - 1
        } else {
            end
        }
    }

    /// The last line, not counting the empty one after a final line break.
    fn last_line(&self) -> usize {
        let last = self.document.buffer().line_count() - 1;
        if last > 0 && self.line_start(last) == self.len() {
            last - 1
        } else {
            last
        }
    }

    fn first_non_blank(&self, line: usize) -> usize {
        let end = self.line_end(line);
        let mut at = self.line_start(line);
        while at < end && self.char_at(at).is_some_and(char::is_whitespace) {
            at += 1;
        }
        at
    }

    /// Keeps a cursor on a character unless the mode allows it after the last one.
    fn clamp(&self, at: usize) -> usize {
        let line = self.line_of(at);
        let end = self.line_end(line);
        if self.mode == Mode::Insert {
            at.min(end)
        } else {
            at.min(end.saturating_sub(1)).max(self.line_start(line))
        }
    }

    fn selected(&self, cursor: &Cursor) -> Range<usize> {
        let (start, end) = (
            cursor.anchor.min(cursor.head),
            cursor.anchor.max(cursor.head),
        );
        if self.mode == Mode::VisualLine {
            self.line_start(self.line_of(start))..self.line_start(self.line_of(end) + 1)
        } else {
            start..(end + 1).min(self.len())
        }
    }

    pub(crate) fn slice(&self, range: Range<usize>) -> String {
        self.document.buffer().slice(range).unwrap_or_default()
    }

    // Motions

    fn motion(&self, key: Key, count: Option<usize>, cursor: &Cursor) -> Option<(usize, Kind)> {
        let at = cursor.head;
        let line = self.line_of(at);
        let times = count.unwrap_or(1);
        let vertical = |target: usize| {
            let start = self.line_start(target);
            let column = cursor.wanted_column.max(at - self.line_start(line));
            (
                start.saturating_add(column).min(self.line_end(target)),
                Kind::Linewise,
            )
        };
        Some(match key {
            Key::Char('h') | Key::Left => (
                at.saturating_sub(times).max(self.line_start(line)),
                Kind::Exclusive,
            ),
            Key::Char('l') | Key::Right => (
                at.saturating_add(times).min(self.line_end(line)),
                Kind::Exclusive,
            ),
            Key::Char('j') | Key::Down => {
                vertical(line.saturating_add(times).min(self.last_line().max(line)))
            }
            Key::Char('k') | Key::Up => vertical(line.saturating_sub(times)),
            Key::PageUp => vertical(line.saturating_sub(times.saturating_mul(self.rows))),
            Key::PageDown => {
                let target = line.saturating_add(times.saturating_mul(self.rows));
                vertical(target.min(self.last_line().max(line)))
            }
            Key::Char('w') => (self.repeat(at, times, Self::next_word), Kind::Exclusive),
            Key::Char('b') => (self.repeat(at, times, Self::previous_word), Kind::Exclusive),
            Key::Char('e') => (self.repeat(at, times, Self::word_end), Kind::Inclusive),
            Key::Char('0') | Key::Home => (self.line_start(line), Kind::Exclusive),
            Key::Char('^') => (self.first_non_blank(line), Kind::Exclusive),
            Key::Char('$') | Key::End => (
                self.line_end(line)
                    .saturating_sub(1)
                    .max(self.line_start(line)),
                Kind::Inclusive,
            ),
            Key::Char('G') => {
                let target = count.map_or(self.last_line(), |line| {
                    line.saturating_sub(1).min(self.last_line())
                });
                (self.first_non_blank(target), Kind::Linewise)
            }
            _ => return None,
        })
    }

    fn repeat(&self, mut at: usize, times: usize, step: fn(&Self, usize) -> usize) -> usize {
        for _ in 0..times {
            let next = step(self, at);
            if next == at {
                break;
            }
            at = next;
        }
        at
    }

    fn class(&self, at: usize) -> Class {
        match self.char_at(at) {
            Some(c) if c.is_whitespace() => Class::Blank,
            Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
            Some(_) => Class::Other,
            None => Class::Blank,
        }
    }

    fn is_empty_line(&self, at: usize) -> bool {
        let line = self.line_of(at);
        self.line_start(line) == at && self.line_end(line) == at
    }

    fn next_word(&self, from: usize) -> usize {
        let len = self.len();
        let class = self.class(from);
        let mut at = from;
        while class != Class::Blank && at < len && self.class(at) == class {
            at += 1;
        }
        while at < len && self.class(at) == Class::Blank && (at == from || !self.is_empty_line(at))
        {
            at += 1;
        }
        at
    }

    fn previous_word(&self, from: usize) -> usize {
        let mut at = from;
        while at > 0 && self.class(at - 1) == Class::Blank {
            at -= 1;
            if at < from && self.is_empty_line(at) {
                return at;
            }
        }
        if at > 0 {
            let class = self.class(at - 1);
            while at > 0 && self.class(at - 1) == class {
                at -= 1;
            }
        }
        at
    }

    fn word_end(&self, from: usize) -> usize {
        let len = self.len();
        let mut at = from + 1;
        while at < len && self.class(at) == Class::Blank {
            at += 1;
        }
        if at >= len {
            return from;
        }
        let class = self.class(at);
        while at + 1 < len && self.class(at + 1) == class {
            at += 1;
        }
        at
    }

    /// Moves every cursor. Returns false when `key` is not a motion.
    fn move_cursors(&mut self, key: Key, count: Option<usize>) -> bool {
        let mut moved = Vec::with_capacity(self.cursors.len());
        for cursor in &self.cursors {
            let Some((head, kind)) = self.motion(key, count, cursor) else {
                return false;
            };
            let head = self.clamp(head);
            let column = |at: usize| at - self.line_start(self.line_of(at));
            let wanted_column = match key {
                Key::Char('$') | Key::End => usize::MAX,
                Key::Char('G') => column(head),
                _ if kind == Kind::Linewise => cursor.wanted_column.max(column(cursor.head)),
                _ => column(head),
            };
            moved.push(Cursor {
                anchor: cursor.anchor,
                head,
                wanted_column,
            });
        }
        self.cursors = moved;
        self.merge_cursors();
        true
    }

    fn merge_cursors(&mut self) {
        let mut kept: Vec<Cursor> = Vec::with_capacity(self.cursors.len());
        for cursor in std::mem::take(&mut self.cursors) {
            if !kept.iter().any(|other| other.head == cursor.head) {
                kept.push(cursor);
            }
        }
        self.cursors = kept;
    }

    // Editing

    /// Applies one change per cursor as a single batch. Overlapping changes merge.
    fn change(&mut self, changes: Vec<Change>) {
        let primary = self.cursors[0].head;
        let mut order: Vec<usize> = (0..changes.len()).collect();
        order.sort_by_key(|&index| (changes[index].range.start, changes[index].range.end));
        let mut merged: Vec<Change> = Vec::with_capacity(changes.len());
        let mut owner = vec![0; changes.len()];
        let mut changes: Vec<Option<Change>> = changes.into_iter().map(Some).collect();
        for index in order {
            let Some(change) = changes[index].take() else {
                continue;
            };
            match merged.last_mut() {
                Some(last) if change.range.start < last.range.end || change.range == last.range => {
                    last.range.end = last.range.end.max(change.range.end);
                }
                _ => merged.push(change),
            }
            owner[index] = merged.len() - 1;
        }

        let mut carets = Vec::with_capacity(merged.len());
        let (mut added, mut removed) = (0, 0);
        for change in &merged {
            carets.push(change.range.start + added - removed + change.caret);
            added += change.text.chars().count();
            removed += change.range.len();
        }
        // Later edits go first, so earlier offsets stay valid.
        let mut edits = Vec::with_capacity(merged.len() * 2);
        for change in merged.into_iter().rev() {
            let at = change.range.start;
            if !change.range.is_empty() {
                edits.push(Edit::Delete {
                    range: change.range,
                });
            }
            if !change.text.is_empty() {
                edits.push(Edit::Insert {
                    at,
                    text: change.text,
                });
            }
        }
        let cursors: Vec<Cursor> = owner.iter().map(|&o| Cursor::at(carets[o])).collect();
        if edits.is_empty() {
            self.cursors = cursors;
            self.merge_cursors();
            return;
        }
        let batch = EditBatch {
            edits,
            before: snapshot(primary),
            after: snapshot(cursors[0].head),
        };
        let result = if self.group == Group::Open {
            self.document.amend(batch)
        } else {
            self.document.apply(batch)
        };
        match result {
            Ok(_) => {
                if self.group == Group::Starting {
                    self.group = Group::Open;
                }
                self.cursors = cursors;
                self.merge_cursors();
            }
            Err(error) => self.message = error.to_string(),
        }
    }

    fn change_each(&mut self, make: impl Fn(&Self, usize, &Cursor) -> Change) {
        let changes = self
            .cursors
            .iter()
            .enumerate()
            .map(|(index, cursor)| make(self, index, cursor))
            .collect();
        self.change(changes);
    }

    fn clamp_cursors(&mut self) {
        let heads: Vec<usize> = self.cursors.iter().map(|c| self.clamp(c.head)).collect();
        for (cursor, head) in self.cursors.iter_mut().zip(heads) {
            cursor.head = head;
        }
        for cursor in &mut self.cursors {
            if !matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                cursor.anchor = cursor.head;
            }
        }
        self.merge_cursors();
    }

    fn enter_insert(&mut self) {
        self.mode = Mode::Insert;
        self.group = Group::Starting;
    }

    fn insert_at(&mut self, place: impl Fn(&Self, usize) -> usize) {
        self.enter_insert();
        let heads: Vec<usize> = self.cursors.iter().map(|c| place(self, c.head)).collect();
        self.cursors = heads.into_iter().map(Cursor::at).collect();
        self.merge_cursors();
    }

    /// Deletes, changes, or yanks one range per cursor.
    fn operate(
        &mut self,
        operator: char,
        ranges: Vec<Range<usize>>,
        linewise: bool,
        register: &mut Register,
    ) {
        *register = Register {
            texts: ranges
                .iter()
                .map(|range| {
                    let mut text = self.slice(range.clone());
                    if linewise && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text
                })
                .collect(),
            linewise,
        };
        if self.mode != Mode::Normal {
            // Undo returns to the start of the selection.
            self.cursors = ranges.iter().map(|r| Cursor::at(r.start)).collect();
        }
        self.mode = Mode::Normal;
        match operator {
            'y' => {
                self.cursors = ranges.iter().map(|r| Cursor::at(r.start)).collect();
            }
            'c' => {
                self.enter_insert();
                let changes = ranges
                    .into_iter()
                    .map(|mut range| {
                        if linewise && range.end > range.start {
                            // A changed line keeps its line break.
                            range.end = self.line_end(self.line_of(range.end - 1)).max(range.start);
                        }
                        deletion(range)
                    })
                    .collect();
                self.change(changes);
            }
            _ => {
                let changes = ranges
                    .into_iter()
                    .map(|mut range| {
                        if linewise
                            && range.end == self.len()
                            && range.start > 0
                            && self.char_at(range.end - 1) != Some('\n')
                        {
                            // The last line has no break of its own, so take the one before it.
                            range.start = self.line_end(self.line_of(range.start - 1));
                        }
                        deletion(range)
                    })
                    .collect();
                self.change(changes);
                if linewise {
                    let last = self.last_line();
                    let heads: Vec<usize> = self
                        .cursors
                        .iter()
                        .map(|c| self.first_non_blank(self.line_of(c.head).min(last)))
                        .collect();
                    self.cursors = heads.into_iter().map(Cursor::at).collect();
                }
            }
        }
        self.clamp_cursors();
    }

    fn lines_from(&self, at: usize, count: usize) -> Range<usize> {
        let line = self.line_of(at);
        let last = line
            .saturating_add(count - 1)
            .min(self.last_line().max(line));
        self.line_start(line)..self.line_start(last + 1)
    }

    fn operator_range(
        &self,
        operator: char,
        key: Key,
        count: Option<usize>,
        cursor: &Cursor,
    ) -> Option<(Range<usize>, bool)> {
        let at = cursor.head;
        // `cw` leaves the blanks after the word, as `ce` does.
        let on_word = self.class(at) != Class::Blank;
        if operator == 'c' && key == Key::Char('w') && on_word {
            // From the last character of a word, `ce` alone would reach into the next one.
            let mut end = at;
            for step in 0..count.unwrap_or(1) {
                let same = self.class(end + 1) == self.class(end);
                if step > 0 || same {
                    end = self.word_end(end);
                }
            }
            return Some((at..end + 1, false));
        }
        let (target, kind) = self.motion(key, count, cursor)?;
        Some(match kind {
            Kind::Linewise => {
                let (first, last) = (self.line_of(at), self.line_of(target));
                let (first, last) = (first.min(last), first.max(last));
                (self.line_start(first)..self.line_start(last + 1), true)
            }
            Kind::Inclusive => {
                let end = (at.max(target) + 1).min(self.len());
                // `$` on an empty line has nothing to include.
                let end = if self.is_empty_line(at) && target == at {
                    at
                } else {
                    end
                };
                (at.min(target)..end, false)
            }
            Kind::Exclusive => {
                let target = if key == Key::Char('w') {
                    self.stop_at_line_end(at, target)
                } else {
                    target
                };
                (at.min(target)..at.max(target), false)
            }
        })
    }

    /// `dw` on the last word of a line does not join the next line.
    fn stop_at_line_end(&self, at: usize, target: usize) -> usize {
        let mut blank = target;
        while blank > at && self.class(blank - 1) == Class::Blank {
            blank -= 1;
        }
        let end = self.line_end(self.line_of(blank.saturating_sub(1).max(at)));
        if self.line_of(target) > self.line_of(end) {
            end.max(at)
        } else {
            target
        }
    }

    // Normal and visual modes

    fn normal_key(&mut self, key: Key, register: &mut Register) -> Effect {
        if key == Key::Escape {
            self.pending = Pending::default();
            if self.mode == Mode::Normal {
                self.cursors.truncate(1);
            }
            self.mode = Mode::Normal;
            self.clamp_cursors();
            return Effect::None;
        }
        if let Key::Char(c) = key {
            self.pending.keys.push(c);
            if let Some(digit) = c.to_digit(10) {
                if !self.pending.g && (digit != 0 || self.pending.count.is_some()) {
                    let count = self.pending.count.unwrap_or(0) * 10 + digit as usize;
                    self.pending.count = Some(count.min(MAX_COUNT));
                    return Effect::None;
                }
            }
            if c == 'g' && !self.pending.g {
                self.pending.g = true;
                return Effect::None;
            }
        }
        let mut pending = std::mem::take(&mut self.pending);
        let mut key = key;
        if pending.g {
            if let (Key::Char('t' | 'T'), None) = (key, pending.operator) {
                return Effect::Tab(if key == Key::Char('t') { 1 } else { -1 });
            }
            if let (Key::Char(key @ ('d' | 'r')), None, Mode::Normal) =
                (key, pending.operator, self.mode)
            {
                let question = match key {
                    'd' => Question::Definition,
                    _ => Question::References,
                };
                return Effect::Ask(question, String::new());
            }
            if key != Key::Char('g') {
                self.unsupported(&pending.keys, key);
                return Effect::None;
            }
            // `gg` is `G` with a default of the first line.
            key = Key::Char('G');
            if pending.count.is_none() {
                pending.count = pending.operator.and_then(|(_, count)| count).or(Some(1));
                pending.operator = pending.operator.map(|(operator, _)| (operator, None));
            }
        }
        let outer = pending.operator.and_then(|(_, count)| count);
        let count = match (outer, pending.count) {
            (None, None) => None,
            (a, b) => Some((a.unwrap_or(1) * b.unwrap_or(1)).min(MAX_COUNT)),
        };

        if let Some((operator, _)) = pending.operator {
            self.finish_operator(operator, key, count, &pending.keys, register);
            return Effect::None;
        }
        if self.search_motion(key, count) || self.move_cursors(key, count) {
            return Effect::None;
        }
        if self.mode == Mode::Normal {
            if key == Key::Char('K') {
                return Effect::Ask(Question::Hover, String::new());
            }
            self.normal_action(key, count, pending, register);
        } else {
            self.visual_action(key, &pending.keys, register);
        }
        Effect::None
    }

    fn finish_operator(
        &mut self,
        operator: char,
        key: Key,
        count: Option<usize>,
        keys: &str,
        register: &mut Register,
    ) {
        let ranges: Option<Vec<_>> = if key == Key::Char(operator) {
            Some(
                self.cursors
                    .iter()
                    .map(|c| (self.lines_from(c.head, count.unwrap_or(1)), true))
                    .collect(),
            )
        } else if let Key::Char('n' | 'N') = key {
            self.cursors
                .iter()
                .map(|c| {
                    let target = self.find_repeated(c.head, count, key == Key::Char('n'))?;
                    Some((c.head.min(target)..c.head.max(target), false))
                })
                .collect()
        } else {
            self.cursors
                .iter()
                .map(|c| self.operator_range(operator, key, count, c))
                .collect()
        };
        match ranges {
            Some(ranges) => {
                let linewise = ranges.iter().any(|(_, linewise)| *linewise);
                let ranges = ranges.into_iter().map(|(range, _)| range).collect();
                self.operate(operator, ranges, linewise, register);
            }
            None => self.unsupported(keys, key),
        }
    }

    fn normal_action(
        &mut self,
        key: Key,
        count: Option<usize>,
        pending: Pending,
        register: &mut Register,
    ) {
        let times = count.unwrap_or(1);
        match key {
            Key::Char(operator @ ('d' | 'c' | 'y')) => {
                self.pending = Pending {
                    operator: Some((operator, count)),
                    keys: pending.keys,
                    ..Pending::default()
                };
            }
            Key::Char('i') => self.insert_at(|_, at| at),
            Key::Char('a') => {
                self.insert_at(|editor, at| (at + 1).min(editor.line_end(editor.line_of(at))))
            }
            Key::Char('I') => {
                self.insert_at(|editor, at| editor.first_non_blank(editor.line_of(at)))
            }
            Key::Char('A') => self.insert_at(|editor, at| editor.line_end(editor.line_of(at))),
            Key::Char(open @ ('o' | 'O')) => {
                self.enter_insert();
                let line_break = self.line_break();
                self.change_each(|editor, _, cursor| {
                    let line = editor.line_of(cursor.head);
                    let (at, caret) = if open == 'o' {
                        (editor.line_end(line), line_break.len())
                    } else {
                        (editor.line_start(line), 0)
                    };
                    Change {
                        range: at..at,
                        text: line_break.to_owned(),
                        caret,
                    }
                });
            }
            Key::Char('v') => self.start_visual(Mode::Visual),
            Key::Char('V') => self.start_visual(Mode::VisualLine),
            Key::Char('x') | Key::Delete => {
                let ranges = self.to_line_end(Some(times));
                if ranges.iter().any(|range| !range.is_empty()) {
                    self.operate('d', ranges, false, register);
                }
            }
            Key::Char('D') => {
                let ranges = self.to_line_end(None);
                self.operate('d', ranges, false, register);
            }
            Key::Char('C') => {
                let ranges = self.to_line_end(None);
                self.operate('c', ranges, false, register);
            }
            Key::Char(put @ ('p' | 'P')) => self.put(put == 'p', times, register),
            Key::Char('u') => self.history(times, Document::undo),
            Key::Ctrl('r') => self.history(times, Document::redo),
            Key::Ctrl('n') => self.select_word(),
            Key::Char(prefix @ (':' | '/')) => {
                self.mode = Mode::Command;
                self.command = prefix.to_string();
            }
            _ => self.unsupported(&pending.keys, key),
        }
    }

    fn visual_action(&mut self, key: Key, keys: &str, register: &mut Register) {
        let linewise = self.mode == Mode::VisualLine;
        match key {
            Key::Char(operator @ ('d' | 'x' | 'c' | 'y')) => {
                let ranges = self.selections();
                self.operate(operator, ranges, linewise, register);
            }
            Key::Delete => {
                let ranges = self.selections();
                self.operate('d', ranges, linewise, register);
            }
            Key::Char('v') if linewise => self.mode = Mode::Visual,
            Key::Char('V') if !linewise => self.mode = Mode::VisualLine,
            Key::Char('v' | 'V') => {
                self.mode = Mode::Normal;
                self.clamp_cursors();
            }
            Key::Ctrl('n') => self.add_next_match(),
            _ => self.unsupported(keys, key),
        }
    }

    fn start_visual(&mut self, mode: Mode) {
        self.mode = mode;
        for cursor in &mut self.cursors {
            cursor.anchor = cursor.head;
        }
    }

    fn to_line_end(&self, count: Option<usize>) -> Vec<Range<usize>> {
        self.cursors
            .iter()
            .map(|cursor| {
                let at = cursor.head;
                let end = self.line_end(self.line_of(at)).max(at);
                at..count.map_or(end, |count| at.saturating_add(count).min(end))
            })
            .collect()
    }

    fn put(&mut self, after: bool, times: usize, register: &Register) {
        if register.texts.is_empty() {
            self.message = "nothing to put".to_owned();
            return;
        }
        let bytes: usize = register.texts.iter().map(String::len).sum();
        if bytes
            .saturating_mul(times)
            .saturating_mul(self.cursors.len())
            > MAX_PUT_BYTES
        {
            self.message = "too much text to put".to_owned();
            return;
        }
        let separator = if register.linewise { "" } else { "\n" };
        let joined = register.texts.join(separator);
        let one_each = register.texts.len() == self.cursors.len();
        let line_break = self.line_break();
        self.change_each(|editor, index, cursor| {
            let text = if one_each {
                &register.texts[index]
            } else {
                &joined
            };
            let mut text = text.repeat(times);
            if !register.linewise {
                let at = if after {
                    (cursor.head + 1).min(editor.line_end(editor.line_of(cursor.head)))
                } else {
                    cursor.head
                };
                let caret = text.chars().count().saturating_sub(1);
                return Change {
                    range: at..at,
                    text,
                    caret,
                };
            }
            let line = editor.line_of(cursor.head);
            let at = editor.line_start(if after { line + 1 } else { line });
            let mut caret = 0;
            if after && at == editor.len() && editor.line_end(line) == at {
                // The last line has no break, so put one before the text instead of after it.
                text.truncate(text.trim_end_matches(['\r', '\n']).len());
                text.insert_str(0, line_break);
                caret = line_break.len();
            }
            let blanks = text
                .chars()
                .skip(caret)
                .take_while(|c| matches!(c, ' ' | '\t'));
            caret += blanks.count();
            Change {
                range: at..at,
                text,
                caret,
            }
        });
        self.clamp_cursors();
    }

    fn history(
        &mut self,
        times: usize,
        step: fn(&mut Document) -> Result<nvide_buffer::EditOutcome, BufferError>,
    ) {
        for _ in 0..times {
            match step(&mut self.document) {
                Ok(outcome) => self.cursors = vec![Cursor::at(outcome.cursor.head)],
                Err(error) => {
                    self.message = error.to_string();
                    break;
                }
            }
        }
        self.clamp_cursors();
    }

    fn unsupported(&mut self, keys: &str, key: Key) {
        self.message = match key {
            Key::Char(_) => format!("Unsupported: {keys}"),
            Key::Ctrl(c) => format!("Unsupported: {keys}Ctrl-{}", c.to_ascii_uppercase()),
            _ => format!("Unsupported: {keys}{key:?}"),
        };
    }

    // Insert mode

    /// The line break this document already uses.
    fn line_break(&self) -> &'static str {
        let first = self.line_end(0);
        if self.char_at(first) == Some('\r') {
            "\r\n"
        } else {
            "\n"
        }
    }

    fn insert_text(&mut self, text: impl Fn(&Self, usize) -> String) {
        self.change_each(|editor, _, cursor| {
            let text = text(editor, cursor.head);
            Change {
                range: cursor.head..cursor.head,
                caret: text.chars().count(),
                text,
            }
        });
    }

    fn insert_key(&mut self, key: Key) {
        match key {
            Key::Char(c) => self.insert_text(|_, _| c.to_string()),
            Key::Enter => {
                let line_break = self.line_break();
                self.insert_text(|_, _| line_break.to_owned());
            }
            Key::Tab => self.insert_text(|editor, at| {
                if !editor.options.expandtab {
                    return "\t".to_owned();
                }
                let width = editor.options.tabstop;
                " ".repeat(width - editor.display_column(editor.line_of(at), at) % width)
            }),
            Key::Backspace => self.change_each(|editor, _, cursor| {
                let at = cursor.head;
                let line = editor.line_of(at);
                let start = if at > 0 && editor.line_start(line) == at {
                    editor.line_end(line - 1)
                } else {
                    at.saturating_sub(1)
                };
                deletion(start..at)
            }),
            Key::Delete => self.change_each(|editor, _, cursor| {
                let at = cursor.head;
                let line = editor.line_of(at);
                let end = if editor.line_end(line) == at {
                    editor.line_start(line + 1)
                } else {
                    at + 1
                };
                deletion(at..end)
            }),
            Key::Escape => {
                let heads: Vec<usize> = self
                    .cursors
                    .iter()
                    .map(|c| {
                        c.head
                            .saturating_sub(1)
                            .max(self.line_start(self.line_of(c.head)))
                    })
                    .collect();
                self.mode = Mode::Normal;
                self.group = Group::Closed;
                self.cursors = heads.into_iter().map(Cursor::at).collect();
                self.clamp_cursors();
            }
            Key::End => {
                self.group = Group::Starting;
                let heads: Vec<usize> = self
                    .cursors
                    .iter()
                    .map(|c| self.line_end(self.line_of(c.head)))
                    .collect();
                self.cursors = heads.into_iter().map(Cursor::at).collect();
                self.merge_cursors();
            }
            Key::Left
            | Key::Right
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::PageUp
            | Key::PageDown => {
                self.group = Group::Starting;
                self.move_cursors(key, None);
            }
            Key::Ctrl(_) => self.unsupported("", key),
        }
    }

    // Search and multiple cursors

    fn matches(&self, pattern: &str, ignore_case: bool) -> Vec<usize> {
        let text = self.document.buffer().text();
        find_all(&text, pattern, ignore_case)
    }

    /// The match after or before `at`, wrapping around the buffer.
    fn find_repeated(&self, at: usize, count: Option<usize>, forward: bool) -> Option<usize> {
        let ignore_case = !self.search.chars().any(char::is_uppercase);
        let found = self.matches(&self.search, ignore_case);
        if found.is_empty() {
            return None;
        }
        let steps = count.unwrap_or(1) - 1;
        let total = found.len();
        Some(if forward {
            let first = found.partition_point(|&start| start <= at) % total;
            found[(first + steps) % total]
        } else {
            let before = found.partition_point(|&start| start < at);
            let first = (before + total - 1) % total;
            found[(first + total - steps % total) % total]
        })
    }

    fn search_motion(&mut self, key: Key, count: Option<usize>) -> bool {
        let forward = match key {
            Key::Char('n') => true,
            Key::Char('N') => false,
            _ => return false,
        };
        self.go_to_match(count, forward);
        true
    }

    fn go_to_match(&mut self, count: Option<usize>, forward: bool) {
        let targets: Option<Vec<usize>> = self
            .cursors
            .iter()
            .map(|c| self.find_repeated(c.head, count, forward))
            .collect();
        match targets {
            Some(targets) => {
                for (cursor, head) in self.cursors.iter_mut().zip(targets) {
                    cursor.head = head;
                    cursor.wanted_column = 0;
                }
                self.clamp_cursors();
            }
            None if self.search.is_empty() => self.message = "no previous search".to_owned(),
            None => self.message = format!("not found: {}", self.search),
        }
    }

    fn select_word(&mut self) {
        let at = self.cursors[0].head;
        if self.class(at) != Class::Word {
            self.message = "no word under the cursor".to_owned();
            return;
        }
        let (mut start, mut end) = (at, at);
        while start > 0 && self.class(start - 1) == Class::Word {
            start -= 1;
        }
        while self.class(end + 1) == Class::Word {
            end += 1;
        }
        self.mode = Mode::Visual;
        self.cursors = vec![Cursor {
            anchor: start,
            head: end,
            wanted_column: 0,
        }];
    }

    fn add_next_match(&mut self) {
        let Some(last) = self.cursors.last().map(|c| self.selected(c)) else {
            return;
        };
        let found = self.matches(&self.slice(last.clone()), false);
        let taken: Vec<usize> = self.cursors.iter().map(|c| c.anchor.min(c.head)).collect();
        let after = found.partition_point(|&start| start <= last.start);
        let next = found[after..]
            .iter()
            .chain(&found[..after])
            .find(|start| !taken.contains(start));
        match next {
            Some(&start) => self.cursors.push(Cursor {
                anchor: start,
                head: start + last.len() - 1,
                wanted_column: 0,
            }),
            None => self.message = "no more matches".to_owned(),
        }
    }

    // Command line

    fn command_key(&mut self, key: Key) -> Effect {
        match key {
            Key::Char(c) => self.command.push(c),
            Key::Backspace => {
                self.command.pop();
                if self.command.is_empty() {
                    self.mode = Mode::Normal;
                }
            }
            Key::Escape => {
                self.command.clear();
                self.mode = Mode::Normal;
            }
            Key::Enter => {
                self.mode = Mode::Normal;
                let line = std::mem::take(&mut self.command);
                if let Some(pattern) = line.strip_prefix('/') {
                    if !pattern.is_empty() {
                        self.search = pattern.to_owned();
                    }
                    self.go_to_match(None, true);
                } else {
                    return self.run_command(line[1..].trim());
                }
            }
            _ => {}
        }
        Effect::None
    }

    /// Runs a P1.1 command line, written without its `:`.
    pub fn run_command(&mut self, line: &str) -> Effect {
        let (name, argument) = match line.split_once(char::is_whitespace) {
            Some((name, argument)) => (name, argument.trim()),
            None => (line, ""),
        };
        match (name, argument) {
            ("", _) => {}
            ("w" | "w!", _) => {
                return Effect::Save {
                    path: (!argument.is_empty()).then(|| PathBuf::from(argument)),
                    force: name.ends_with('!'),
                    then_close: false,
                };
            }
            ("wq", "") => {
                return Effect::Save {
                    path: None,
                    force: false,
                    then_close: true,
                };
            }
            ("q" | "q!", "") => {
                return Effect::Close {
                    force: name.ends_with('!'),
                };
            }
            ("qa" | "qa!", "") => {
                return Effect::CloseAll {
                    force: name.ends_with('!'),
                };
            }
            ("wa", "") => return Effect::SaveAll,
            ("reload", "") => return Effect::ReloadConfig,
            ("term", "") => return Effect::Terminal,
            ("rename", name) if !name.is_empty() => {
                return Effect::Ask(Question::Rename, name.to_owned());
            }
            ("rename", _) => self.message = "use :rename name".to_owned(),
            ("format", "") => return Effect::Ask(Question::Format, String::new()),
            ("git", "") => return Effect::Git,
            ("push", "") => return Effect::Push,
            ("pull", "") => return Effect::Pull,
            ("commit", "") => self.message = "use :commit message".to_owned(),
            ("commit", message) => return Effect::Commit(message.to_owned()),
            ("problems", "") => return Effect::Problems,
            ("trust", "") => return Effect::Trust(true),
            ("trust", "off") => return Effect::Trust(false),
            ("grep", text) => {
                return Effect::SearchProject((!text.is_empty()).then(|| text.to_owned()));
            }
            ("sp" | "vs", path) => {
                return Effect::Split {
                    vertical: name == "vs",
                    path: (!path.is_empty()).then(|| PathBuf::from(path)),
                };
            }
            ("e!", "") => return Effect::Reload,
            ("e", path) if !path.is_empty() => return Effect::Open(PathBuf::from(path)),
            _ => {
                let (range, substitution) = match line.strip_prefix('%') {
                    Some(rest) => (0..self.len(), rest),
                    None => (self.lines_from(self.cursors[0].head, 1), line),
                };
                match parse_substitution(substitution) {
                    Some((old, new, global)) => self.substitute(range, &old, &new, global),
                    None => self.message = format!("Unsupported: :{line}"),
                }
            }
        }
        Effect::None
    }

    pub fn save(
        &mut self,
        path: Option<&Path>,
        force: bool,
        until: Instant,
    ) -> Result<(), DocumentError> {
        match path {
            Some(path) => self.document.save_as(path, force, until),
            None => self.document.save(force, until),
        }
    }

    fn substitute(&mut self, range: Range<usize>, old: &str, new: &str, global: bool) {
        let mut last_line = None;
        let width = old.chars().count();
        let changes: Vec<Change> = find_all(&self.slice(range.clone()), old, false)
            .into_iter()
            .map(|start| start + range.start)
            .filter(|&start| {
                let line = self.line_of(start);
                global || last_line.replace(line) != Some(line)
            })
            .map(|start| Change {
                range: start..start + width,
                text: new.to_owned(),
                caret: 0,
            })
            .collect();
        if changes.is_empty() {
            self.message = format!("not found: {old}");
            return;
        }
        let count = changes.len();
        self.change(changes);
        self.cursors.truncate(1);
        self.clamp_cursors();
        self.message = format!("{count} replaced");
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Class {
    Blank,
    Word,
    Other,
}

/// The characters shown for a line: tabs become spaces and control characters stay visible.
pub(crate) fn displayed(text: &str, tab_width: usize) -> impl Iterator<Item = char> + '_ {
    let mut column = 0;
    text.chars().flat_map(move |c| {
        let (c, count) = match c {
            '\t' => (' ', tab_width - column % tab_width),
            c if c.is_control() => ('\u{fffd}', 1),
            c => (c, 1),
        };
        column += count;
        std::iter::repeat_n(c, count)
    })
}

/// Moves a scroll offset by the least that shows `target`.
pub(crate) fn scroll(offset: usize, target: usize, visible: usize) -> usize {
    offset.clamp((target + 1).saturating_sub(visible), target)
}

fn snapshot(offset: usize) -> CursorSnapshot {
    CursorSnapshot {
        anchor: offset,
        head: offset,
    }
}

fn deletion(range: Range<usize>) -> Change {
    Change {
        range,
        text: String::new(),
        caret: 0,
    }
}

/// Character offsets of every non-overlapping match.
fn find_all(text: &str, pattern: &str, ignore_case: bool) -> Vec<usize> {
    let fold = |c: char| -> char {
        if ignore_case {
            c.to_lowercase().next().unwrap_or(c)
        } else {
            c
        }
    };
    let text: Vec<char> = text.chars().map(fold).collect();
    let pattern: Vec<char> = pattern.chars().map(fold).collect();
    let mut found = Vec::new();
    let mut at = 0;
    while !pattern.is_empty() && at + pattern.len() <= text.len() {
        if text[at..].starts_with(&pattern) {
            found.push(at);
            at += pattern.len();
        } else {
            at += 1;
        }
    }
    found
}

/// Parses `s/old/new/[g]`, where `\/` is a literal slash.
fn parse_substitution(line: &str) -> Option<(String, String, bool)> {
    let mut parts = vec![String::new()];
    let mut chars = line.strip_prefix("s/")?.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'/') => {
                chars.next();
                parts.last_mut()?.push('/');
            }
            '/' => parts.push(String::new()),
            c => parts.last_mut()?.push(c),
        }
    }
    let mut parts = parts.into_iter();
    let (old, new) = (parts.next()?, parts.next()?);
    let flags = parts.next().unwrap_or_default();
    if old.is_empty() || parts.next().is_some() || !matches!(flags.as_str(), "" | "g") {
        return None;
    }
    Some((old, new, flags == "g"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `<Esc>`, `<CR>`, `<BS>`, `<Del>`, `<Tab>`, arrows, `<C-x>`, and `<lt>`; anything else types itself.
    fn keys(text: &str) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            if let Some((name, tail)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
                keys.push(match name {
                    "Esc" => Key::Escape,
                    "CR" => Key::Enter,
                    "BS" => Key::Backspace,
                    "Del" => Key::Delete,
                    "Tab" => Key::Tab,
                    "Left" => Key::Left,
                    "Up" => Key::Up,
                    "End" => Key::End,
                    "C-r" => Key::Ctrl('r'),
                    "C-n" => Key::Ctrl('n'),
                    _ => Key::Char('<'),
                });
                rest = tail;
            } else {
                keys.push(Key::Char(c));
                rest = &rest[c.len_utf8()..];
            }
        }
        keys
    }

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::new(Document::default());
        editor.enter_insert();
        editor.insert_text(|_, _| text.to_owned());
        editor.mode = Mode::Normal;
        editor.group = Group::Closed;
        editor.cursors = vec![Cursor::default()];
        editor
    }

    fn run(text: &str, input: &str) -> (Editor, Effect) {
        let mut editor = editor(text);
        let mut register = Register::default();
        let mut effect = Effect::None;
        for key in keys(input) {
            effect = editor.handle(key, &mut register);
            assert!(!editor.cursors.is_empty(), "{input}");
            for cursor in &editor.cursors {
                assert!(cursor.head <= editor.len(), "{input}");
            }
        }
        (editor, effect)
    }

    /// Checks the text and the primary cursor, which `|` marks in `expected`.
    fn check(text: &str, input: &str, expected: &str) {
        let (editor, _) = run(text, input);
        let mut actual = editor.document.buffer().text();
        let at = actual
            .char_indices()
            .nth(editor.cursors[0].head)
            .map_or(actual.len(), |(at, _)| at);
        actual.insert(at, '|');
        assert_eq!(actual, expected, "keys {input:?} on {text:?}");
    }

    #[test]
    fn motions() {
        for (text, input, expected) in [
            ("abc\nd", "lll", "ab|c\nd"),
            ("abc\nd", "llh", "a|bc\nd"),
            ("abcd\nx\nabcd", "llljj", "abcd\nx\nabc|d"),
            ("abcd\nx\nabcd", "$jk", "abc|d\nx\nabcd"),
            ("a\nb\n", "jjj", "a\n|b\n"),
            ("foo.bar baz", "w", "foo|.bar baz"),
            ("foo.bar baz", "3w", "foo.bar |baz"),
            ("foo\n\nbar", "w", "foo\n|\nbar"),
            ("foo\n\nbar", "ww", "foo\n\n|bar"),
            ("foo bar", "$b", "foo |bar"),
            ("foo bar", "$bb", "|foo bar"),
            ("foo bar", "ee", "foo ba|r"),
            ("  foo", "$^", "  |foo"),
            ("  foo", "$0", "|  foo"),
            ("a\n  b\nc\n", "2G", "a\n  |b\nc\n"),
            ("a\nb\nc\n", "G", "a\nb\n|c\n"),
            ("a\nb\nc\n", "Ggg", "|a\nb\nc\n"),
            ("a\nb\nc\n", "2gg", "a\n|b\nc\n"),
            ("aβc", "ll", "aβ|c"),
            ("", "jklhwbeG$", "|"),
        ] {
            check(text, input, expected);
        }
    }

    #[test]
    fn operators_counts_and_put() {
        for (text, input, expected) in [
            ("abc", "x", "|bc"),
            ("abc", "5x", "|"),
            ("a b c d e f g h", "2d3w", "|g h"),
            ("foo\nbar", "dw", "|\nbar"),
            ("foo bar", "wdw", "foo| "),
            ("foo bar baz", "de", "| bar baz"),
            ("foo bar", "cwx<Esc>", "|x bar"),
            ("a bc", "cwx<Esc>", "|x bc"),
            ("a b c", "c2wx<Esc>", "|x c"),
            ("foo bar", "wd0", "|bar"),
            ("foo bar", "wd$", "foo| "),
            ("foo bar", "wD", "foo| "),
            ("foo bar", "wCx<Esc>", "foo |x"),
            ("\nb", "d$", "|\nb"),
            ("a\nb\nc", "dd", "|b\nc"),
            ("a\nb\nc", "jdj", "|a"),
            ("a\nb\nc", "Gdd", "a\n|b"),
            ("a\nb\n", "jdd", "|a\n"),
            ("a", "dd", "|"),
            ("a\nb\nc", "jdgg", "|c"),
            ("a\nb\nc", "2dd", "|c"),
            ("  a\nb", "ccx<Esc>", "|x\nb"),
            ("a\r\nb", "ccx<Esc>", "|x\r\nb"),
            ("a\nb", "ddp", "b\n|a"),
            ("a\nb\n", "ddp", "b\n|a\n"),
            ("a\nb", "yyP", "|a\na\nb"),
            ("a\nb", "yy2p", "a\n|a\na\nb"),
            ("ab", "xp", "b|a"),
            ("ab", "ylp", "a|ab"),
            ("ab", "yl3P", "aa|aab"),
            ("ab", "p", "|ab"),
        ] {
            check(text, input, expected);
        }
    }

    #[test]
    fn insert_mode() {
        for (text, input, expected) in [
            ("bc", "ia<Esc>", "|abc"),
            ("ac", "ab<Esc>", "a|bc"),
            ("  a", "$Ib<Esc>", "  |ba"),
            ("a\nb", "Ax<Esc>", "a|x\nb"),
            ("a\nb", "ox<Esc>", "a\n|x\nb"),
            ("a\r\nb", "ox<Esc>", "a\r\n|x\r\nb"),
            ("a\nb", "jOx<Esc>", "a\n|x\nb"),
            ("ab", "a<CR><Esc>", "a\n|b"),
            ("a\nb", "ji<BS><Esc>", "|ab"),
            ("a\r\nb", "ji<BS><Esc>", "|ab"),
            ("a\r\nb", "a<Del><Esc>", "|ab"),
            ("ab", "a<Tab>", "a   |b"),
            ("ab", "i<End>c", "abc|"),
            ("", "i<BS><Del>a", "a|"),
        ] {
            check(text, input, expected);
        }
    }

    #[test]
    fn visual_modes() {
        for (text, input, expected) in [
            ("abcd", "lvld", "a|d"),
            ("abcd", "$vhx", "a|b"),
            ("abcd", "vlcx<Esc>", "|xcd"),
            ("abcd", "vly$p", "abcda|b"),
            ("a\nb\nc", "Vjd", "|c"),
            ("a\nb\nc", "jVcx<Esc>", "a\n|x\nc"),
            ("a\nb", "Vyp", "a\n|a\nb"),
            ("ab", "vVd", "|"),
            ("abc", "vl<Esc>x", "a|c"),
        ] {
            check(text, input, expected);
        }
        assert_eq!(run("ab", "vv").0.mode(), Mode::Normal);
        assert_eq!(run("abc", "vl").0.selections().first(), Some(&(0..2)));
    }

    #[test]
    fn one_insert_session_is_one_undo_node() {
        for (input, expected) in [
            ("ixyz<BS><CR><Esc>u", "|ab"),
            ("ox<CR>y<Esc>u", "|ab"),
            ("cwxyz<Esc>u", "|ab"),
            ("ix<Esc>iy<Esc>u", "|xab"),
            ("ix<Left>y<Esc>u", "|xab"),
            ("ixy<Esc>u<C-r>", "xy|ab"),
            ("xx2u", "|ab"),
        ] {
            check("ab", input, expected);
        }
    }

    #[test]
    fn many_cursors_edit_in_one_undo_node() {
        let text = "foo bar foo\nfoo";
        check(text, "<C-n><C-n><C-n>cx<Esc>", "|x bar x\nx");
        check(text, "<C-n><C-n><C-n>cxy<BS><Esc>u", "|foo bar foo\nfoo");
        check(text, "<C-n><C-n>d", "| bar \nfoo");
        check(text, "<C-n><C-n>y<Esc>P", "foo\nfo|ofoo bar foo\nfoo");
        // Escape first leaves visual mode, then drops the extra cursors.
        let (editor, _) = run(text, "<C-n><C-n><Esc>");
        assert_eq!(editor.cursors().len(), 2);
        assert_eq!(run(text, "<C-n><C-n><Esc><Esc>").0.cursors().len(), 1);
        // Cursors that meet become one, so the edit is not applied twice.
        check("a a", "<C-n><C-n><Esc>0x", "| a");
        let (editor, _) = run("aa", "<C-n><C-n>");
        assert_eq!(editor.message(), "no more matches");
    }

    #[test]
    fn search_and_replace() {
        for (text, input, expected) in [
            ("ab x AB x ab", "/ab<CR>", "ab x |AB x ab"),
            ("ab x AB x ab", "/ab<CR>nn", "|ab x AB x ab"),
            ("ab x AB x ab", "/AB<CR>n", "ab x |AB x ab"),
            ("ab x ab x ab", "/ab<CR>N", "|ab x ab x ab"),
            ("ab x ab x ab", "/ab<CR>N2N", "ab x |ab x ab"),
            ("aa\naa", ":s/a/b/<CR>", "|ba\naa"),
            ("aa\naa", ":s/a/b/g<CR>", "|bb\naa"),
            ("aa\naa", ":%s/a/b/<CR>", "|ba\nba"),
            ("aa\naa", ":%s/a/bc/g<CR>u", "|aa\naa"),
            ("a/b", ":s/\\//-/<CR>", "a|-b"),
        ] {
            check(text, input, expected);
        }
        assert_eq!(run("a", "/zz<CR>").0.message(), "not found: zz");
        assert_eq!(run("a", ":s/z/y/<CR>").0.message(), "not found: z");
    }

    #[test]
    fn problems_color_the_text_and_the_line_number() {
        let (mut editor, _) = run("ab\n0123456789", "j$");
        let ranges = || [(1..2, 7), (3..5, 8), (12..13, 9)].into_iter();
        let shown = |editor: &Editor, rows, columns| -> Vec<_> {
            let colored = editor.backgrounds(rows, columns, ranges());
            let span = |c: ColoredSpan| (c.span.row, c.span.start, c.span.end, c.background);
            colored.into_iter().map(span).collect()
        };
        editor.view(2, 20, |_| Vec::new());
        assert_eq!(
            shown(&editor, 2, 20),
            [(0, 1, 2, 7), (1, 0, 2, 8), (1, 9, 10, 9)]
        );
        editor.options.number = true;
        editor.view(2, 20, |_| Vec::new());
        let numbers = [(0, 0, 1, 7), (0, 3, 4, 7), (1, 0, 1, 8), (1, 2, 4, 8)];
        assert_eq!(shown(&editor, 2, 20)[..4], numbers);
        // The text of the first two is left of the window, and the first line is above it.
        editor.view(1, 6, |_| Vec::new());
        assert_eq!(
            shown(&editor, 1, 6),
            [(0, 0, 1, 8), (0, 0, 1, 9), (0, 5, 6, 9)]
        );
    }

    #[test]
    fn views_scroll_clip_and_expand_tabs() {
        let span = |row, start, end| Span { row, start, end };
        let (mut editor, _) = run("a\tb\r\nc\u{1}\nd", "$");
        let view = editor.view(2, 10, |_| Vec::new());
        assert_eq!(view.lines, ["a   b", "c\u{fffd}"]);
        assert_eq!(view.cursors, [span(0, 4, 5)]);
        assert_eq!(editor.position(), (1, 3));

        let (mut editor, _) = run("a\nb\nc\nd", "G");
        assert_eq!(editor.view(2, 10, |_| Vec::new()).lines, ["c", "d"]);
        editor.handle(Key::Char('k'), &mut Register::default());
        assert_eq!(
            editor.view(2, 10, |_| Vec::new()).lines,
            ["c", "d"],
            "no needless scroll"
        );

        let (mut editor, _) = run("0123456789", "$");
        let view = editor.view(1, 4, |_| Vec::new());
        assert_eq!(
            (view.lines, view.cursors),
            (vec!["6789".to_owned()], vec![span(0, 3, 4)])
        );

        let (mut editor, _) = run("ab\n\ncd", "lvjj");
        let view = editor.view(9, 9, |_| Vec::new());
        assert_eq!(
            view.selections,
            [span(0, 1, 3), span(1, 0, 1), span(2, 0, 2)]
        );
        let (mut editor, _) = run("aβ\tcd\nef", "");
        let view = editor.view(2, 4, |bytes| {
            assert_eq!(bytes, 0..9);
            vec![(1..5, Style::Type), (5..9, Style::Comment)]
        });
        assert_eq!(
            view.styles,
            [
                (span(0, 1, 4), Style::Type),
                (span(1, 0, 2), Style::Comment)
            ],
            "styles cross tabs and line breaks and stop at the edge"
        );
        editor.handle(Key::PageDown, &mut Register::default());
        assert_eq!(editor.position().0, 2);
        editor.handle(Key::PageUp, &mut Register::default());
        assert_eq!(editor.position(), (1, 1));
        editor.view(1, 5, |_| Vec::new());
        assert_eq!(editor.top, 0);
        editor.handle(Key::Char('G'), &mut Register::default());
        editor.view(1, 5, |_| Vec::new());
        let grown = editor.view(2, 5, |_| Vec::new());
        assert_eq!(grown.lines.len(), 2);
        editor.handle(Key::PageUp, &mut Register::default());
        // Line numbers move everything right, and options set the tab width.
        editor.options.number = true;
        editor.options.tabstop = 8;
        let view = editor.view(3, 12, |_| vec![(1..3, Style::Type)]);
        assert_eq!(view.lines, ["1 aβ      cd", "2 ef"]);
        assert_eq!(view.cursors, [span(0, 2, 3)]);
        assert_eq!(
            view.styles,
            [
                (span(0, 0, 2), Style::Comment),
                (span(0, 3, 4), Style::Type),
                (span(1, 0, 2), Style::Comment)
            ]
        );
        editor.options.expandtab = false;
        editor.handle(Key::Char('i'), &mut Register::default());
        editor.handle(Key::Tab, &mut Register::default());
        assert!(editor.document().buffer().text().starts_with("\ta"));
        let narrow = editor.view(3, 2, |_| Vec::new());
        assert_eq!(narrow.lines[0], " a", "no room for line numbers");
        // Nothing to show still yields a cursor cell and never panics.
        let view = Editor::default().view(0, 0, |_| Vec::new());
        assert_eq!((view.lines.len(), view.cursors), (1, vec![span(0, 0, 1)]));
    }

    #[test]
    fn commands_and_unsupported_keys() {
        assert_eq!(run("a", ":q<CR>").1, Effect::Close { force: false });
        assert_eq!(run("a", ":q!<CR>").1, Effect::Close { force: true });
        assert_eq!(run("a", "gT").1, Effect::Tab(-1));
        assert_eq!(run("a", "dgt").0.message(), "Unsupported: dgt");
        let split = Effect::Split {
            vertical: true,
            path: Some("b".into()),
        };
        assert_eq!(run("a", ":vs b<CR>").1, split);
        let save = |path: Option<&str>, force, then_close| Effect::Save {
            path: path.map(PathBuf::from),
            force,
            then_close,
        };
        assert_eq!(run("a", ":wq<CR>").1, save(None, false, true));
        assert_eq!(run("a", ":w! b<CR>").1, save(Some("b"), true, false));
        assert_eq!(run("a", ":e a b<CR>").1, Effect::Open("a b".into()));
        assert_eq!(run("a", ":e!<CR>").1, Effect::Reload);
        for (input, message) in [
            ("~", "Unsupported: ~"),
            ("d~", "Unsupported: d~"),
            ("2gx", "Unsupported: 2gx"),
            (":nope<CR>", "Unsupported: :nope"),
        ] {
            assert_eq!(run("a", input).0.message(), message);
        }
        check("ab", "d~x", "|b");
        let (editor, _) = run(&"a".repeat(1024), "yy99999p");
        assert_eq!(editor.message(), "too much text to put");
        assert_eq!(run("a", ":<BS>").0.mode(), Mode::Normal);
    }
}
