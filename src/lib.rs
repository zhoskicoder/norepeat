//! Keeps text Claude already has out of its context.
//!
//! [`engine`] decides what is a repeat, [`shrink`] makes large command output smaller,
//! [`hook`] applies both to live tool calls, and [`scan`] replays them over past session
//! logs to measure what they save.
pub mod engine;
pub mod hook;
pub mod scan;
pub mod shrink;
