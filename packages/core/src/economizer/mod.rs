//! TokenEconomizer strategies: workspace statistics, a result-aware loop
//! guard, MCP-first tool pruning, LLM-free command-form facts, and the prompt
//! prefix snapshot that keeps both cache boundaries explicit.
//!
//! The plugin layer from the upstream project is intentionally not ported.
//! Oaklet owns the agent loop and the structured event log, so the strategies
//! run in-process against real tool outcomes.
//!
//! Reference: <https://github.com/microsoft/TokenEconomizer> (MIT) and
//! <https://arxiv.org/abs/2610.22732>. The algorithms here were rewritten from
//! the paper against Oaklet's own data model; no upstream plugin code was
//! copied. Upstream commit history was not vendored, so future diffs should
//! compare behavior against the upstream default thresholds noted in
//! `docs/archive/token-economizer-implementation-plan.md`.

pub(crate) mod command;
pub(crate) mod facts;
pub(crate) mod guard;
pub(crate) mod prefix;
pub(crate) mod prune;
pub(crate) mod repo;
