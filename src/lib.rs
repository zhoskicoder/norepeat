//! Keeps text Claude already has out of its context.
//!
//! [`engine`] decides what is a repeat, [`hook`] applies it to live tool calls,
//! and [`scan`] replays it over past session logs to measure what it saves.
pub mod engine;
pub mod hook;
pub mod scan;
