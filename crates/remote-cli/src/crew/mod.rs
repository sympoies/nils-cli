//! Crew-routed ssh: client, validation and the read-only `crew resolve`.
//!
//! Every failure here is a fixed `Failure`; no URL, token, response body or
//! config text is ever part of an error. There is no fallback to the user's
//! ssh config, raw ssh, or a cached config.

mod client;
mod env;
mod validate;
mod wire;

use std::io::{self, Write};

use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, exit, schema_version_for};
use serde::Serialize;

use crate::{BINARY, Failure, emit_json};
use client::Client;
pub use env::CrewEnv;

pub(crate) const ENV_INVALID: Failure = Failure::new(
    exit::USAGE,
    "crew-env",
    "Crew URL, from selector or token file is missing or invalid",
);
pub(crate) const CREW_DENIED: Failure = Failure::new(
    exit::UNAVAILABLE,
    "crew-denied",
    "Crew refused the request for this host or selector",
);
pub(crate) const CREW_ERROR: Failure = Failure::new(
    exit::UNAVAILABLE,
    "crew-error",
    "Crew answered with an unexpected HTTP status",
);
pub(crate) const CREW_UNREACHABLE: Failure = Failure::new(
    exit::UNAVAILABLE,
    "crew-unreachable",
    "Crew could not be reached or timed out",
);
pub(crate) const CREW_INVALID: Failure = Failure::new(
    exit::DATA,
    "crew-invalid",
    "Crew response is malformed or incomplete",
);
pub(crate) const NO_ROUTE: Failure = Failure::new(
    exit::DATA,
    "crew-no-route",
    "Crew has no route for this target",
);
pub(crate) const AMBIGUOUS_ROUTE: Failure = Failure::new(
    exit::DATA,
    "crew-ambiguous-route",
    "Crew lists more than one route for this target",
);
pub(crate) const INVENTORY_MISMATCH: Failure = Failure::new(
    exit::DATA,
    "crew-inventory-mismatch",
    "Crew host list and config come from different inventories",
);
pub(crate) const CONFIG_REJECTED: Failure = Failure::new(
    exit::DATA,
    "crew-config-rejected",
    "Crew ssh config failed local validation",
);
pub(crate) const HOST_KEY_UNSUPPORTED: Failure = Failure::new(
    exit::DATA,
    "crew-host-key-unsupported",
    "Crew host key reference is not a SHA256 fingerprint",
);

/// A validated crew route for one target.
pub struct Route {
    pub alias: String,
    pub from: String,
    pub inventory_pin: String,
    pub config_revision: String,
    /// SHA256 fingerprint trust reference (`SHA256:<base64>`).
    pub host_key: String,
}

pub fn resolve(target: &str, env: &CrewEnv) -> Result<Route, Failure> {
    let client = Client::new(env)?;
    let hosts = wire::parse_hosts(&client.fetch_hosts()?)?;

    // Only entries for our own `from` can be targeted, and the ssh
    // destination is the entry's alias, never the caller's raw argument.
    let mut matches = hosts
        .entries
        .into_iter()
        .filter(|entry| entry.from == env.from && entry.alias == target);
    let entry = matches.next().ok_or(NO_ROUTE)?;
    if matches.next().is_some() {
        return Err(AMBIGUOUS_ROUTE);
    }
    validate::validate_host_key(&entry.host_key)?;

    let config = wire::parse_config(client.fetch_config(&env.from)?)?;
    if config
        .inventory_pin
        .is_some_and(|pin| pin != hosts.inventory_pin)
    {
        return Err(INVENTORY_MISMATCH);
    }
    validate::validate_config(&config.text, &entry.alias)?;

    Ok(Route {
        alias: entry.alias,
        from: entry.from,
        inventory_pin: hosts.inventory_pin,
        config_revision: config.revision,
        host_key: entry.host_key,
    })
}

#[derive(Serialize)]
struct ResolveData<'a> {
    target: &'a str,
    alias: &'a str,
    from: &'a str,
    inventory_pin: &'a str,
    config_revision: &'a str,
    host_key: &'a str,
}

pub fn resolve_command(target: &str, format: OutputFormat) -> io::Result<i32> {
    let schema = schema_version_for(BINARY, "crew-resolve", 1);
    match CrewEnv::from_env().and_then(|env| resolve(target, &env)) {
        Ok(route) => {
            if format.is_json() {
                emit_json(Envelope::success(
                    schema,
                    ResolveData {
                        target,
                        alias: &route.alias,
                        from: &route.from,
                        inventory_pin: &route.inventory_pin,
                        config_revision: &route.config_revision,
                        host_key: &route.host_key,
                    },
                ))?;
            } else {
                let mut stdout = io::stdout().lock();
                writeln!(stdout, "alias: {}", route.alias)?;
                writeln!(stdout, "from: {}", route.from)?;
                writeln!(stdout, "inventory_pin: {}", route.inventory_pin)?;
                writeln!(stdout, "config_revision: {}", route.config_revision)?;
                writeln!(stdout, "host_key: {}", route.host_key)?;
            }
            Ok(exit::SUCCESS)
        }
        Err(failure) => {
            if format.is_json() {
                emit_json(Envelope::<()>::failure(
                    schema,
                    EnvelopeError::new(failure.code, failure.message),
                ))?;
            } else {
                writeln!(io::stderr().lock(), "error: {}", failure.message)?;
            }
            Ok(failure.exit_code)
        }
    }
}
