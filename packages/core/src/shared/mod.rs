//! Shared infrastructure that does not belong to one product feature.
//!
//! Everything here is process- or platform-level: paths, logging, HTTP,
//! login-shell environments, child-process trees, spill storage, token
//! accounting, and syntax parsing.

pub(crate) mod context;
pub(crate) mod http;
pub(crate) mod launcher;
pub(crate) mod log;
pub(crate) mod paths;
pub(crate) mod process_tree;
pub(crate) mod shell_env;
pub(crate) mod spill;
pub(crate) mod syntax;
