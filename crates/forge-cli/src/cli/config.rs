//! Offline validation of the checkout's configuration, independent of user policy.
use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, exit, schema_version_for};

use crate::config::ForgeConfig;
use crate::{cli::BINARY, envelope::emit_success_with_warnings, error::ForgeError};

#[derive(clap::Subcommand, Debug)]
pub enum ConfigCommand {
    /// Print all parser warnings without contacting a provider or writing files.
    ///
    /// Invalid values, unreadable files and invalid TOML fail the check.
    /// Unknown keys alone and a missing .forge-cli.toml succeed.
    Check,
}

pub(super) fn run(format: OutputFormat) -> Result<i32, ForgeError> {
    let schema = schema_version_for(BINARY, "config.check", 1);
    let cwd = std::env::current_dir().map_err(|_| {
        ForgeError::validation(
            &schema,
            "invalid_config_value",
            "Cannot read the current directory",
            None,
        )
    })?;
    let root = crate::ops::pr_create::find_git_toplevel(&cwd);
    let config = ForgeConfig::load_from(&cwd, Some(root.as_ref().unwrap_or(&cwd)));
    if config
        .warnings
        .iter()
        .any(|w| w.starts_with("invalid-config-value:"))
    {
        let error = EnvelopeError::new("invalid_config_value", "Invalid .forge-cli.toml");
        match format {
            OutputFormat::Json => {
                let envelope =
                    Envelope::<()>::failure(schema, error).with_warnings(config.warnings);
                println!("{}", crate::envelope::json_or_failure(&envelope));
            }
            OutputFormat::Text => {
                for warning in config.warnings {
                    eprintln!("warning: {warning}");
                }
                eprintln!("error: {}: {}", error.code, error.message);
            }
        }
        return Ok(exit::DATA);
    }
    let found = config.source_path.is_some();
    Ok(emit_success_with_warnings(
        schema,
        serde_json::json!({ "found": found }),
        config.warnings,
        format,
        |_| {
            if found {
                println!(".forge-cli.toml passed validation");
            } else {
                println!("No .forge-cli.toml found");
            }
        },
    ))
}
