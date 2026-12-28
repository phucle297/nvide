//! Reads and changes Git repositories for the core (ADR-0032).

mod diff;
mod read;
mod write;

pub use read::{diff, status};
pub use write::{commit, pull, push, stage};
