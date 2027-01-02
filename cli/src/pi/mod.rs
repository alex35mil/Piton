//! What Piton knows about pi itself, read from pi's installation and its files, and the one-off runs it makes with it.
//!
//! - [`catalog`]: the providers and hosts pi reaches, and the models it discovered.
//! - [`commands`]: what a session's prompt takes after a `/`.
//! - [`lookup`]: one-off lookups with pi's SDK before a session runs, and their kept answers.
//! - [`models`]: which model and thinking level a session runs with, and the models a workspace's sessions can use.
//! - [`providers`]: which model a pattern names and which extension provides it.
//! - [`relocated`]: the conversations of a project that the user moves to another folder.
//! - [`sessions`]: pi's own session files: where pi keeps a workspace's, and a summary of each.
//! - [`title`]: a session's title from its first prompt.

pub mod catalog;
pub mod commands;
pub mod lookup;
pub mod models;
pub mod providers;
pub mod relocated;
pub mod sessions;
pub mod title;
