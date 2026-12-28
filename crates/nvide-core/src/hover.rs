//! Text to read once, such as what a language server knows about a symbol, below the editor until
//! the next key.

use crate::editor::displayed;

pub struct Hover {
    pub title: &'static str,
    text: String,
    top: usize,
    /// The rows last shown, which is how far a page key moves.
    rows: usize,
}

impl Hover {
    pub fn new(title: &'static str, text: String) -> Self {
        Self {
            title,
            text,
            top: 0,
            rows: 1,
        }
    }

    pub fn page(&mut self, down: bool) {
        self.top = if down {
            self.top + self.rows
        } else {
            self.top.saturating_sub(self.rows)
        };
    }

    /// The visible lines. Long ones are wrapped, because there is no key to scroll sideways.
    pub fn view(&mut self, rows: usize, columns: usize) -> Vec<String> {
        self.rows = rows.max(1);
        let mut lines = Vec::new();
        for line in self.text.lines() {
            let line: Vec<char> = displayed(line, 4).collect();
            if line.is_empty() {
                lines.push(String::new());
            }
            lines.extend(line.chunks(columns.max(1)).map(String::from_iter));
        }
        self.top = self.top.min(lines.len().saturating_sub(self.rows));
        lines.into_iter().skip(self.top).take(rows).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_wrap_and_pages_stop_at_the_ends() {
        let mut hover = Hover::new("", "abcde\n\n\tx".to_owned());
        assert_eq!(hover.view(9, 3), ["abc", "de", "", "   ", " x"]);
        assert_eq!(hover.view(2, 3), ["abc", "de"]);
        hover.page(true);
        assert_eq!(hover.view(2, 3), ["", "   "]);
        hover.page(true);
        assert_eq!(hover.view(2, 3), ["   ", " x"]);
        hover.page(false);
        hover.page(false);
        assert_eq!(hover.view(2, 3), ["abc", "de"]);
        assert!(hover.view(0, 0).is_empty());
    }
}
