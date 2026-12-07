//! Workspace-scoped features: files, Git, worktrees, instructions, and
//! architecture discovery. Every command here derives its workspace from the
//! calling window.

pub(crate) mod architecture;
pub(crate) mod files;
pub(crate) mod git;
pub(crate) mod instructions;
pub(crate) mod preview;
pub(crate) mod worktrees;
