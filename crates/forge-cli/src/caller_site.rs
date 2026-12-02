//! Resolve and validate the optional caller label before any provider call.
use crate::cli::BINARY;
use crate::error::ForgeError;
use nils_common::cli_contract::schema_version_for;
use nils_common::forge_identity::caller_site::{self, CALLER_SITE_ENV};

/// Apply the `--caller-site` flag (winning over `FORGE_CALLER_SITE`) to the audit writer.
pub(crate) fn apply(flag: Option<&str>) -> Result<(), ForgeError> {
    // Lossy conversion keeps a non-UTF-8 value present: U+FFFD is outside the label
    // alphabet, so `resolve` refuses it instead of treating it as unset.
    let env = std::env::var_os(CALLER_SITE_ENV).map(|v| v.to_string_lossy().into_owned());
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

/// Capture the command path from clap's parsed subcommands.
pub(crate) fn parsed_cli(matches: &clap::ArgMatches) -> Result<crate::cli::Cli, clap::Error> {
    use clap::FromArgMatches;
    let cli = crate::cli::Cli::from_arg_matches(matches)?;
    let mut current = matches;
    let mut path = Vec::new();
    while let Some((name, subcommand)) = current.subcommand() {
        path.push(name);
        current = subcommand;
    }
    caller_site::set_command((!path.is_empty()).then(|| path.join(" ")));
    Ok(cli)
}
