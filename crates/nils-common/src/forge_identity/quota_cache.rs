//! Cross-process reuse of a provider rate-limit reading.
//!
//! A reading is bound to the host, the principal and a one-way digest of the
//! credential it was measured with, so one identity's budget never stands in for
//! another's. The credential itself is never stored. Readings expire after
//! [`TTL`]; a throttled response drops the reading so the next caller measures
//! again. See [`super::disk_cache`] for the storage rules.
use super::Selection;
use super::disk_cache::{self, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

const TTL: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
struct Reading {
    graphql_remaining: u64,
}

/// The identity a rate-limit reading belongs to.
pub struct QuotaScope {
    name: String,
}

impl QuotaScope {
    pub(super) fn new(selection: &Selection, token: &str) -> Self {
        let mut digest = Sha256::new();
        for part in [
            "forge-identity-rate-limit-v1",
            token,
            &selection.principal,
            &selection.target.host,
        ] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
        Self {
            name: format!("rate-{}", disk_cache::hex(&digest.finalize())),
        }
    }

    #[cfg(test)]
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// The GraphQL budget measured within the last [`TTL`], if any.
    pub fn graphql_remaining(&self) -> Option<u64> {
        let reading: Reading = Store::open(false)?.read(&self.name, TTL)?;
        Some(reading.graphql_remaining)
    }

    pub fn record_graphql_remaining(&self, remaining: u64) {
        if let Some(store) = Store::open(true) {
            store.write(
                &self.name,
                &Reading {
                    graphql_remaining: remaining,
                },
            );
        }
    }

    pub fn forget(&self) {
        if let Some(store) = Store::open(false) {
            store.remove(&self.name);
        }
    }
}
