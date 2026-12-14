//! Configuration from files: [`parse`] reads one file into its parts, [`resolve`] a chain into one merged value or
//! error per part, [`global`] the global tier's tables the daemon and the apps use, and [`explain`] where a key's value
//! comes from.

pub mod explain;
pub mod global;
pub mod parse;
pub mod resolve;
