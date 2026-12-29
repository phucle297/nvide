//! NRPC 1.2 messages between the core and the language host.

use crate::{
    editor::{length, text},
    nrpc_capnp::{self, language_command, language_event},
    SchemaError,
};
use capnp::{message::ReaderOptions, serialize};
use std::io::Cursor;

pub use nrpc_capnp::{Question, ServerState, Severity};

/// One replacement, in characters of the text that the edits before it left.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    pub start: u64,
    pub end: u64,
    pub text: String,
}

/// What the host must know about document `document`, whose text is then `version`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageCommand {
    pub document: u64,
    pub version: u64,
    pub action: LanguageAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LanguageAction {
    Open {
        path: String,
        text: String,
    },
    Change(Vec<TextEdit>),
    /// The text was written to the disk.
    Save,
    Close,
    /// Asks about the symbol at a character of the text.
    Ask {
        id: u64,
        question: Question,
        offset: u64,
        /// The new name when the question is `Rename`.
        text: String,
    },
    /// Nobody waits for the answer to this question any more.
    Cancel(u64),
}

/// A line and a character of a file, counted from zero.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Place {
    pub path: String,
    pub line: u64,
    pub column: u64,
    /// The line itself.
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    /// Characters of the text that the list was made for.
    pub start: u64,
    pub end: u64,
    /// Where `start` is, counted from zero.
    pub line: u64,
    pub column: u64,
    pub severity: Severity,
    pub message: String,
}

/// Changes of one file that belong together.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEdit {
    pub path: String,
    /// The version of the open document, or 0 for the file on the disk.
    pub version: u64,
    /// Characters of the text before the edits.
    pub length: u64,
    /// The last place comes first, so no edit moves another one.
    pub edits: Vec<TextEdit>,
}

/// One suggestion for the text before the cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Completion {
    pub label: String,
    pub detail: String,
    /// What the typed text is compared with.
    pub filter: String,
    /// Replaces the typed text.
    pub edit: TextEdit,
    /// Changes elsewhere, the last place first.
    pub others: Vec<TextEdit>,
}

impl Completion {
    /// How well the item fits the typed text; less is better. `None` when its letters do not
    /// appear in order after the same first one.
    pub fn rank(&self, typed: &str) -> Option<u8> {
        if self.filter.starts_with(typed) {
            return Some(0);
        }
        let lower = |text: &str| {
            text.chars()
                .flat_map(char::to_lowercase)
                .collect::<Vec<_>>()
        };
        let (filter, typed) = (lower(&self.filter), lower(typed));
        if filter.starts_with(&typed) {
            return Some(1);
        }
        let mut rest = filter.iter();
        let fits = filter.first() == typed.first() && typed.iter().all(|c| rest.any(|f| f == c));
        fits.then_some(2)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LanguageEvent {
    /// Replaces every earlier diagnostic of the file.
    Diagnostics {
        path: String,
        /// The version of the open document, or 0 for the file on the disk. An empty list with 0
        /// also takes back what a server that ended said about an open document.
        version: u64,
        list: Vec<Diagnostic>,
    },
    Server {
        name: String,
        state: ServerState,
        reason: String,
    },
    Places {
        id: u64,
        places: Vec<Place>,
    },
    Text {
        id: u64,
        text: String,
    },
    /// All of these changes or none.
    Edits {
        id: u64,
        files: Vec<FileEdit>,
    },
    Completions {
        id: u64,
        /// More typing can bring items that are not here.
        incomplete: bool,
        items: Vec<Completion>,
    },
    /// There is no answer to the question.
    Failure {
        id: u64,
        reason: String,
    },
}

type EditList = nrpc_capnp::text_edit::Owned;

fn set_edits(mut list: capnp::struct_list::Builder<'_, EditList>, edits: &[TextEdit]) {
    for (index, edit) in (0..).zip(edits) {
        let mut item = list.reborrow().get(index);
        item.set_start(edit.start);
        item.set_end(edit.end);
        item.set_text(edit.text.as_str());
    }
}

fn text_edits(
    list: capnp::struct_list::Reader<'_, EditList>,
) -> Result<Vec<TextEdit>, SchemaError> {
    list.iter().map(text_edit).collect()
}

fn text_edit(edit: nrpc_capnp::text_edit::Reader<'_>) -> Result<TextEdit, SchemaError> {
    Ok(TextEdit {
        start: edit.get_start(),
        end: edit.get_end(),
        text: text(edit.get_text())?,
    })
}

pub fn encode_language_request(commands: &[LanguageCommand]) -> Result<Vec<u8>, SchemaError> {
    let mut message = capnp::message::Builder::new_default();
    let root = message.init_root::<nrpc_capnp::language_request::Builder<'_>>();
    let mut list = root.init_commands(length(commands.len())?);
    for (index, command) in (0..).zip(commands) {
        let mut item = list.reborrow().get(index);
        item.set_document(command.document);
        item.set_version(command.version);
        match &command.action {
            LanguageAction::Open { path, text } => {
                let mut open = item.init_open();
                open.set_path(path.as_str());
                open.set_text(text.as_str());
            }
            LanguageAction::Change(edits) => {
                set_edits(item.init_change(length(edits.len())?), edits);
            }
            LanguageAction::Save => item.set_save(()),
            LanguageAction::Close => item.set_close(()),
            LanguageAction::Ask {
                id,
                question,
                offset,
                text,
            } => {
                let mut ask = item.init_ask();
                ask.set_id(*id);
                ask.set_question(*question);
                ask.set_offset(*offset);
                ask.set_text(text.as_str());
            }
            LanguageAction::Cancel(id) => item.set_cancel(*id),
        }
    }
    Ok(serialize::write_message_to_words(&message))
}

pub fn decode_language_request(bytes: &[u8]) -> Result<Vec<LanguageCommand>, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::language_request::Reader<'_>>()?;
    let commands = root.get_commands()?.iter().map(|item| {
        Ok(LanguageCommand {
            document: item.get_document(),
            version: item.get_version(),
            action: match item.which().map_err(|_| SchemaError::UnknownEnum)? {
                language_command::Open(open) => LanguageAction::Open {
                    path: text(open.get_path())?,
                    text: text(open.get_text())?,
                },
                language_command::Change(edits) => LanguageAction::Change(text_edits(edits?)?),
                language_command::Save(()) => LanguageAction::Save,
                language_command::Close(()) => LanguageAction::Close,
                language_command::Ask(ask) => LanguageAction::Ask {
                    id: ask.get_id(),
                    question: ask.get_question().map_err(|_| SchemaError::UnknownEnum)?,
                    offset: ask.get_offset(),
                    text: text(ask.get_text())?,
                },
                language_command::Cancel(id) => LanguageAction::Cancel(id),
            },
        })
    });
    commands.collect()
}

pub fn encode_language_reply(events: &[LanguageEvent]) -> Result<Vec<u8>, SchemaError> {
    let mut message = capnp::message::Builder::new_default();
    let root = message.init_root::<nrpc_capnp::language_reply::Builder<'_>>();
    let mut items = root.init_events(length(events.len())?);
    for (index, event) in (0..).zip(events) {
        let item = items.reborrow().get(index);
        match event {
            LanguageEvent::Diagnostics {
                path,
                version,
                list,
            } => {
                let mut item = item.init_diagnostics();
                item.set_path(path.as_str());
                item.set_version(*version);
                let mut items = item.init_list(length(list.len())?);
                for (index, diagnostic) in (0..).zip(list) {
                    let mut item = items.reborrow().get(index);
                    item.set_start(diagnostic.start);
                    item.set_end(diagnostic.end);
                    item.set_line(diagnostic.line);
                    item.set_column(diagnostic.column);
                    item.set_severity(diagnostic.severity);
                    item.set_message(diagnostic.message.as_str());
                }
            }
            LanguageEvent::Server {
                name,
                state,
                reason,
            } => {
                let mut item = item.init_server();
                item.set_name(name.as_str());
                item.set_state(*state);
                item.set_reason(reason.as_str());
            }
            LanguageEvent::Places { id, places } => {
                let mut item = item.init_places();
                item.set_id(*id);
                let mut items = item.init_places(length(places.len())?);
                for (index, place) in (0..).zip(places) {
                    let mut item = items.reborrow().get(index);
                    item.set_path(place.path.as_str());
                    item.set_line(place.line);
                    item.set_column(place.column);
                    item.set_text(place.text.as_str());
                }
            }
            LanguageEvent::Text { id, text } => {
                let mut item = item.init_text();
                item.set_id(*id);
                item.set_text(text.as_str());
            }
            LanguageEvent::Edits { id, files } => {
                let mut item = item.init_edits();
                item.set_id(*id);
                let mut items = item.init_files(length(files.len())?);
                for (index, file) in (0..).zip(files) {
                    let mut item = items.reborrow().get(index);
                    item.set_path(file.path.as_str());
                    item.set_version(file.version);
                    item.set_length(file.length);
                    set_edits(item.init_edits(length(file.edits.len())?), &file.edits);
                }
            }
            LanguageEvent::Completions {
                id,
                incomplete,
                items,
            } => {
                let mut item = item.init_completions();
                item.set_id(*id);
                item.set_incomplete(*incomplete);
                let mut list = item.init_items(length(items.len())?);
                for (index, completion) in (0..).zip(items) {
                    let mut item = list.reborrow().get(index);
                    item.set_label(completion.label.as_str());
                    item.set_detail(completion.detail.as_str());
                    item.set_filter(completion.filter.as_str());
                    let mut edit = item.reborrow().init_edit();
                    edit.set_start(completion.edit.start);
                    edit.set_end(completion.edit.end);
                    edit.set_text(completion.edit.text.as_str());
                    let others = &completion.others;
                    set_edits(item.init_others(length(others.len())?), others);
                }
            }
            LanguageEvent::Failure { id, reason } => {
                let mut item = item.init_failure();
                item.set_id(*id);
                item.set_reason(reason.as_str());
            }
        }
    }
    Ok(serialize::write_message_to_words(&message))
}

pub fn decode_language_reply(bytes: &[u8]) -> Result<Vec<LanguageEvent>, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::language_reply::Reader<'_>>()?;
    let events = root.get_events()?.iter().map(|item| {
        Ok(match item.which().map_err(|_| SchemaError::UnknownEnum)? {
            language_event::Diagnostics(item) => {
                let list = item.get_list()?.iter().map(|item| {
                    Ok(Diagnostic {
                        start: item.get_start(),
                        end: item.get_end(),
                        line: item.get_line(),
                        column: item.get_column(),
                        severity: item.get_severity().map_err(|_| SchemaError::UnknownEnum)?,
                        message: text(item.get_message())?,
                    })
                });
                LanguageEvent::Diagnostics {
                    path: text(item.get_path())?,
                    version: item.get_version(),
                    list: list.collect::<Result<_, SchemaError>>()?,
                }
            }
            language_event::Server(item) => LanguageEvent::Server {
                name: text(item.get_name())?,
                state: item.get_state().map_err(|_| SchemaError::UnknownEnum)?,
                reason: text(item.get_reason())?,
            },
            language_event::Places(item) => {
                let places = item.get_places()?.iter().map(|place| {
                    Ok(Place {
                        path: text(place.get_path())?,
                        line: place.get_line(),
                        column: place.get_column(),
                        text: text(place.get_text())?,
                    })
                });
                LanguageEvent::Places {
                    id: item.get_id(),
                    places: places.collect::<Result<_, SchemaError>>()?,
                }
            }
            language_event::Text(item) => LanguageEvent::Text {
                id: item.get_id(),
                text: text(item.get_text())?,
            },
            language_event::Edits(item) => {
                let files = item.get_files()?.iter().map(|file| {
                    Ok(FileEdit {
                        path: text(file.get_path())?,
                        version: file.get_version(),
                        length: file.get_length(),
                        edits: text_edits(file.get_edits()?)?,
                    })
                });
                LanguageEvent::Edits {
                    id: item.get_id(),
                    files: files.collect::<Result<_, SchemaError>>()?,
                }
            }
            language_event::Completions(item) => {
                let items = item.get_items()?.iter().map(|item| {
                    Ok(Completion {
                        label: text(item.get_label())?,
                        detail: text(item.get_detail())?,
                        filter: text(item.get_filter())?,
                        edit: text_edit(item.get_edit()?)?,
                        others: text_edits(item.get_others()?)?,
                    })
                });
                LanguageEvent::Completions {
                    id: item.get_id(),
                    incomplete: item.get_incomplete(),
                    items: items.collect::<Result<_, SchemaError>>()?,
                }
            }
            language_event::Failure(item) => LanguageEvent::Failure {
                id: item.get_id(),
                reason: text(item.get_reason())?,
            },
        })
    });
    events.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_messages_roundtrip() -> Result<(), SchemaError> {
        let command = |action| LanguageCommand {
            document: 3,
            version: 8,
            action,
        };
        let commands = [
            command(LanguageAction::Open {
                path: "/é".to_owned(),
                text: "λ".to_owned(),
            }),
            command(LanguageAction::Change(vec![TextEdit {
                start: 1,
                end: 2,
                text: "x".to_owned(),
            }])),
            command(LanguageAction::Save),
            command(LanguageAction::Close),
            command(LanguageAction::Ask {
                id: 4,
                question: Question::Rename,
                offset: 5,
                text: "é".to_owned(),
            }),
            command(LanguageAction::Cancel(4)),
        ];
        let bytes = encode_language_request(&commands)?;
        assert_eq!(decode_language_request(&bytes)?, commands);

        let events = [
            LanguageEvent::Diagnostics {
                path: "/é".to_owned(),
                version: 8,
                list: vec![Diagnostic {
                    start: 1,
                    end: 2,
                    line: 3,
                    column: 4,
                    severity: Severity::Hint,
                    message: "m".to_owned(),
                }],
            },
            LanguageEvent::Server {
                name: "s".to_owned(),
                state: ServerState::Off,
                reason: "r".to_owned(),
            },
            LanguageEvent::Places {
                id: 4,
                places: vec![Place {
                    path: "/é".to_owned(),
                    line: 1,
                    column: 2,
                    text: "t".to_owned(),
                }],
            },
            LanguageEvent::Text {
                id: 4,
                text: "t".to_owned(),
            },
            LanguageEvent::Edits {
                id: 4,
                files: vec![FileEdit {
                    path: "/é".to_owned(),
                    version: 1,
                    length: 2,
                    edits: vec![TextEdit {
                        start: 0,
                        end: 1,
                        text: "x".to_owned(),
                    }],
                }],
            },
            LanguageEvent::Completions {
                id: 4,
                incomplete: true,
                items: vec![Completion {
                    label: "é()".to_owned(),
                    detail: "fn".to_owned(),
                    filter: "é".to_owned(),
                    edit: TextEdit {
                        start: 1,
                        end: 2,
                        text: "é".to_owned(),
                    },
                    others: vec![TextEdit {
                        start: 0,
                        end: 0,
                        text: "use".to_owned(),
                    }],
                }],
            },
            LanguageEvent::Failure {
                id: 4,
                reason: "r".to_owned(),
            },
        ];
        let bytes = encode_language_reply(&events)?;
        assert_eq!(decode_language_reply(&bytes)?, events);
        assert!(decode_language_reply(&bytes[..bytes.len() / 2]).is_err());
        Ok(())
    }
}
