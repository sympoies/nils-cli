use super::*;
use agent_workflow_primitives::review_risk::POLICY_PATH;
use base64::{Engine, engine::general_purpose::STANDARD};
use forge_cli::ops::review_state::{
    ReviewStateRecord, sha256_digest,
    tier::{RiskTier, TierEvidence},
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

const ORIGINAL_TIP: &str = "1111111111111111111111111111111111111111";
const CURRENT_TIP: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "3333333333333333333333333333333333333333";
const BLOB: &str = "4444444444444444444444444444444444444444";
const POLICY: &str = "docs = ['docs/**']\n";
const DOC: &str = "docs/guide.md";
pub(super) const EXECUTABLE_GATE: (&str, &str) = ("docs/gate.md", "#!/bin/sh\nexit 1\n");
pub(super) const SYMLINK_TEST: (&str, &str) = ("tests/queue.rs", "../src/queue.rs");

pub(super) fn with_original_tier(receipt: ReviewStateRecord) -> ReviewStateRecord {
    receipt
        .with_tier(Some(TierEvidence {
            calculated: RiskTier::Low,
            effective: RiskTier::Low,
            policy_commit: ORIGINAL_TIP.into(),
            policy_digest: sha256_digest(POLICY.as_bytes()),
            base: BASE.into(),
            merge_base: BASE.into(),
            production_lines: 0,
            reason: "docs_or_additive_tests".into(),
            raised: None,
            exemption: None,
            review: None,
            review_loop: false,
        }))
        .unwrap()
}

// The already-recorded receipt used the same policy and comparison as the
// retry. Only the provider's default tip advanced.
pub(super) fn with_current_policy(script: &str, head: &str) -> String {
    with_policy(script, head, Some(POLICY), None)
}

pub(super) fn with_policy(
    script: &str,
    head: &str,
    policy: Option<&str>,
    config: Option<&str>,
) -> String {
    with_files(script, head, policy, config, &[])
}

fn blob(source: &str) -> String {
    format!(
        "{:x}",
        Sha1::digest(format!("blob {}\0{source}", source.len()))
    )
}

pub(super) fn changed(before: &[(&str, &str)], files: &[(&str, &str)]) -> Vec<Value> {
    if before.is_empty() && files.is_empty() {
        return vec![
            json!({"filename":DOC,"status":"added","sha":BLOB,"additions":1,"deletions":0}),
        ];
    }
    let mut rows = Vec::new();
    for &(path, source) in files {
        if before.contains(&(path, source)) {
            continue;
        }
        let modified = before.iter().any(|(old, _)| *old == path);
        rows.push(
            json!({"filename":path,"status":if modified {"modified"} else {"added"},
            "sha":blob(source),"additions":1,"deletions":usize::from(modified)}),
        );
    }
    for &(path, source) in before {
        if files.iter().any(|(new, _)| *new == path) {
            continue;
        }
        let hash = blob(source);
        if let Some(row) = rows
            .iter_mut()
            .find(|r| r["status"] == "added" && r["sha"] == hash)
        {
            row["status"] = "renamed".into();
            row["previous_filename"] = path.into();
        } else {
            rows.push(
                json!({"filename":path,"status":"removed","sha":hash,"additions":0,"deletions":1}),
            );
        }
    }
    rows
}

pub(super) fn with_files(
    script: &str,
    head: &str,
    policy: Option<&str>,
    config: Option<&str>,
    files: &[(&str, &str)],
) -> String {
    with_trees(script, head, policy, config, &[], files)
}

pub(super) fn with_trees(
    script: &str,
    head: &str,
    policy: Option<&str>,
    config: Option<&str>,
    before: &[(&str, &str)],
    files: &[(&str, &str)],
) -> String {
    let mut entries = Vec::new();
    let mut provider_data = Vec::new();
    for (path, source) in [(POLICY_PATH, policy), (".forge-cli.toml", config)] {
        let Some(source) = source else { continue };
        let hash = format!(
            "{:x}",
            Sha1::digest(format!("blob {}\0{source}", source.len()))
        );
        entries.push(json!({"path":path,"mode":"100644","type":"blob","sha":hash}));
        provider_data.push((
            format!("contents/{path}?ref={CURRENT_TIP}"),
            json!({"type":"file","size":source.len(),"sha":hash}),
        ));
        provider_data.push((format!("git/blobs/{hash}"),json!({"size":source.len(),"sha":hash,"encoding":"base64","content":STANDARD.encode(source)})));
    }
    let tree = |sha, entries: Value| json!({"sha":sha,"tree":entries,"truncated":false});
    let entry =
        |path: &str, sha: &str| json!({"path":path,"mode":"100644","type":"blob","sha":sha});
    let rows = changed(before, files);
    let mut entries_for = |revision: &str, paths: &[(&str, &str)]| {
        paths.iter().map(|&(path, source)| {
            let hash = blob(source);
            provider_data.push((
                format!("contents/{path}?ref={revision}"),
                json!({"type":"file","size":source.len(),"sha":hash}),
            ));
            provider_data.push((format!("git/blobs/{hash}"),json!({"size":source.len(),"sha":hash,"encoding":"base64","content":STANDARD.encode(source)})));
            let mut file = entry(path, &hash);
            match (path, source) {
                EXECUTABLE_GATE => file["mode"] = "100755".into(),
                SYMLINK_TEST => file["mode"] = "120000".into(),
                _ => {}
            }
            file
        }).collect::<Vec<_>>()
    };
    let base_tree = entries_for(BASE, before);
    let mut head_tree = entries_for(head, files);
    if before.is_empty() && files.is_empty() {
        head_tree.push(entry(DOC, BLOB));
    }
    provider_data.extend([
        (
            "git/ref/heads/stable".into(),
            json!({"ref":"refs/heads/stable","object":{"sha":CURRENT_TIP}}),
        ),
        (
            format!("git/trees/{CURRENT_TIP}?recursive=1"),
            tree(CURRENT_TIP, json!(entries)),
        ),
        (
            format!("git/trees/{BASE}?recursive=1"),
            tree(BASE, json!(base_tree)),
        ),
        (
            format!("git/trees/{head}?recursive=1"),
            tree(head, json!(head_tree)),
        ),
        (format!("compare/{BASE}...{head}"), json!({"sha":BASE})),
        (
            "pulls/7".into(),
            json!({"head":head,"base":BASE,"author":"contributor","body":"","changed_files":rows.len()}),
        ),
        (
            "pulls/7/files?per_page=100&page=1".into(),
            json!(rows),
        ),
    ]);
    let mut cases = format!(
        "  \"api repos/acme/widgets/pulls/7 --jq .base.sha\") echo {BASE}; exit 0 ;;\n  \"api repos/acme/widgets/pulls/7 --jq .head.sha\") echo {head}; exit 0 ;;\n"
    );
    cases.push_str(
        "  \"api repos/acme/widgets/pulls/7 --jq .user.login\") echo contributor; exit 0 ;;\n",
    );
    for (endpoint, value) in provider_data {
        cases.push_str(&format!(
            "  \"api repos/acme/widgets/{endpoint}\"|\"api repos/acme/widgets/{endpoint} \"*) cat <<'JSON'\n{value}\nJSON\n    exit 0 ;;\n"
        ));
    }
    for sha in [CURRENT_TIP, BASE, head] {
        let value = json!({"sha":sha,"tree":{"sha":sha}});
        cases.push_str(&format!(
            "  \"api repos/acme/widgets/git/commits/{sha}\"*) cat <<'JSON'\n{value}\nJSON\n    exit 0 ;;\n"
        ));
    }
    script.replacen(
        "case \"$1 $2\" in\n",
        &format!("case \"$*\" in\n{cases}esac\ncase \"$1 $2\" in\n"),
        1,
    )
}

pub(super) fn assert_read_only(
    stub: StubEnv,
    script: &str,
    input: &Value,
    receipt: &ReviewStateRecord,
) {
    let findings = write_findings(&stub, "retry.json", &input.to_string());
    let stub = stub.gh_stub(&with_current_policy(script, &receipt.expected_head));
    let common = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
    ];
    let observe = [
        "pr",
        "review-loop",
        "observe",
        "7",
        "--expected-head",
        &receipt.expected_head,
        "--expected-state",
        &receipt.record_digest,
        "--findings-file",
        &findings,
    ];
    let dry = run_forge_cli(
        &stub,
        &[common.as_slice(), &["--dry-run"], &observe].concat(),
    );
    let live = run_forge_cli(&stub, &[common.as_slice(), &observe].concat());
    let inspect = run_forge_cli(
        &stub,
        &[common.as_slice(), &["pr", "review-loop", "inspect", "7"]].concat(),
    );
    let dry = parse_envelope(&dry.stdout);
    let live = parse_envelope(&live.stdout);
    let inspect = parse_envelope(&inspect.stdout);
    assert_eq!(dry["data"]["preflight_ok"], true, "{dry}");
    assert_eq!(
        inspect["data"]["state_tip_digest"], receipt.record_digest,
        "{inspect}"
    );
    let log = gh_args_log(&stub);
    assert_eq!(
        (
            dry["data"]["would_append"].as_bool(),
            log.contains("--method POST")
        ),
        (Some(false), false)
    );
    assert_eq!(live["data"]["appended"], false, "{live}");
    assert_eq!(live["data"]["state_tip_digest"], receipt.record_digest);
}
