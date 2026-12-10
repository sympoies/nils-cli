//! Provider call ceiling and low core-budget stop for the designated-review
//! gate (sympoies/nils-cli#4568). Every fixture is a hermetic `gh` stub.
use super::*;
use pretty_assertions::assert_eq;

const DECLARATION_FILE: &str = "docs/test-changes.md";

fn calls(stub: &StubEnv) -> Vec<String> {
    fs::read_to_string(stub.tempdir.path().join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Content and blob documents for one immutable source image.
fn write_image(root: &std::path::Path, name: &str, source: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha1::{Digest, Sha1};
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", source.len()));
    hash.update(source.as_bytes());
    let sha = format!("{:x}", hash.finalize());
    fs::write(
        root.join(format!("{name}.json")),
        json!({"type":"file", "sha":sha, "size":source.len()}).to_string(),
    )
    .unwrap();
    fs::write(
        root.join(format!("{sha}.json")),
        json!({"sha":sha, "size":source.len(), "encoding":"base64", "content":STANDARD.encode(source)})
            .to_string(),
    )
    .unwrap();
    sha
}

/// A finally-approved PR that changes `count` ordinary source files and keeps
/// its test-change declaration in a committed file, so `check` validates the
/// declaration before the review gate.
fn large_approved_fixture(count: usize) -> StubEnv {
    let stub = fixture(
        HEAD,
        &records(handoff(None), Some(HEAD)),
        vec![review(HEAD, "pass")],
    );
    let root = stub.tempdir.path().to_path_buf();
    write_image(&root, "base-content", "value = 1");
    let head = write_image(&root, "head-content", "value = 2");
    let declaration = write_image(&root, "declaration-content", "");
    let mut files = vec![json!({"filename":DECLARATION_FILE, "status":"added",
        "sha":declaration, "additions":0, "deletions":0})];
    files.extend((0..count).map(|n| {
        json!({"filename":format!("src/module{n:03}.py"), "status":"modified", "sha":head,
            "additions":1, "deletions":1, "patch":"@@ -1 +1 @@\n-value = 1\n+value = 2"})
    }));
    super::test_integrity::write_files(&stub, &files);
    let metadata = root.join("integrity.json");
    fs::write(
        &metadata,
        json!({"head":HEAD, "base":OLD, "author":"contributor",
            "body":format!("## Test changes\n\nDeclaration file: {DECLARATION_FILE}\n"),
            "changed_files":files.len()})
        .to_string(),
    )
    .unwrap();
    let view = root.join("view.json");
    fs::write(
        &view,
        json!({"number":7,"url":"https://github.com/acme/widgets/pull/7","state":"OPEN",
            "isDraft":false,"title":"example","headRefName":"feat/example","headRefOid":HEAD,
            "headRepository":{"name":"widgets"},"baseRefName":"main","mergeable":"MERGEABLE",
            "mergedAt":"","mergeCommit":null,"labels":[],
            "body":format!("## Test changes\n\nDeclaration file: {DECLARATION_FILE}\n"),
            "closingIssuesReferences":[]})
        .to_string(),
    )
    .unwrap();
    write_image_batches(&stub);
    stub.env("TEST_INTEGRITY_FILES_DIR", root.to_string_lossy())
        .env("TEST_INTEGRITY_METADATA", metadata.to_string_lossy())
        .env("TEST_PR_VIEW", view.to_string_lossy())
}

#[test]
fn large_finally_approved_check_reads_each_file_page_and_comparison_once() {
    let stub = large_approved_fixture(250);
    let output = check(&stub, HEAD);
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    assert_eq!(parse_envelope(&output.stdout)["data"]["status"], "reviewed");
    let calls = calls(&stub);
    let file_reads = calls
        .iter()
        .filter(|call| call.contains("/pulls/7/files?"))
        .count();
    // Declaration file and comparison metadata (3 + 3 pages) plus 3 patch
    // pages; never one read per file.
    assert_eq!(file_reads, 9, "{calls:#?}");
    // Two subject reads bracket the one comparison; admission re-reads the
    // subject once instead of repeating the comparison.
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.contains("author: .user.login"))
            .count(),
        3
    );
    // 2528 before sympoies/nils-cli#4568 and 1021 before sympoies/nils-cli#4592,
    // when four content and blob reads per source file dominated; the images
    // now arrive in one read per batch.
    assert_eq!(calls.len(), 31, "{calls:#?}");
}

/// Image batch size of the test-change comparison (one GraphQL read).
const IMAGE_BATCH: usize = 25;

/// Answer every batched image read of `large_approved_fixture`: each base image
/// is `value = 1` and each head image `value = 2`, keyed by batch size.
fn write_image_batches(stub: &StubEnv) {
    use sha1::{Digest, Sha1};
    let entry = |text: &str| {
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", text.len()));
        hash.update(text.as_bytes());
        json!({"mode":33188, "type":"blob", "oid":format!("{:x}", hash.finalize()),
            "object":{"byteSize":text.len(), "isBinary":false, "isTruncated":false, "text":text}})
    };
    for size in 1..=IMAGE_BATCH {
        let side = |text: &str| {
            (0..size)
                .map(|n| (format!("f{n}"), entry(text)))
                .collect::<serde_json::Map<_, _>>()
        };
        fs::write(
            stub.tempdir.path().join(format!("images-{size}.json")),
            json!({"data":{"repository":{"base":side("value = 1"), "head":side("value = 2")}}})
                .to_string(),
        )
        .unwrap();
    }
}

/// sympoies/nils-cli#4592: a 283-file PR made four REST image reads per
/// modified source file (about 1,150 sequential calls, far past a caller's
/// 115 s timeout and still under the call ceiling). The images now arrive in
/// one batched read per `IMAGE_BATCH` files.
#[test]
fn large_pr_check_and_inspect_read_source_images_in_batches() {
    for command in [
        &["check", "7", "--expected-head", HEAD][..],
        &["inspect", "7"],
    ] {
        let stub = large_approved_fixture(283);
        let mut args = vec![
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
        ];
        args.extend_from_slice(command);
        let output = run_forge_cli(&stub, &args);
        assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
        assert_eq!(parse_envelope(&output.stdout)["data"]["status"], "reviewed");
        let calls = calls(&stub);
        let content_reads = calls
            .iter()
            .filter(|call| call.contains("/contents/src/"))
            .count();
        assert_eq!(content_reads, 0, "{command:?}");
        let batches = calls
            .iter()
            .filter(|call| call.contains("ForgeTestChangeImages"))
            .count();
        assert_eq!(batches, 283usize.div_ceil(IMAGE_BATCH), "{command:?}");
        assert!(calls.len() < 60, "{command:?}: {}", calls.len());
    }
}

/// The wall-clock budget refuses the next provider call once it elapsed, so a
/// slow provider ends with a typed refusal instead of silence.
#[test]
fn elapsed_time_budget_stops_with_a_stable_refusal() {
    let stub = large_approved_fixture(29).env("FORGE_CLI_MAX_PROVIDER_SECONDS", "0");
    let output = check(&stub, HEAD);
    assert_refusal(&output, 69, "provider_time_budget_exhausted");
    let detail = parse_envelope(&output.stdout)["error"]["details"]["detail"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        detail.starts_with("calls=0; elapsed_s=0; budget_s=0; env=FORGE_CLI_MAX_PROVIDER_SECONDS;"),
        "{detail}"
    );
    assert!(calls(&stub).is_empty());
}

/// A small PR (29 source files) is bounded by the same shape: one metadata
/// and one patch page, one comparison, and two batched image reads. Before
/// sympoies/nils-cli#4568 the comparison ran twice with one single-file read
/// per source file (about ten calls per file); before sympoies/nils-cli#4592
/// each source file still cost four image reads (131 calls).
#[test]
fn small_finally_approved_check_makes_one_comparison() {
    let stub = large_approved_fixture(29);
    let output = check(&stub, HEAD);
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    let calls = calls(&stub);
    let file_reads = calls
        .iter()
        .filter(|call| call.contains("/pulls/7/files?"))
        .count();
    assert_eq!(file_reads, 3, "{calls:#?}");
    let content_reads = calls
        .iter()
        .filter(|call| call.contains("/contents/src/"))
        .count();
    assert_eq!(content_reads, 0, "{calls:#?}");
    assert_eq!(calls.len(), 17, "{calls:#?}");
}

#[test]
fn call_ceiling_stops_large_comparison_with_a_stable_refusal() {
    let stub = large_approved_fixture(250).env("FORGE_CLI_MAX_PROVIDER_CALLS", "20");
    let output = check(&stub, HEAD);
    assert_refusal(&output, 69, "provider_call_budget_exhausted");
    let error = &parse_envelope(&output.stdout)["error"];
    assert_eq!(error["code"], "provider_call_budget_exhausted");
    assert_eq!(
        error["details"]["detail"],
        "calls=20; ceiling=20; env=FORGE_CLI_MAX_PROVIDER_CALLS; retryable=false"
    );
    assert_eq!(calls(&stub).len(), 20);
}

/// A provider whose ledger pagination never reaches a terminal page: every
/// page reports another one behind a fresh cursor.
fn endless_pagination_stub() -> StubEnv {
    let stub = StubEnv::new();
    let log = stub.tempdir.path().join("calls.log");
    let view = json!({"number":7,"url":"https://github.com/acme/widgets/pull/7","state":"OPEN",
        "isDraft":false,"title":"example","headRefName":"feat/example","headRefOid":HEAD,
        "headRepository":{"name":"widgets"},"baseRefName":"main","mergeable":"MERGEABLE",
        "mergedAt":"","mergeCommit":null,"labels":[],"body":"","closingIssuesReferences":[]});
    let script = format!(
        r#"#!/bin/sh
echo "$*" >> "{log}"
case "$1 $2" in
  "pr view") cat <<'JSON'
{view}
JSON
    exit 0 ;;
  "api graphql")
    page=$(wc -l < "{log}")
    printf '{{"data":{{"viewer":{{"login":"review-app[bot]"}},"repository":{{"pullRequest":{{"headRefOid":"{HEAD}","comments":{{"nodes":[],"pageInfo":{{"hasNextPage":true,"endCursor":"cursor-%s"}}}},"reviews":{{"nodes":[],"pageInfo":{{"hasNextPage":true,"endCursor":"cursor-%s"}}}}}}}}}}}}\n' "$page" "$page"
    exit 0 ;;
esac
exit 99
"#,
        log = log.display()
    );
    stub.gh_stub(&script)
        .env("AGENT_SESSION_ID", "worker-session")
        .env("FORGE_CLI_MAX_PROVIDER_CALLS", "25")
}

#[test]
fn never_terminating_provider_pagination_hits_the_ceiling() {
    let stub = endless_pagination_stub();
    let output = check(&stub, HEAD);
    assert_refusal(&output, 69, "provider_call_budget_exhausted");
    let calls = calls(&stub);
    assert_eq!(calls.len(), 25, "{calls:#?}");
    // Each page asked for a new cursor: the ceiling, not a repeated page, ends it.
    assert!(calls[2..].iter().all(|call| call.contains("after=cursor-")));
}

#[test]
fn low_core_remaining_stops_before_any_repository_call() {
    let stub = StubEnv::new();
    let log = stub.tempdir.path().join("calls.log");
    let script = format!(
        r#"#!/bin/sh
echo "$*" >> "{log}"
if [ "$1 $2" = "api rate_limit" ]; then
  echo '{{"resources":{{"core":{{"limit":5000,"remaining":10,"reset":1767225600}},"graphql":{{"limit":5000,"remaining":4000,"reset":1767225600}}}}}}'
  exit 0
fi
exit 99
"#,
        log = log.display()
    );
    let stub = stub
        .gh_stub(&script)
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on")
        .env("AGENT_SESSION_ID", "worker-session");
    for command in [
        &["check", "7", "--expected-head", HEAD][..],
        &["inspect", "7"],
    ] {
        let mut args = vec![
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
        ];
        args.extend_from_slice(command);
        let output = run_forge_cli(&stub, &args);
        assert_refusal(&output, 69, "provider_rate_limit_low");
        let error = &parse_envelope(&output.stdout)["error"];
        assert_eq!(
            error["details"]["detail"],
            "remaining=10; floor=1000; reset=1767225600; env=FORGE_CLI_CORE_MIN_REMAINING; retryable=true"
        );
    }
    let calls = calls(&stub);
    assert!(
        calls.iter().all(|call| call == "api rate_limit"),
        "{calls:#?}"
    );
}

#[test]
fn ordinary_finally_approved_check_call_count_is_pinned() {
    let stub = fixture(
        HEAD,
        &records(handoff(None), Some(HEAD)),
        vec![review(HEAD, "pass")],
    );
    let output = check(&stub, HEAD);
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    let calls = calls(&stub);
    assert_eq!(calls.len(), 8, "{calls:#?}");
}

/// A live `pr merge` gates on the designated review, then re-checks it just
/// before merging. The merge-only provider calls are scripted here and every
/// other call reaches the handoff fixture; `provider-calls.log` records each
/// provider call the command makes.
fn large_approved_merge_fixture(count: usize) -> StubEnv {
    let stub = large_approved_fixture(count);
    let root = stub.tempdir.path().to_path_buf();
    fs::rename(root.join("gh"), root.join("handoff-gh")).unwrap();
    // Merge verifies branch dependencies against the head repository.
    let view = root.join("view.json");
    let mut pr: Value = serde_json::from_str(&fs::read_to_string(&view).unwrap()).unwrap();
    pr["headRepository"]["nameWithOwner"] = json!("acme/widgets");
    fs::write(&view, pr.to_string()).unwrap();
    let checks = r#"[{"name":"ci","bucket":"pass","state":"COMPLETED","isRequired":true}]"#;
    let policy = r#"{"data":{"repository":{"mergeQueue":null,"issues":{"nodes":[]},"pullRequest":{"id":"PR_node7","isInMergeQueue":false}}}}"#;
    let threads = json!({"data":{"repository":{"pullRequest":{"headRefOid":HEAD,
        "reviewThreads":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}});
    let repo = json!({"name":"widgets","owner":{"login":"acme"},
        "url":"https://github.com/acme/widgets","defaultBranchRef":{"name":"main"},
        "mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":true});
    let merge = format!(
        r#"#!/bin/sh
case "$1 $2" in
  "repo view") echo '{repo}'; exit 0 ;;
  "pr checks") echo '{checks}'; exit 0 ;;
  "pr merge") touch "{root}/merged"; exit 0 ;;
  "api --paginate") echo '[[]]'; exit 0 ;;
  "pr view") case "$*" in
    *"--json mergeCommit "*) echo '{{"mergeCommit":{{"oid":"merge456"}}}}'; exit 0 ;;
    esac ;;
  "api graphql") case "$*" in
    *ForgeHoldConfig*) echo '{{"data":{{"repository":{{"object":null}}}}}}'; exit 0 ;;
    *ForgeMergePolicy*) echo '{policy}'; exit 0 ;;
    *"reviewThreads(first: 100"*) echo '{threads}'; exit 0 ;;
    esac ;;
esac
exec "{root}/handoff-gh" "$@"
"#,
        root = root.display(),
    );
    let merge = stub.write_gate_stub(&merge);
    fs::rename(&merge, root.join("merge-gh")).unwrap();
    stub.write_stub(
        "gh",
        &format!(
            "#!/bin/sh\necho \"$*\" >> \"{root}/provider-calls.log\"\nexec \"{root}/merge-gh\" \"$@\"\n",
            root = root.display()
        ),
    );
    stub
}

#[test]
fn large_finally_approved_live_merge_runs_one_comparison() {
    use crate::integration::pr_merge::make_github_repo;
    use crate::integration::support::run_forge_cli_in;
    let repo = make_github_repo(None);
    let stub = large_approved_merge_fixture(250);
    let output = run_forge_cli_in(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "merge",
            "7",
            "--keep-branch",
        ],
        Some(&repo.path().join("repo")),
    );
    assert_eq!(
        output.code,
        0,
        "{} {} {:#?}",
        output.stdout,
        output.stderr,
        calls(&stub)
    );
    assert!(stub.tempdir.path().join("merged").exists());
    let calls = calls(&stub);
    let file_reads = calls
        .iter()
        .filter(|call| call.contains("/pulls/7/files?"))
        .count();
    // The pre-merge recheck reuses the gate's comparison: the same file pages
    // as `check`, never a second comparison.
    assert_eq!(file_reads, 9, "{calls:#?}");
    // Two subject reads bracket the gate's comparison; the recheck re-reads
    // the subject once to confirm it is unchanged before reusing it.
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.contains("author: .user.login"))
            .count(),
        3
    );
    let provider_calls =
        fs::read_to_string(stub.tempdir.path().join("provider-calls.log")).unwrap();
    // About 2040 before the recheck reused the comparison, past the default
    // ceiling of 2000, so a live merge of this PR was refused; 1042 before the
    // source images were read in batches (sympoies/nils-cli#4592).
    assert_eq!(provider_calls.lines().count(), 52, "{provider_calls}");
}
