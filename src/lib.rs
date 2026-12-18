//! Keeps text Claude already has out of its context.
//!
//! [`engine`] decides what is a repeat, [`shrink`] makes large command output smaller,
//! [`hook`] applies both to live tool calls, [`start`] says what the latest chats used so that
//! the rest can be kept out of the start of the next one, and [`scan`] replays all of it over
//! past session logs to measure what it saves.
pub mod engine;
pub mod hook;
pub mod price;
pub mod scan;
pub mod shrink;
pub mod start;
