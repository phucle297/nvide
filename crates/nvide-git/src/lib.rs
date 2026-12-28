//! Reads and changes Git repositories for the core (ADR-0032).

mod diff;
mod read;

pub use read::{diff, status};
