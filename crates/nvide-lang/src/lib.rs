//! Runs language servers and keeps their view of the open documents current (ADR-0031).

mod message;
mod server;
mod text;

pub use server::{completion_size, Host, Program};
