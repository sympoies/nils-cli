//! `read_fallback`: schema validation, resolution and authorization of the one-hop,
//! read-only fallback principal.
use nils_common::forge_identity::{self as identity, Operation, Policy, Target};
use nils_test_support::{EnvGuard, GlobalStateLock, StubBinDir, prepend_path};
use pretty_assertions::assert_eq;
use std::fs;

const FIXTURE: &str = include_str!("../fixtures/identity/policy.toml");
const READER_TOKEN: &str = "FIXTURE_READER_TOKEN_81";

const READER: &str = r#"
[credentials.reader]
kind = "env"
name = "FIXTURE_READER_CREDENTIAL"
[profiles.reader]
expected_login = "reader"
credential = "reader"
commit_name = "Example Reader"
commit_email = "reader@example.invalid"
signing_fingerprint = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"
operations = ["api_read"]
[principals.reader]
profiles = ["reader"]
default_profile = "reader"
default_repositories = ["github.com/sandbox/widget"]
"#;

fn target(repo: &str) -> Target {
    Target::new("github.com", repo).unwrap()
}

/// The fixture policy plus a read-only `reader` principal that `contributor` falls back to.
fn policy_text() -> String {
    with_contributor_fallback("reader", READER)
}

fn with_contributor_fallback(fallback: &str, extra: &str) -> String {
    FIXTURE.replace(
        "[principals.contributor]\n",
        &format!("[principals.contributor]\nread_fallback = \"{fallback}\"\n"),
    ) + extra
}

fn invalid(text: &str) {
    assert_eq!(
        Policy::parse(text).err().map(|e| e.code),
        Some("identity_policy_invalid"),
        "{text}"
    );
}

#[test]
fn a_valid_mapping_parses_and_resolves_the_fallback_for_a_covered_target() {
    let policy = Policy::parse(&policy_text()).unwrap();
    let selected = policy
        .resolve_read_fallback("contributor", &target("sandbox/widget"), None)
        .unwrap();
    assert_eq!(selected.principal, "reader");
    assert_eq!(selected.profile_id, "reader");
    assert_eq!(selected.operation, Operation::ApiRead);
}

#[test]
fn no_mapping_or_an_uncovered_target_has_no_fallback() {
    let policy = Policy::parse(&policy_text()).unwrap();
    // `reader` has no rule for this repository.
    assert!(
        policy
            .resolve_read_fallback("contributor", &target("sandbox/other"), None)
            .is_none()
    );
    // `coordinator` configures no fallback.
    assert!(
        policy
            .resolve_read_fallback("coordinator", &target("sandbox/widget"), None)
            .is_none()
    );
    assert!(
        policy
            .resolve_read_fallback("unknown", &target("sandbox/widget"), None)
            .is_none()
    );
}

#[test]
fn a_fallback_that_shares_the_primary_credential_for_the_target_is_skipped() {
    let mixed = r#"
[principals.mixed]
profiles = ["account-b", "reader"]
[[rules]]
id = "mixed-org"
principal = "mixed"
org = "github.com/sandbox"
profile = "account-b"
[[rules]]
id = "mixed-widget"
principal = "mixed"
repo = "github.com/sandbox/widget"
profile = "reader"
"#;
    let policy = Policy::parse(&with_contributor_fallback(
        "mixed",
        &format!("{READER}{mixed}"),
    ))
    .unwrap();
    // account-a (primary) against reader: distinct.
    assert_eq!(
        policy
            .resolve_read_fallback("contributor", &target("sandbox/widget"), None)
            .unwrap()
            .profile_id,
        "reader"
    );
    // account-b against account-b: the same credential.
    assert!(
        policy
            .resolve_read_fallback("contributor", &target("sandbox/other"), None)
            .is_none()
    );
}

#[test]
fn invalid_mappings_are_refused() {
    // Itself.
    invalid(&with_contributor_fallback("contributor", READER));
    // Unknown principal.
    invalid(&with_contributor_fallback("missing", READER));
    // A chain: the fallback has a fallback of its own.
    invalid(&with_contributor_fallback(
        "reader",
        &READER.replace(
            "[principals.reader]\n",
            "[principals.reader]\nread_fallback = \"coordinator\"\n",
        ),
    ));
    // The same credential under another profile id.
    invalid(&with_contributor_fallback("coordinator", ""));
    // The same environment credential declared under another id.
    let alias = READER.replace(
        "name = \"FIXTURE_READER_CREDENTIAL\"",
        "name = \"FIXTURE_ACCOUNT_A_CREDENTIAL\"",
    );
    invalid(&with_contributor_fallback("reader", &alias));
}

struct Harness {
    home: tempfile::TempDir,
    bins: StubBinDir,
    policy: identity::LoadedPolicy,
    _env: Vec<EnvGuard>,
    _lock: GlobalStateLock,
}

impl Harness {
    fn new() -> Self {
        let lock = GlobalStateLock::new();
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("forge-cli")).unwrap();
        fs::write(home.path().join("forge-cli/identity.toml"), policy_text()).unwrap();
        let bins = StubBinDir::new();
        bins.write_exe("gh", "#!/bin/sh\nprintf '{\"login\":\"reader\"}'\n");
        let env = vec![
            EnvGuard::set(&lock, "XDG_CONFIG_HOME", home.path().to_str().unwrap()),
            EnvGuard::set(
                &lock,
                "XDG_STATE_HOME",
                home.path().join("state").to_str().unwrap(),
            ),
            EnvGuard::set(&lock, "FORGE_IDENTITY_PRINCIPAL", "contributor"),
            EnvGuard::set(&lock, "FIXTURE_READER_CREDENTIAL", READER_TOKEN),
            prepend_path(&lock, bins.path()),
        ];
        let policy = identity::load().unwrap().unwrap();
        Self {
            home,
            bins,
            policy,
            _env: env,
            _lock: lock,
        }
    }
}

#[test]
fn the_fallback_is_authorized_as_its_own_read_selection_and_audited() {
    let h = Harness::new();
    let widget = target("sandbox/widget");
    let gh = h.bins.path().join("gh");
    let primary = h.policy.select(&widget, None, Operation::ApiRead).unwrap();
    assert_eq!(primary.principal, "contributor");

    let auth = h
        .policy
        .authorize_read_fallback(&widget, None, gh.as_os_str(), &primary)
        .unwrap()
        .unwrap();
    assert_eq!(auth.selection.principal, "reader");
    assert_eq!(auth.selection.operation, Operation::ApiRead);
    assert_eq!(auth.actor, "reader");

    let audit =
        fs::read_to_string(h.home.path().join("state/forge-cli/identity-audit.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["principal"], "reader");
    assert_eq!(records[0]["operation"], "api_read");
    assert_eq!(records[0]["outcome"], "authorized");
    assert!(!audit.contains(READER_TOKEN));
}

#[test]
fn a_write_selection_never_reaches_the_fallback() {
    let h = Harness::new();
    let widget = target("sandbox/widget");
    let gh = h.bins.path().join("gh");
    let primary = h.policy.select(&widget, None, Operation::ApiWrite).unwrap();
    assert!(
        h.policy
            .authorize_read_fallback(&widget, None, gh.as_os_str(), &primary)
            .unwrap()
            .is_none()
    );
    assert!(
        !h.home
            .path()
            .join("state/forge-cli/identity-audit.jsonl")
            .exists()
    );
}
