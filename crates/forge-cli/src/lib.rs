//! Provider-neutral forge CLI library entry point.
//!
//! The binary front-end at [`crate::run`] parses argv, dispatches to one of
//! the v1 atomic ops or the `pr deliver` macro, and exits with one of the six
//! BSD sysexits constants from `nils_common::cli_contract::exit`. The
//! authoritative spec lives at
//! `crates/forge-cli/docs/specs/forge-cli-spec-v1.md`; the op catalog lives
//! at `crates/forge-cli/docs/specs/forge-cli-ops-v1.yaml`.

pub mod backend;
mod caller_site;
#[cfg(unix)]
mod child_signals;
#[cfg(unix)]
pub use child_signals::install_termination_forwarding;
pub mod cli;
pub mod config;
pub mod envelope;
pub mod error;
mod forgejo;
mod github_permission;
pub mod glab_version;
mod identity;
pub mod local;
pub mod macros;
mod operation_effect;
pub mod ops;
pub mod provider;
pub mod provider_registry;
pub mod rate_limit;
mod repo_bootstrap_args;
pub mod tracker;
pub mod validations;
mod write_queue;

use std::ffi::OsString;

/// Public entry point used by `src/main.rs`. Accepts the argv tail (excluding
/// argv[0]) and returns the exit code to pass to `process::exit`.
pub fn run(args: Vec<OsString>) -> i32 {
    cli::dispatch(args)
}
