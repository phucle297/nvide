//! The suggestions of a language server for the text before the cursor, listed below the editor.

use crate::editor::{displayed, scroll, Key, Visible};
use nvide_ipc::schema::{Completion, Span, TextEdit};
use std::ops::Range;

/// What a key press does while suggestions are shown.
#[derive(Debug, Eq, PartialEq)]
pub enum Choice {
    /// Another one is selected.
    Moved,
    Accept(Accepted),
    /// The key is for the editor.
    Pass,
}

/// All places are in the text as it was before the last `typed` characters.
#[derive(Debug, Eq, PartialEq)]
pub struct Accepted {
    pub edit: TextEdit,
    pub others: Vec<TextEdit>,
    pub typed: usize,
}

pub struct Completions {
    items: Vec<Completion>,
    /// More typing can bring items that are not here.
    pub incomplete: bool,
    /// The cursor when the server was asked, and now.
    asked_at: usize,
    head: usize,
    /// The items that fit the typed text, the best first.
    shown: Vec<usize>,
    selected: usize,
    top: usize,
}

impl Completions {
    /// `None` when nothing fits. `slice` reads the text of the document.
    pub fn new(
        items: Vec<Completion>,
        incomplete: bool,
        head: usize,
        slice: impl Fn(Range<usize>) -> String,
    ) -> Option<Self> {
        let new = Self {
            items,
            incomplete,
            asked_at: head,
            head,
            shown: Vec::new(),
            selected: 0,
            top: 0,
        };
        new.typed(head, slice)
    }

    /// Keeps what fits after the cursor moved to `head` by typing. `None` when nothing does.
    pub fn typed(mut self, head: usize, slice: impl Fn(Range<usize>) -> String) -> Option<Self> {
        if head < self.asked_at {
            return None;
        }
        let mut last: Option<(usize, String)> = None;
        let mut ranked = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let start = usize::try_from(item.edit.start).ok()?;
            let text = match last.take() {
                Some((at, text)) if at == start => text,
                _ => slice(start..head),
            };
            ranked.extend(item.rank(&text).map(|rank| (rank, index)));
            last = Some((start, text));
        }
        ranked.sort_unstable();
        self.shown = ranked.into_iter().map(|(_, index)| index).collect();
        self.head = head;
        (self.selected, self.top) = (0, 0);
        (!self.shown.is_empty()).then_some(self)
    }

    /// The cursor that the suggestions are for.
    pub fn head(&self) -> usize {
        self.head
    }

    pub fn handle(&mut self, key: Key) -> Choice {
        let count = self.shown.len();
        match key {
            Key::Down | Key::Ctrl('n') => self.selected = (self.selected + 1) % count.max(1),
            Key::Up | Key::Ctrl('p') => {
                self.selected = self.selected.checked_sub(1).unwrap_or(count - 1);
            }
            Key::Enter | Key::Tab => {
                let item = self.shown.get(self.selected).map(|&at| &self.items[at]);
                return item.map_or(Choice::Pass, |item| {
                    Choice::Accept(Accepted {
                        edit: item.edit.clone(),
                        others: item.others.clone(),
                        typed: self.head - self.asked_at,
                    })
                });
            }
            _ => return Choice::Pass,
        }
        Choice::Moved
    }

    pub fn title(&self) -> String {
        format!("suggestions ({})", self.shown.len())
    }

    pub fn view(&mut self, rows: usize, columns: usize) -> Visible {
        if rows == 0 {
            return Visible::default();
        }
        self.top = scroll(self.top, self.selected, rows);
        let lines = self.shown.iter().skip(self.top).take(rows).map(|&at| {
            let item = &self.items[at];
            let line = format!("{}  {}", item.label, item.detail);
            displayed(line.trim_end(), 4).take(columns).collect()
        });
        let cell = |value| u16::try_from(value).unwrap_or(u16::MAX);
        Visible {
            lines: lines.collect(),
            selections: vec![Span {
                row: cell(self.selected - self.top),
                start: 0,
                end: cell(columns),
            }],
            ..Visible::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> Completion {
        Completion {
            label: name.to_owned(),
            detail: String::new(),
            filter: name.to_owned(),
            edit: TextEdit {
                start: 1,
                end: 2,
                text: name.to_owned(),
            },
            others: Vec::new(),
        }
    }

    #[test]
    fn typing_narrows_the_list_and_keys_choose() -> Result<(), &'static str> {
        let slice = |text: &'static str| {
            move |range: Range<usize>| text.chars().skip(range.start).take(range.len()).collect()
        };
        let items = vec![item("append"), item("Add"), item("add_one"), item("b")];
        let list = Completions::new(items, false, 2, slice("(a")).ok_or("three fit")?;
        let mut list = list.typed(3, slice("(ad")).ok_or("three fit")?;
        assert_eq!(list.title(), "suggestions (3)");
        // The exact case first, then any case, then letters with others between them.
        assert_eq!(list.view(9, 9).lines, ["add_one", "Add", "append"]);
        assert_eq!(list.handle(Key::Up), Choice::Moved);
        let visible = list.view(1, 3);
        assert_eq!(
            (visible.lines, visible.selections[0].row),
            (vec!["app".to_owned()], 0)
        );
        assert_eq!(list.handle(Key::Down), Choice::Moved);
        assert_eq!(list.handle(Key::Char('x')), Choice::Pass);
        let expected = Accepted {
            edit: item("add_one").edit,
            others: Vec::new(),
            typed: 1,
        };
        assert_eq!(list.handle(Key::Tab), Choice::Accept(expected));
        assert!(list.view(0, 0).lines.is_empty());
        // Deleting more than was typed ends it, and so does text that nothing fits.
        let list = list.typed(4, slice("(add")).ok_or("two fit")?;
        assert_eq!(list.title(), "suggestions (2)");
        assert!(list.typed(1, slice("(")).is_none());
        let items = vec![item("b")];
        assert!(Completions::new(items, false, 2, slice("(a")).is_none());
        Ok(())
    }
}
