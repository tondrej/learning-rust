//! Rust Learning System: a spaced repetition MCP server for learning Rust.
//!
//! - [`server`]: the MCP server (official `rmcp` SDK, protocol `2026-07-28`).
//! - [`tools`]: the four workflow tools.
//! - [`spaced_repetition`]: review scheduling rules.
//! - [`state`]: loading and saving `state.json` with a file lock.
//! - [`git`]: commit the session changes after `log_learning`.
//! - [`migrate`]: `state.md` → `state.json`.
//! - `sync` (feature `sync`): download reference books as markdown.

pub mod config;
pub mod error;
pub mod git;
pub mod migrate;
pub mod model;
pub mod server;
pub mod spaced_repetition;
pub mod state;
#[cfg(feature = "sync")]
pub mod sync;
pub mod text;
pub mod tools;
