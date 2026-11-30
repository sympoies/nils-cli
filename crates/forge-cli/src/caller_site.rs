//! Resolve and validate the optional caller label before any provider call.
use crate::cli::BINARY;
use crate::error::ForgeError;
use nils_common::cli_contract::schema_version_for;
use nils_common::forge_identity::caller_site::{self, CALLER_SITE_ENV};

/// Apply the `--caller-site` flag (winning over `FORGE_CALLER_SITE`) to the audit writer.
pub(crate) fn apply(flag: Option<&str>) -> Result<(), ForgeError> {
    let env = std::env::var(CALLER_SITE_ENV).ok();
    let label = caller_site::resolve(flag, env.as_deref()).map_err(|code| {
        ForgeError::validation(
            schema_version_for(BINARY, "caller-site", 1),
            code,
            "caller label must be 1-64 bytes of [a-z0-9._:-]",
            None,
        )
    })?;
    caller_site::set(label);
    Ok(())
}
