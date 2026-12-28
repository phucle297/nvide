//! Runs language servers and keeps their view of the open documents current (ADR-0031).

mod message;
mod server;
mod text;

pub use server::{Host, Program};
use std::path::PathBuf;
pub use text::Position;

/// One replacement, in characters of the text that the edits before it left.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub start: Position,
    pub end: Position,
    pub severity: Severity,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// Replaces every earlier diagnostic of the file.
    Diagnostics {
        path: PathBuf,
        /// The version of an open document that the list was made for.
        version: Option<u64>,
        list: Vec<Diagnostic>,
    },
    /// The server answers from now on.
    Ready(&'static str),
    /// The server ended and starts again.
    Restarting(&'static str, String),
    /// The server stays off.
    Off(&'static str, String),
}
