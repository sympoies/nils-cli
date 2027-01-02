//! Process-local and cross-process reuse of a successful actor verification.
//!
//! An entry maps a one-way digest of the credential and the verified identity
//! to the verified actor. The credential itself is never stored. Only a success
//! is cached; a refusal or mismatch leaves no entry. Entries expire after
//! [`TTL`] in memory and [`DISK_TTL`] on disk (see [`super::disk_cache`]), and
//! are dropped from both when a managed call reports a rejected credential.
use super::disk_cache::{self, Lock, Store};
use super::{Authorization, probe};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::process::Output;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(10 * 60);
const DISK_TTL: Duration = Duration::from_secs(5 * 60);
/// Longest a process waits for another process that is verifying the same identity.
const FLIGHT_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) type Key = [u8; 32];

/// How the actor of an authorization was verified, for the identity audit.
#[derive(Serialize)]
pub(super) struct ActorVerification {
    pub cached: bool,
    pub verified_at: String,
    /// A fresh verification, remembered by [`ActorVerification::commit`].
    #[serde(skip)]
    pending: Option<(Key, String)>,
    /// Held until the verification is dropped, so concurrent callers wait for the
    /// commit instead of probing again.
    #[serde(skip)]
    _flight: Option<Flight>,
}

impl ActorVerification {
    /// Remember a fresh verification. Call it only once its `authorized` audit
    /// record is written, so a cached verification was always audited.
    pub(super) fn commit(&self) {
        if let Some((key, actor)) = &self.pending {
            store_at(*key, actor, &self.verified_at, probe::now());
            if let Some(store) = Store::open(true) {
                store.write(
                    &entry_name(key),
                    &DiskEntry {
                        actor: actor.clone(),
                        verified_at: self.verified_at.clone(),
                    },
                );
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct DiskEntry {
    actor: String,
    verified_at: String,
}

fn entry_name(key: &Key) -> String {
    format!("actor-{}", disk_cache::hex(key))
}

/// Held while a missing verification is probed and audited, so concurrent managed
/// calls, in this process and in others, wait for it and reuse the result.
pub(super) struct Flight {
    _local: MutexGuard<'static, ()>,
    _disk: Option<Lock>,
}

struct Entry {
    actor: String,
    verified_at: String,
    stored: Instant,
}

static CACHE: LazyLock<Mutex<BTreeMap<Key, Entry>>> = LazyLock::new(Default::default);
static VERIFYING: Mutex<()> = Mutex::new(());

/// Take the single-flight for a missing verification. The cross-process lock is
/// best effort: when it cannot be taken in time the caller probes unguarded.
/// Different identities rarely wait for each other: the key's first byte picks one
/// of 256 locks. A lock per key would leave a file behind for every expired token.
pub(super) fn single_flight(auth: &Authorization) -> Flight {
    let local = VERIFYING.lock().unwrap_or_else(|e| e.into_inner());
    let name = format!("verify-{}", disk_cache::hex(&key(auth)[..1]));
    let disk = Store::open(true).and_then(|store| store.lock(&name, FLIGHT_TIMEOUT).ok());
    Flight {
        _local: local,
        _disk: disk,
    }
}

/// Digest of everything the verification depends on. A human profile is bound to
/// its expected login; an App profile also to its id, slug and (when repo-scoped)
/// the installation repository it was checked against. The audit state root is
/// included so a cached-verification note only refers to a verification recorded
/// in the same audit log.
pub(super) fn key(auth: &Authorization) -> Key {
    let profile = &auth.selection.profile;
    let target = &auth.selection.target;
    let state = super::state_home().unwrap_or_default();
    let mut digest = Sha256::new();
    for part in [
        "forge-identity-actor-verification-v1",
        &auth.token,
        &state.to_string_lossy(),
        &auth.selection.principal,
        &target.host,
        profile.expected_login.as_deref().unwrap_or(""),
        profile.app_slug.as_deref().unwrap_or(""),
        &profile
            .expected_app_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        if profile.app_slug.is_some() {
            &target.repo
        } else {
            ""
        },
    ] {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    digest.finalize().into()
}

fn lookup_at(key: &Key, now: Instant) -> Option<(String, String)> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, entry| now.saturating_duration_since(entry.stored) < TTL);
    cache
        .get(key)
        .map(|entry| (entry.actor.clone(), entry.verified_at.clone()))
}

fn store_at(key: Key, actor: &str, verified_at: &str, now: Instant) {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key,
        Entry {
            actor: actor.to_owned(),
            verified_at: verified_at.to_owned(),
            stored: now,
        },
    );
}

/// The verified actor and its verification time while the entry is fresh.
pub(super) fn lookup(auth: &Authorization) -> Option<(String, ActorVerification)> {
    let key = key(auth);
    let (actor, verified_at) = lookup_at(&key, probe::now()).or_else(|| {
        let entry: DiskEntry = Store::open(false)?.read(&entry_name(&key), DISK_TTL)?;
        Some((entry.actor, entry.verified_at))
    })?;
    Some((
        actor,
        ActorVerification {
            cached: true,
            verified_at,
            pending: None,
            _flight: None,
        },
    ))
}

/// Report a successful probe. It is cached only when the caller commits it.
pub(super) fn fresh(auth: &Authorization, flight: Option<Flight>) -> ActorVerification {
    ActorVerification {
        cached: false,
        verified_at: jiff::Timestamp::now().to_string(),
        pending: Some((key(auth), auth.actor.clone())),
        _flight: flight,
    }
}

impl Authorization {
    /// Drop the cached verification when a managed call shows the provider rejected
    /// this credential (HTTP 401/403), so the next call verifies the actor again.
    pub fn observe_output(&self, output: &Output) {
        if output.status.success() || !(rejected(&output.stderr) || rejected(&output.stdout)) {
            return;
        }
        let key = key(self);
        CACHE.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        if let Some(store) = Store::open(false) {
            store.remove(&entry_name(&key));
        }
    }
}

/// `gh` reports a rejection as `(HTTP 401)`, `HTTP 403: ...` or an `HTTP/2 403` status line.
fn rejected(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    ["401", "403"].iter().any(|code| {
        text.contains(&format!("HTTP {code}"))
            || text
                .lines()
                .any(|line| line.starts_with("HTTP/") && line.split(' ').nth(1) == Some(code))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::EnvGuard;
    use pretty_assertions::{assert_eq, assert_ne};

    #[test]
    fn an_entry_expires_after_the_ttl() {
        let key = [7; 32];
        let start = probe::now();
        store_at(key, "account-a", "2026-01-01T00:00:00Z", start);
        assert_eq!(
            lookup_at(&key, start + TTL - Duration::from_secs(1)),
            Some(("account-a".to_owned(), "2026-01-01T00:00:00Z".to_owned()))
        );
        assert_eq!(lookup_at(&key, start + TTL), None);
    }

    fn auth(
        token: &str,
        host: &str,
        repo: &str,
        login: Option<&str>,
        app: Option<(&str, u64)>,
    ) -> Authorization {
        use super::super::{Operation, Profile, Selection, Target};
        Authorization {
            selection: Selection {
                principal: "fixture".to_owned(),
                target: Target::new(host, repo).unwrap(),
                operation: Operation::ApiRead,
                profile_id: "fixture".to_owned(),
                matched_rule: "fixture".to_owned(),
                profile: Profile {
                    expected_login: login.map(str::to_owned),
                    expected_app_id: app.map(|(_, id)| id),
                    app_slug: app.map(|(slug, _)| slug.to_owned()),
                    credential: "fixture".to_owned(),
                    commit_name: "Fixture".to_owned(),
                    commit_email: "fixture@example.invalid".to_owned(),
                    signing_fingerprint: "fixture".to_owned(),
                    operations: vec![Operation::ApiRead],
                },
                session_binding: None,
            },
            actor: login.unwrap_or("fixture-app[bot]").to_owned(),
            token: token.to_owned(),
            policy_digest: "fixture".to_owned(),
        }
    }

    #[test]
    fn response_keys_isolate_hosts_profiles_pages_and_projections() {
        use super::super::{Operation, responses::Key};
        let mut auth = auth(
            "fixture",
            "github.com",
            "example/widget",
            Some("reader"),
            None,
        );
        let page = "repos/example/widget/pulls/1/files?page=1";
        let key = Key::get(&auth, page, ".name").unwrap();
        assert!(key != Key::get(&auth, page, ".sha").unwrap());
        assert!(
            key != Key::get(&auth, "repos/example/widget/pulls/1/files?page=2", ".name").unwrap()
        );
        auth.selection.target.host = "example.invalid:8443".into();
        assert!(key != Key::get(&auth, page, ".name").unwrap());
        auth.selection.target.host = "github.com".into();
        auth.selection.profile_id = "other".into();
        assert!(key != Key::get(&auth, page, ".name").unwrap());
        auth.selection.operation = Operation::ApiWrite;
        assert!(Key::get(&auth, page, ".name").is_none());
    }

    /// Keep the on-disk cache of these tests out of the real state directory.
    fn isolated_state(lock: &nils_test_support::GlobalStateLock) -> (tempfile::TempDir, EnvGuard) {
        let state = tempfile::tempdir().unwrap();
        let guard = EnvGuard::set(lock, "XDG_STATE_HOME", state.path().to_str().unwrap());
        (state, guard)
    }

    fn reused(stored: &Authorization, other: &Authorization) -> bool {
        fresh(stored, None).commit();
        lookup(other).is_some()
    }

    #[test]
    fn a_verification_is_reused_only_for_the_same_credential_host_and_login() {
        let lock = nils_test_support::GlobalStateLock::new();
        let _state = isolated_state(&lock);
        let base = auth("unit-human-token", "github.com", "o/r", Some("alice"), None);
        assert!(reused(&base, &base));
        for different in [
            auth(
                "unit-human-token-2",
                "github.com",
                "o/r",
                Some("alice"),
                None,
            ),
            auth(
                "unit-human-token",
                "ghe.example.com",
                "o/r",
                Some("alice"),
                None,
            ),
            auth("unit-human-token", "github.com", "o/r", Some("bob"), None),
        ] {
            assert!(!reused(&base, &different));
        }
        // A human credential is not repository scoped.
        assert!(reused(
            &base,
            &auth(
                "unit-human-token",
                "github.com",
                "o/other",
                Some("alice"),
                None
            )
        ));
    }

    #[test]
    fn an_app_verification_is_bound_to_its_slug_id_and_checked_repository() {
        let lock = nils_test_support::GlobalStateLock::new();
        let _state = isolated_state(&lock);
        let base = auth(
            "unit-app-token",
            "github.com",
            "o/r",
            None,
            Some(("app-a", 1)),
        );
        assert!(reused(&base, &base));
        for different in [
            auth(
                "unit-app-token",
                "github.com",
                "o/r",
                None,
                Some(("app-b", 1)),
            ),
            auth(
                "unit-app-token",
                "github.com",
                "o/r",
                None,
                Some(("app-a", 2)),
            ),
            auth(
                "unit-app-token",
                "github.com",
                "o/other",
                None,
                Some(("app-a", 1)),
            ),
        ] {
            assert!(!reused(&base, &different));
        }
    }

    #[test]
    fn a_rate_limit_reading_is_bound_to_credential_principal_and_host() {
        use super::super::quota_cache::QuotaScope;
        let name = |token: &str, host: &str, principal: &str| {
            let mut a = auth(token, host, "o/r", Some("alice"), None);
            a.selection.principal = principal.to_owned();
            QuotaScope::new(&a.selection, token).name().to_owned()
        };
        let base = name("unit-token", "github.com", "one");
        assert_eq!(base, name("unit-token", "github.com", "one"));
        for different in [
            name("unit-token-2", "github.com", "one"),
            name("unit-token", "ghe.example.com", "one"),
            name("unit-token", "github.com", "two"),
        ] {
            assert_ne!(base, different);
        }
        assert!(!base.contains("unit-token"));
    }

    #[test]
    fn only_a_provider_rejection_counts_as_rejected() {
        assert!(rejected(b"gh: Bad credentials (HTTP 401)"));
        assert!(rejected(
            b"HTTP 403: Resource not accessible (https://api.github.com/graphql)"
        ));
        assert!(rejected(b"HTTP/2.0 403 Forbidden\r\n\r\n"));
        assert!(!rejected(b"gh: Not Found (HTTP 404)"));
        assert!(!rejected(b"build 4013 finished"));
    }
}
