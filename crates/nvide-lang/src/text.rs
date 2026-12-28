//! Positions and file names as language servers write them.

use nvide_ipc::schema::TextEdit;
use ropey::Rope;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A line and a character in it, both counted from zero.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

/// Reads an LSP position, whose columns count UTF-16 units. A column past the end of the line
/// means its end, as the protocol says. `None` when the line does not exist.
pub fn from_lsp(text: &Rope, value: &Value) -> Option<Position> {
    let line = usize::try_from(value["line"].as_u64()?).ok()?;
    let units = usize::try_from(value["character"].as_u64()?).ok()?;
    if line >= text.len_lines() {
        return None;
    }
    let content = text.line(line);
    let mut length = content.len_chars();
    while length > 0 && matches!(content.char(length - 1), '\n' | '\r') {
        length -= 1;
    }
    let units = units.min(content.char_to_utf16_cu(length));
    Some(Position {
        line,
        column: content.utf16_cu_to_char(units),
    })
}

/// Writes a character offset as an LSP position. `None` when it is outside the text.
pub fn to_lsp(text: &Rope, offset: usize) -> Option<Value> {
    let line = text.try_char_to_line(offset).ok()?;
    let start = text.line_to_char(line);
    let units = text.char_to_utf16_cu(offset) - text.char_to_utf16_cu(start);
    Some(json!({"line": line, "character": units}))
}

/// Servers end a line at a lone CR and NVide does not, so no position in such a text would agree.
pub fn has_lone_return(text: &str) -> bool {
    text.replace("\r\n", "\n").contains('\r')
}

/// Whether lines are indented with spaces, and by how many. Servers want to be told, and the file
/// itself knows best.
pub fn indentation(text: &Rope) -> (bool, usize) {
    let mut width = None;
    for line in text.lines() {
        let spaces = line.chars().take_while(|c| *c == ' ').count();
        match line.get_char(spaces) {
            Some('\t') if spaces == 0 => return (false, 4),
            // One space is no indentation but, for example, a comment's second line.
            Some(c) if spaces > 1 && !c.is_whitespace() => {
                width = Some(width.map_or(spaces, |width: usize| width.min(spaces)));
            }
            _ => {}
        }
    }
    (true, width.unwrap_or(4).min(8))
}

/// Applies edits in order and returns them as LSP content changes. `None`, with the text
/// unchanged, when an edit is outside the text.
pub fn apply(text: &mut Rope, edits: &[TextEdit]) -> Option<Vec<Value>> {
    let mut changed = text.clone();
    let mut changes = Vec::new();
    for edit in edits {
        let from = usize::try_from(edit.start).ok()?;
        let to = usize::try_from(edit.end).ok().filter(|to| from <= *to)?;
        let (start, end) = (to_lsp(&changed, from)?, to_lsp(&changed, to)?);
        changes.push(json!({"range": {"start": start, "end": end}, "text": edit.text}));
        changed.remove(from..to);
        changed.insert(from, &edit.text);
    }
    *text = changed;
    Some(changes)
}

/// The `file:` address of an absolute path. `None` when the path is not UTF-8.
pub fn to_uri(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let path = if cfg!(windows) {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        format!("/{}", path.replace('\\', "/"))
    } else {
        path.to_owned()
    };
    let mut uri = "file://".to_owned();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(uri)
}

/// The path of a `file:` address on this computer.
pub fn from_uri(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::new();
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(if byte == b'%' {
            let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
            u8::try_from(digit(rest.next())? * 16 + digit(rest.next())?).ok()?
        } else {
            byte
        });
    }
    let path = String::from_utf8(bytes).ok()?;
    if !cfg!(windows) {
        return Some(path.into());
    }
    // Servers write the drive as `c:` or `C:`.
    let mut path = path[1..].replace('/', "\\");
    if let Some(drive) = path.get_mut(..1) {
        drive.make_ascii_uppercase();
    }
    Some(path.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units_for_the_server_and_characters_here() {
        let text = Rope::from_str("a😀é\r\nb");
        for (offset, line, units, column) in
            [(0, 0, 0, 0), (2, 0, 3, 2), (3, 0, 4, 3), (6, 1, 1, 1)]
        {
            let lsp = json!({"line": line, "character": units});
            assert_eq!(to_lsp(&text, offset), Some(lsp.clone()));
            assert_eq!(from_lsp(&text, &lsp), Some(Position { line, column }));
        }
        let end = from_lsp(&text, &json!({"line": 0, "character": 99}));
        assert_eq!(end, Some(Position { line: 0, column: 3 }));
        assert_eq!(from_lsp(&text, &json!({"line": 2, "character": 0})), None);
        assert_eq!(from_lsp(&text, &json!({"line": -1, "character": 0})), None);
        assert_eq!(from_lsp(&text, &json!(null)), None);
        assert_eq!(to_lsp(&text, 7), None);
    }

    #[test]
    fn edits_apply_in_order_or_not_at_all() {
        let edit = |start, end, text: &str| TextEdit {
            start,
            end,
            text: text.to_owned(),
        };
        let mut text = Rope::from_str("😀b\nc");
        let changes = apply(&mut text, &[edit(1, 2, "xy"), edit(3, 4, "")]);
        assert_eq!(text, "😀xyc");
        assert_eq!(
            changes,
            Some(vec![
                json!({"range": {"start": {"line": 0, "character": 2},
                                 "end": {"line": 0, "character": 3}}, "text": "xy"}),
                json!({"range": {"start": {"line": 0, "character": 4},
                                 "end": {"line": 1, "character": 0}}, "text": ""}),
            ])
        );
        for bad in [edit(0, 9, ""), edit(2, 1, "")] {
            assert_eq!(apply(&mut text, &[edit(0, 1, ""), bad]), None);
            assert_eq!(text, "😀xyc");
        }
    }

    #[test]
    fn indentation_comes_from_the_text() {
        for (text, expected) in [
            ("", (true, 4)),
            ("a\n    b\n  c\n * d\n", (true, 2)),
            ("a\n    b\n", (true, 4)),
            ("a\n\tb\n  c", (false, 4)),
        ] {
            assert_eq!(indentation(&Rope::from_str(text)), expected, "{text:?}");
        }
    }

    #[test]
    fn paths_survive_as_addresses() {
        let path = if cfg!(windows) {
            r"C:\a b\é#%.rs"
        } else {
            "/a b/é#%.rs"
        };
        let uri = to_uri(Path::new(path)).unwrap_or_default();
        assert!(uri.ends_with("/a%20b/%C3%A9%23%25.rs"), "{uri}");
        assert_eq!(from_uri(&uri), Some(path.into()));
        for bad in ["http://x/a", "file://host/a", "file:///%4", "file:///%FF"] {
            assert_eq!(from_uri(bad), None, "{bad}");
        }
    }
}
