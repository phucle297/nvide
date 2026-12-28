//! NRPC 1.1 editor messages.

use crate::{nrpc_capnp, SchemaError};
use capnp::{message::ReaderOptions, serialize};
use std::io::Cursor;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewSize {
    pub rows: u16,
    pub columns: u16,
}

pub use nrpc_capnp::{KeyCode, Mode, Style};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyRequest {
    pub trace_id: u64,
    pub size: ViewSize,
    pub code: KeyCode,
    /// The typed characters when `code` is `Text`.
    pub text: String,
    pub ctrl: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ViewRequest {
    pub trace_id: u64,
    pub size: ViewSize,
    /// Asks whether the window may close; the view's `exit` answers.
    pub close: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenRequest {
    pub trace_id: u64,
    pub size: ViewSize,
    pub path: String,
}

/// Character columns `start..end` of one visible row.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Span {
    pub row: u16,
    pub start: u16,
    pub end: u16,
}

/// Colors of a terminal's text as 0xFFRRGGBB. 0 is the default color.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ColoredSpan {
    pub span: Span,
    pub foreground: u32,
    pub background: u32,
}

/// A rectangle of cells: one header row, then text. Span rows count from the first text row.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Pane {
    pub row: u16,
    pub column: u16,
    /// Rows including the header.
    pub rows: u16,
    pub columns: u16,
    pub header: String,
    /// The part of the header naming what the pane shows.
    pub active_tab: Span,
    pub lines: Vec<String>,
    /// Empty when the pane is not focused.
    pub cursors: Vec<Span>,
    pub selections: Vec<Span>,
    pub styles: Vec<(Span, Style)>,
    pub colors: Vec<ColoredSpan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorView {
    pub trace_id: u64,
    pub version: u64,
    pub panes: Vec<Pane>,
    pub mode: Mode,
    pub title: String,
    pub dirty: bool,
    pub message: String,
    pub command_line: String,
    /// The primary cursor's line and column in the document, from 1.
    pub line: u64,
    pub column: u64,
    pub exit: bool,
    /// The view can change without a key press, so ask again after this time. 0 means it cannot.
    pub refresh_ms: u16,
}

pub(crate) fn text(value: capnp::Result<capnp::text::Reader<'_>>) -> Result<String, SchemaError> {
    value?
        .to_str()
        .map(str::to_owned)
        .map_err(|_| SchemaError::InvalidUtf8)
}

pub(crate) fn length(count: usize) -> Result<u32, SchemaError> {
    u32::try_from(count).map_err(|_| capnp::Error::failed("list is too long".to_owned()).into())
}

fn set_size(mut builder: nrpc_capnp::view_size::Builder<'_>, size: ViewSize) {
    builder.set_rows(size.rows);
    builder.set_columns(size.columns);
}

fn size(reader: capnp::Result<nrpc_capnp::view_size::Reader<'_>>) -> Result<ViewSize, SchemaError> {
    let reader = reader?;
    Ok(ViewSize {
        rows: reader.get_rows(),
        columns: reader.get_columns(),
    })
}

pub fn encode_key(value: &KeyRequest) -> Vec<u8> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<nrpc_capnp::key_request::Builder<'_>>();
    root.set_trace_id(value.trace_id);
    set_size(root.reborrow().init_size(), value.size);
    root.set_code(value.code);
    root.set_text(value.text.as_str());
    root.set_ctrl(value.ctrl);
    serialize::write_message_to_words(&message)
}

pub fn decode_key(bytes: &[u8]) -> Result<KeyRequest, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::key_request::Reader<'_>>()?;
    Ok(KeyRequest {
        trace_id: root.get_trace_id(),
        size: size(root.get_size())?,
        code: root.get_code().map_err(|_| SchemaError::UnknownEnum)?,
        text: text(root.get_text())?,
        ctrl: root.get_ctrl(),
    })
}

pub fn encode_view_request(value: &ViewRequest) -> Vec<u8> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<nrpc_capnp::view_request::Builder<'_>>();
    root.set_trace_id(value.trace_id);
    set_size(root.reborrow().init_size(), value.size);
    root.set_close(value.close);
    serialize::write_message_to_words(&message)
}

pub fn decode_view_request(bytes: &[u8]) -> Result<ViewRequest, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::view_request::Reader<'_>>()?;
    Ok(ViewRequest {
        trace_id: root.get_trace_id(),
        size: size(root.get_size())?,
        close: root.get_close(),
    })
}

pub fn encode_open(value: &OpenRequest) -> Vec<u8> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<nrpc_capnp::open_request::Builder<'_>>();
    root.set_trace_id(value.trace_id);
    set_size(root.reborrow().init_size(), value.size);
    root.set_path(value.path.as_str());
    serialize::write_message_to_words(&message)
}

pub fn decode_open(bytes: &[u8]) -> Result<OpenRequest, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::open_request::Reader<'_>>()?;
    Ok(OpenRequest {
        trace_id: root.get_trace_id(),
        size: size(root.get_size())?,
        path: text(root.get_path())?,
    })
}

fn set_span(mut builder: nrpc_capnp::span::Builder<'_>, span: Span) {
    builder.set_row(span.row);
    builder.set_start(span.start);
    builder.set_end(span.end);
}

fn span(reader: nrpc_capnp::span::Reader<'_>) -> Span {
    Span {
        row: reader.get_row(),
        start: reader.get_start(),
        end: reader.get_end(),
    }
}

type SpanList<'a> = capnp::struct_list::Builder<'a, nrpc_capnp::span::Owned>;

fn set_spans(mut list: SpanList<'_>, spans: &[Span]) {
    for (index, &span) in (0..).zip(spans) {
        set_span(list.reborrow().get(index), span);
    }
}

fn spans(
    list: capnp::Result<capnp::struct_list::Reader<'_, nrpc_capnp::span::Owned>>,
) -> Result<Vec<Span>, SchemaError> {
    Ok(list?.iter().map(span).collect())
}

fn set_pane(mut root: nrpc_capnp::pane::Builder<'_>, value: &Pane) -> Result<(), SchemaError> {
    root.set_row(value.row);
    root.set_column(value.column);
    root.set_rows(value.rows);
    root.set_columns(value.columns);
    root.set_header(value.header.as_str());
    set_span(root.reborrow().init_active_tab(), value.active_tab);
    let mut lines = root.reborrow().init_lines(length(value.lines.len())?);
    for (index, line) in (0..).zip(&value.lines) {
        lines.set(index, line.as_str());
    }
    let count = length(value.cursors.len())?;
    set_spans(root.reborrow().init_cursors(count), &value.cursors);
    let count = length(value.selections.len())?;
    set_spans(root.reborrow().init_selections(count), &value.selections);
    let count = length(value.styles.len())?;
    let mut styles = root.reborrow().init_styles(count);
    for (index, &(span, style)) in (0..).zip(&value.styles) {
        let mut item = styles.reborrow().get(index);
        set_span(item.reborrow().init_span(), span);
        item.set_style(style);
    }
    let count = length(value.colors.len())?;
    let mut colors = root.reborrow().init_colors(count);
    for (index, color) in (0..).zip(&value.colors) {
        let mut item = colors.reborrow().get(index);
        set_span(item.reborrow().init_span(), color.span);
        item.set_foreground(color.foreground);
        item.set_background(color.background);
    }
    Ok(())
}

fn pane(root: nrpc_capnp::pane::Reader<'_>) -> Result<Pane, SchemaError> {
    Ok(Pane {
        row: root.get_row(),
        column: root.get_column(),
        rows: root.get_rows(),
        columns: root.get_columns(),
        header: text(root.get_header())?,
        active_tab: span(root.get_active_tab()?),
        lines: root
            .get_lines()?
            .iter()
            .map(text)
            .collect::<Result<_, _>>()?,
        cursors: spans(root.get_cursors())?,
        selections: spans(root.get_selections())?,
        styles: root
            .get_styles()?
            .iter()
            .map(|item| {
                let style = item.get_style().map_err(|_| SchemaError::UnknownEnum)?;
                Ok((span(item.get_span()?), style))
            })
            .collect::<Result<_, SchemaError>>()?,
        colors: root
            .get_colors()?
            .iter()
            .map(|item| {
                Ok(ColoredSpan {
                    span: span(item.get_span()?),
                    foreground: item.get_foreground(),
                    background: item.get_background(),
                })
            })
            .collect::<Result<_, SchemaError>>()?,
    })
}

pub fn encode_editor_view(value: &EditorView) -> Result<Vec<u8>, SchemaError> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<nrpc_capnp::editor_view::Builder<'_>>();
    root.set_trace_id(value.trace_id);
    root.set_version(value.version);
    let mut panes = root.reborrow().init_panes(length(value.panes.len())?);
    for (index, pane) in (0..).zip(&value.panes) {
        set_pane(panes.reborrow().get(index), pane)?;
    }
    root.set_mode(value.mode);
    root.set_title(value.title.as_str());
    root.set_dirty(value.dirty);
    root.set_message(value.message.as_str());
    root.set_command_line(value.command_line.as_str());
    root.set_line(value.line);
    root.set_column(value.column);
    root.set_exit(value.exit);
    root.set_refresh_ms(value.refresh_ms);
    Ok(serialize::write_message_to_words(&message))
}

pub fn decode_editor_view(bytes: &[u8]) -> Result<EditorView, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<nrpc_capnp::editor_view::Reader<'_>>()?;
    Ok(EditorView {
        trace_id: root.get_trace_id(),
        version: root.get_version(),
        panes: root
            .get_panes()?
            .iter()
            .map(pane)
            .collect::<Result<_, _>>()?,
        mode: root.get_mode().map_err(|_| SchemaError::UnknownEnum)?,
        title: text(root.get_title())?,
        dirty: root.get_dirty(),
        message: text(root.get_message())?,
        command_line: text(root.get_command_line())?,
        line: root.get_line(),
        column: root.get_column(),
        exit: root.get_exit(),
        refresh_ms: root.get_refresh_ms(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_messages_roundtrip() -> Result<(), SchemaError> {
        let size = ViewSize {
            rows: 40,
            columns: 120,
        };
        let key = KeyRequest {
            trace_id: 1,
            size,
            code: KeyCode::Text,
            text: "λ".to_owned(),
            ctrl: true,
        };
        assert_eq!(decode_key(&encode_key(&key))?, key);
        let request = ViewRequest {
            trace_id: 2,
            size,
            close: true,
        };
        assert_eq!(
            decode_view_request(&encode_view_request(&request))?,
            request
        );
        let open = OpenRequest {
            trace_id: 3,
            size,
            path: "a b.rs".to_owned(),
        };
        assert_eq!(decode_open(&encode_open(&open))?, open);
        let span = |row| Span {
            row,
            start: 1,
            end: 2,
        };
        let view = EditorView {
            trace_id: 4,
            version: 5,
            panes: vec![
                Pane {
                    row: 1,
                    column: 2,
                    rows: 3,
                    columns: 4,
                    header: "a.rs".to_owned(),
                    active_tab: span(0),
                    lines: vec!["fn main() {}".to_owned(), String::new()],
                    cursors: vec![span(0)],
                    selections: vec![span(0), span(1)],
                    styles: vec![(span(1), Style::Keyword), (span(0), Style::Type)],
                    colors: vec![ColoredSpan {
                        span: span(1),
                        foreground: 0xFF12_3456,
                        background: 0,
                    }],
                },
                Pane::default(),
            ],
            mode: Mode::VisualLine,
            title: "a.rs".to_owned(),
            dirty: true,
            message: "saved".to_owned(),
            command_line: ":w".to_owned(),
            line: 6,
            column: 7,
            exit: true,
            refresh_ms: 16,
        };
        assert_eq!(decode_editor_view(&encode_editor_view(&view)?)?, view);
        assert!(decode_editor_view(&[0xff]).is_err());
        Ok(())
    }
}
