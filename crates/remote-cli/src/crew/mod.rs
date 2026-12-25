//! Crew-routed ssh: client, validation, host-key verification and the
//! read-only `crew resolve`.
//!
//! Every failure here is a fixed `Failure`; no URL, token, response body or
//! config text is ever part of an error. There is no fallback to raw ssh or a
//! cached config, and only `exec` and `shell` read anything from the user's
//! ssh config: the identity settings.

mod child;
mod client;
mod compose;
mod env;
mod identity;
mod keyscan;
mod validate;
mod wire;

use std::io::{self, Write};

use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, exit, schema_version_for};
use serde::Serialize;

use crate::{BINARY, Failure, emit_json};
use client::Client;
pub(crate) use compose::{Composed, compose};
pub use env::CrewEnv;
pub(crate) use env::scrub;
use identity::Identity;
use keyscan::HostKey;
use validate::Settings;
use wire::KeyReference;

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

pub(crate) const HOST_KEY_MISMATCH: Failure = Failure::new(
    exit::DATA,
    "crew-host-key-mismatch",
    "Scanned host key does not match crew's key type and fingerprint",
);
pub(crate) const HOST_KEY_SCAN_FAILED: Failure = Failure::new(
    exit::UNAVAILABLE,
    "crew-host-key-scan-failed",
    "Could not scan a host key for the crew route",
);
pub(crate) const CREW_SCHEMA_UNSUPPORTED: Failure = Failure::new(
    exit::DATA,
    "crew-schema-unsupported",
    "Crew host list schema version is not crew.ssh-hosts.v1",
);
/// The missing and unreadable expiry cases. The past-expiry case builds the
/// same code with the expiry time in the message.
pub(crate) const CREW_LIST_EXPIRED: Failure = Failure::new(
    exit::DATA,
    "crew-list-expired",
    "Crew host list expiry is missing or unreadable; the crew inventory refresh is overdue",
);
pub(crate) const PURPOSE_NOT_LISTED: Failure = Failure::new(
    exit::DATA,
    "crew-purpose-not-listed",
    "Crew host list does not list the requested purpose for this host",
);

/// The purpose `exec --via crew` and `shell --via crew` require on the
/// matched host entry. One does not imply the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    Exec,
    Shell,
}

impl Purpose {
    fn listed_as(&self) -> &'static str {
        match self {
            Self::Exec => "exec",
            Self::Shell => "shell",
        }
    }
}

/// A validated crew route for one target.
pub struct Route {
    pub alias: String,
    pub from: String,
    pub inventory_pin: String,
    pub config_revision: String,
    pub(crate) host_key: KeyReference,
    /// Validated crew config. Never part of any output.
    pub(crate) config: String,
    pub(crate) settings: Settings,
}

/// A route whose host key has been scanned and matched crew's fingerprint,
/// with the client's own identity settings for it.
pub(crate) struct Verified {
    pub(crate) route: Route,
    identity: Identity,
    key: HostKey,
}

/// Resolve `target` and verify its host key; nothing is written and no
/// command runs on the target. Every failure happens before the ssh login.
pub(crate) fn prepare(target: &str, purpose: Purpose) -> Result<Verified, Failure> {
    let route = resolve_route(target, &CrewEnv::from_env()?, Some(purpose))?;
    let identity = identity::read(&route.alias)?;
    let settings = &route.settings;
    let key = keyscan::scan_and_verify(
        &settings.hostname,
        settings.port,
        settings.connect_timeout,
        &route.host_key,
    )?;
    Ok(Verified {
        route,
        identity,
        key,
    })
}

/// `crew resolve` applies only the schema and expiry checks in
/// [`wire::parse_hosts`], never the purpose check.
pub fn resolve(target: &str, env: &CrewEnv) -> Result<Route, Failure> {
    resolve_route(target, env, None)
}

fn resolve_route(target: &str, env: &CrewEnv, purpose: Option<Purpose>) -> Result<Route, Failure> {
    let client = Client::new(env)?;
    let hosts = wire::parse_hosts(&client.fetch_hosts()?)?;

    // Only entries for our own `from` can be targeted, and the ssh
    // destination is the entry's name, never the caller's raw argument.
    let mut matches = hosts
        .entries
        .into_iter()
        .filter(|entry| entry.from == env.from && entry.name == target);
    let entry = matches.next().ok_or(NO_ROUTE)?;
    if matches.next().is_some() {
        return Err(AMBIGUOUS_ROUTE);
    }
    // The purpose is checked on the requested host entry, never on a jump
    // host, and before the config is fetched or a key is scanned.
    if let Some(purpose) = purpose
        && !entry
            .purposes
            .iter()
            .any(|listed| listed == purpose.listed_as())
    {
        return Err(PURPOSE_NOT_LISTED);
    }
    // The alias is the ssh destination: refuse one ssh would parse
    // differently before it is matched against any config or scanned.
    if !validate::plain_alias(&entry.name) || !validate::plain_name(&entry.host_key.key_type) {
        return Err(CREW_INVALID);
    }
    validate::validate_host_key(&entry.host_key.fingerprint)?;

    let config = wire::parse_config(client.fetch_config(&env.from)?)?;
    if config
        .inventory_pin
        .is_some_and(|pin| pin != hosts.inventory_pin)
    {
        return Err(INVENTORY_MISMATCH);
    }
    let settings = validate::validate_config(&config.text, &entry.name)?;

    Ok(Route {
        alias: entry.name,
        from: entry.from,
        inventory_pin: hosts.inventory_pin,
        config_revision: config.revision,
        host_key: entry.host_key,
        config: config.text,
        settings,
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
    host_key_type: &'a str,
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
                        host_key: &route.host_key.fingerprint,
                        host_key_type: &route.host_key.key_type,
                    },
                ))?;
            } else {
                let mut stdout = io::stdout().lock();
                writeln!(stdout, "alias: {}", route.alias)?;
                writeln!(stdout, "from: {}", route.from)?;
                writeln!(stdout, "inventory_pin: {}", route.inventory_pin)?;
                writeln!(stdout, "config_revision: {}", route.config_revision)?;
                writeln!(stdout, "host_key: {}", route.host_key.fingerprint)?;
                writeln!(stdout, "host_key_type: {}", route.host_key.key_type)?;
            }
            Ok(exit::SUCCESS)
        }
        Err(failure) => {
            if format.is_json() {
                emit_json(Envelope::<()>::failure(
                    schema,
                    EnvelopeError::new(failure.code, &*failure.message),
                ))?;
            } else {
                writeln!(io::stderr().lock(), "error: {}", failure.message)?;
            }
            Ok(failure.exit_code)
        }
    }
}
