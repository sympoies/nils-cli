//! Forward compatibility of credential kinds: a policy written for a newer toolchain
//! stays usable for principals that never select the new kind.
use nils_common::forge_identity::{Operation, Policy, Target};
use pretty_assertions::assert_eq;

const FIXTURE: &str = include_str!("../fixtures/identity/policy.toml");
const FUTURE_CREDENTIAL: &str = "\n[credentials.future-cred]\nkind = \"quantum_token\"\nsecret_ref = \"CANARY_NEVER_OUTPUT_11\"\n\n[profiles.future]\nexpected_login = \"future\"\ncredential = \"future-cred\"\ncommit_name = \"Example Future\"\ncommit_email = \"future@example.invalid\"\nsigning_fingerprint = \"CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC\"\noperations = [\"api_read\", \"git_read\"]\n\n[principals.futurist]\nprofiles = [\"future\"]\ndefault_profile = \"future\"\ndefault_repositories = [\"github.com/sandbox/widget\"]\n";

fn widget() -> Target {
    Target::new("github.com", "sandbox/widget").unwrap()
}

fn with_future_credential() -> String {
    // The new credential's table sits before the first fixture table so its keys stay
    // in its own table.
    FIXTURE.replacen(
        "version = 1\n",
        &format!("version = 1\n{FUTURE_CREDENTIAL}"),
        1,
    )
}

#[test]
fn unknown_credential_kind_is_refused_only_when_selected() {
    let policy = Policy::parse(&with_future_credential()).unwrap();

    let normal = policy
        .resolve("contributor", &widget(), None, Operation::ApiRead)
        .unwrap();
    assert_eq!(normal.profile_id, "account-a");

    let error = policy
        .resolve("futurist", &widget(), None, Operation::ApiRead)
        .unwrap_err();
    assert_eq!(error.code, "identity_credential_kind_unsupported");
    let message = error.to_string();
    assert!(message.contains("future-cred"), "{message}");
    assert!(message.contains("quantum_token"), "{message}");
    assert!(!message.contains("CANARY_NEVER_OUTPUT_11"), "{message}");
}

#[test]
fn invalid_policy_error_names_the_failing_table_and_key_without_values() {
    for (bad, expected) in [
        (
            FIXTURE.replace(
                "commit_name = \"Example Contributor A\"",
                "commit_name = \"Example Contributor A\"\ncommit_nmae = \"CANARY_NEVER_OUTPUT_12\"",
            ),
            "profiles.account-a",
        ),
        (
            FIXTURE.replace(
                "user = \"account-b\"",
                "user = \"account-b\"\nuesr = \"CANARY_NEVER_OUTPUT_12\"",
            ),
            "credentials.account-b",
        ),
        (
            FIXTURE.replace("operations = [\"api_read\", \"api_write\", \"git_read\", \"git_push\", \"commit\"]\n\n", "operations = \"CANARY_NEVER_OUTPUT_12\"\n\n"),
            "operations",
        ),
    ] {
        let error = Policy::parse(&bad).unwrap_err();
        assert_eq!(error.code, "identity_policy_invalid");
        let message = error.to_string();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("CANARY_NEVER_OUTPUT_12"), "{message}");
    }
}

#[test]
fn unknown_keys_in_known_credential_kinds_still_fail() {
    let error = Policy::parse(&FIXTURE.replace(
        "name = \"FIXTURE_ACCOUNT_A_CREDENTIAL\"",
        "name = \"FIXTURE_ACCOUNT_A_CREDENTIAL\"\nnmae = \"x\"",
    ))
    .unwrap_err();
    assert_eq!(error.code, "identity_policy_invalid");
    assert!(error.to_string().contains("credentials.account-a"));
}
