//! The open documents and the answers to NRPC 1.1 editor requests.

use crate::{
    document::Document,
    editor::{Editor, Effect, Key, Register},
};
use nvide_ipc::schema::{EditorView, KeyCode, KeyRequest, OpenRequest, ViewRequest, ViewSize};
use std::path::Path;

#[derive(Default)]
pub struct Workspace {
    editor: Editor,
    register: Register,
    exit: bool,
}

impl Workspace {
    pub fn key(&mut self, request: &KeyRequest) -> EditorView {
        for key in keys(request) {
            match self.editor.handle(key, &mut self.register) {
                Effect::None => {}
                Effect::Open(path) => self.open_path(&path),
                Effect::Reload => self.reload(),
                Effect::Close => self.exit = true,
            }
        }
        self.answer(request.trace_id, request.size)
    }

    pub fn view(&mut self, request: &ViewRequest) -> EditorView {
        if request.close {
            if self.editor.document().is_dirty() {
                self.editor
                    .set_message("unsaved changes; use :w to save or :q! to discard");
            } else {
                self.exit = true;
            }
        }
        self.answer(request.trace_id, request.size)
    }

    pub fn open(&mut self, request: &OpenRequest) -> EditorView {
        self.open_path(request.path.as_ref());
        self.answer(request.trace_id, request.size)
    }

    fn answer(&mut self, trace_id: u64, size: ViewSize) -> EditorView {
        EditorView {
            trace_id,
            exit: self.exit,
            ..self.editor.view(size)
        }
    }

    fn open_path(&mut self, path: &Path) {
        if self.editor.document().is_dirty() {
            self.editor
                .set_message("unsaved changes; use :w to save or :e! to discard");
            return;
        }
        self.replace(path);
    }

    /// Discards changes and reads the file again.
    fn reload(&mut self) {
        match self.editor.document().path().map(Path::to_owned) {
            Some(path) => self.replace(&path),
            None => self.editor.set_message("no file to reload"),
        }
    }

    fn replace(&mut self, path: &Path) {
        match Document::open(path) {
            Ok(document) => self.editor = Editor::new(document),
            Err(error) => self.editor.set_message(error.to_string()),
        }
    }
}

fn keys(request: &KeyRequest) -> Vec<Key> {
    vec![match request.code {
        KeyCode::Text => {
            let key = if request.ctrl { Key::Ctrl } else { Key::Char };
            return request.text.chars().map(key).collect();
        }
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Escape => Key::Escape,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvide_buffer::Buffer;

    const SIZE: ViewSize = ViewSize {
        rows: 10,
        columns: 80,
    };

    fn press(workspace: &mut Workspace, code: KeyCode, text: &str) -> EditorView {
        workspace.key(&KeyRequest {
            trace_id: 1,
            size: SIZE,
            code,
            text: text.to_owned(),
            ctrl: false,
        })
    }

    fn command(workspace: &mut Workspace, line: &str) -> EditorView {
        press(workspace, KeyCode::Text, line);
        press(workspace, KeyCode::Enter, "")
    }

    #[test]
    fn a_file_is_edited_saved_reloaded_and_closed() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("nvide-workspace-{}.txt", std::process::id()));
        std::fs::write(&path, "one\n")?;
        let mut workspace = Workspace::default();
        let view = workspace.open(&OpenRequest {
            trace_id: 7,
            size: SIZE,
            path: path.display().to_string(),
        });
        assert_eq!((view.trace_id, view.dirty), (7, false));
        assert_eq!(view.lines, ["one", ""]);

        let view = press(&mut workspace, KeyCode::Text, "ix");
        assert!(view.dirty);
        press(&mut workspace, KeyCode::Escape, "");
        let close = ViewRequest {
            trace_id: 8,
            size: SIZE,
            close: true,
        };
        let view = workspace.view(&close);
        assert!(!view.exit && view.message.starts_with("unsaved changes"));
        let view = command(&mut workspace, ":e other");
        assert!(view.message.starts_with("unsaved changes"));

        std::fs::write(&path, "theirs\n")?;
        let view = command(&mut workspace, ":w");
        assert!(view.dirty && view.message.contains("changed on disk"));
        let view = command(&mut workspace, ":e!");
        assert_eq!((view.lines[0].as_str(), view.dirty), ("theirs", false));

        press(&mut workspace, KeyCode::Text, "x");
        let view = command(&mut workspace, ":wq");
        assert!(view.exit);
        assert_eq!(std::fs::read_to_string(&path)?, "heirs\n");
        assert_eq!(workspace.editor.document().buffer().text(), "heirs\n");
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn a_failed_open_keeps_the_current_document() {
        let mut workspace = Workspace::default();
        let view = command(&mut workspace, ":e .");
        assert!(view.message.contains("not a regular file"));
        assert_eq!(view.title, "Untitled");
        assert!(!view.exit);
    }
}
