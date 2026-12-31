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
pub(super) fn write_image(root: &std::path::Path, name: &str, source: &str) -> String {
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

/// Fork point of the approved fixtures: the base branch (`OLD`) moved past it,
/// so a base image read at the base tip instead of the merge base is an
/// unexpected image request.
const MERGE_BASE: &str = "cccccccccccccccccccccccccccccccccccccccc";

/// A finally-approved PR that changes `count` ordinary source files and keeps
/// its test-change declaration in a committed file, so `check` validates the
/// declaration before the review gate.
fn large_approved_fixture(count: usize) -> StubEnv {
    approved_fixture(
        (0..count)
            .map(|n| (format!("src/module{n:03}.py"), None))
            .collect(),
    )
}

/// `large_approved_fixture` over `(path, previous path)` source files; a file
/// with a previous path is a rename.
fn approved_fixture(sources: Vec<(String, Option<String>)>) -> StubEnv {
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
    files.extend(sources.iter().map(|(path, previous)| {
        let mut file = json!({"filename":path, "status":"modified", "sha":head,
            "additions":1, "deletions":1, "patch":"@@ -1 +1 @@\n-value = 1\n+value = 2"});
        if let Some(previous) = previous {
            file["status"] = json!("renamed");
            file["previous_filename"] = json!(previous);
        }
        file
    }));
    super::test_integrity::write_files(&stub, &files);
    write_image_requests(&root, &sources);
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
        .env("TEST_MERGE_BASE", MERGE_BASE)
}

/// The image batches the gh stub answers: base images at the merge base from
/// each file's previous path, head images at the head from its path.
fn write_image_requests(root: &std::path::Path, sources: &[(String, Option<String>)]) {
    let requests = sources
        .chunks(IMAGE_BATCH)
        .map(|chunk| {
            let paths = chunk
                .iter()
                .enumerate()
                .map(|(n, (path, previous))| {
                    format!("b{n}={} h{n}={path}", previous.as_deref().unwrap_or(path))
                })
                .collect::<Vec<_>>()
                .join(" ");
            format!("base={MERGE_BASE} head={HEAD} {paths}\n")
        })
        .collect::<String>();
    fs::write(root.join("image-requests.txt"), requests).unwrap();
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
    for size in 1..=IMAGE_BATCH {
        let side = |text: &str| {
            (0..size)
                .map(|n| (format!("f{n}"), image_entry(text)))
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

/// A self-consistent batched image entry: a regular-file blob whose oid is the
/// git blob sha of `text`.
fn image_entry(text: &str) -> serde_json::Value {
    use sha1::{Digest, Sha1};
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", text.len()));
    hash.update(text.as_bytes());
    json!({"mode":33188, "type":"blob", "oid":format!("{:x}", hash.finalize()),
        "object":{"byteSize":text.len(), "isBinary":false, "isTruncated":false, "text":text}})
}

/// A batch is answered only for its expected commits and paths (the merge
/// base, the head, and a rename's previous path), and a batched head image is
/// used only when it is the PR file-list blob and hashes to its oid. Exactly
/// the two unverifiable head images take the per-file read.
#[test]
fn unverifiable_batched_head_images_fall_back_per_file() {
    let stub = approved_fixture(vec![
        ("src/module000.py".into(), None),
        ("src/module001.py".into(), None),
        ("src/module002.py".into(), None),
        ("src/renamed.py".into(), Some("src/original.py".into())),
    ]);
    let genuine = image_entry("value = 2");
    // The genuine oid over altered text of the same length.
    let mut altered = genuine.clone();
    altered["object"]["text"] = json!("value = 3");
    let base = (0..4)
        .map(|n| (format!("f{n}"), image_entry("value = 1")))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        stub.tempdir.path().join("images-4.json"),
        json!({"data":{"repository":{"base":base, "head":{
            "f0":genuine,
            // Self-consistent, but not the blob the PR file list names.
            "f1":image_entry("value = 3"),
            "f2":altered,
            "f3":genuine}}}})
        .to_string(),
    )
    .unwrap();
    let output = check(&stub, HEAD);
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    assert_eq!(parse_envelope(&output.stdout)["data"]["status"], "reviewed");
    let calls = calls(&stub);
    let batches = calls
        .iter()
        .filter(|call| call.contains("ForgeTestChangeImages"))
        .count();
    assert_eq!(batches, 1, "{calls:#?}");
    let mut content_reads = calls
        .iter()
        .filter_map(|call| {
            call.split_whitespace()
                .find_map(|word| word.strip_prefix("repos/acme/widgets/contents/src/"))
        })
        .collect::<Vec<_>>();
    content_reads.sort_unstable();
    assert_eq!(
        content_reads,
        [
            format!("module001.py?ref={HEAD}"),
            format!("module001.py?ref={MERGE_BASE}"),
            format!("module002.py?ref={HEAD}"),
            format!("module002.py?ref={MERGE_BASE}"),
        ],
        "{calls:#?}"
    );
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
    // The initial gate and the last pre-write guard must independently
    // confirm policy absence, even when they reuse a test-change comparison.
    let observed: Vec<_> = provider_calls.lines().collect();
    let absent = [
        "api repos/acme/widgets",
        "api repos/acme/widgets/git/ref/heads/main",
        "api repos/acme/widgets/git/commits/1111111111111111111111111111111111111111",
        "api repos/acme/widgets/git/trees/1111111111111111111111111111111111111111?recursive=1",
        "api repos/acme/widgets",
        "api repos/acme/widgets/git/ref/heads/main",
    ];
    assert_eq!(
        observed
            .windows(absent.len())
            .filter(|rows| *rows == absent)
            .count(),
        2,
        "{provider_calls}"
    );
    assert_eq!(observed.len() - 2 * absent.len(), 52, "{provider_calls}");
}

/// A checkout whose `feat/example` branch has an upstream at the same commit,
/// so the adopt path's local push guard passes. The push guard is local-only;
/// the provider head is scripted by the fixture.
fn deliver_repo_with_head() -> tempfile::TempDir {
    use crate::integration::pr_merge::make_github_repo;
    let repo = make_github_repo(None);
    let repo_path = repo.path().join("repo");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_path)
            .args(args)
            .output()
            .expect("git spawn");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };
    git(&["checkout", "-q", "-b", "feat/example"]);
    let head = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_string();
    let upstream = repo_path.join(".git/refs/remotes/origin/feat/example");
    fs::create_dir_all(upstream.parent().unwrap()).unwrap();
    fs::write(&upstream, format!("{head}\n")).unwrap();
    git(&[
        "branch",
        "-q",
        "--set-upstream-to=origin/feat/example",
        "feat/example",
    ]);
    repo
}

/// `pr deliver` of the fixture's PR: adopt the existing open PR, wait for its
/// checks, and drive the merge.
const DELIVER_ARGS: [&str; 18] = [
    "--provider",
    "github",
    "--repo",
    "acme/widgets",
    "--format",
    "json",
    "pr",
    "deliver",
    "--kind",
    "feature",
    "--title",
    "feat: deliver the 250-file fixture",
    "--head",
    "feat/example",
    "--base",
    "main",
    "--timeout",
    "5s",
];

/// The merge fixture plus the deliver-only chain calls (`auth status`, the
/// adopt lookup, `pr ready`) and an adoptable PR body. The adopted body
/// carries the sections the adopt gate requires; the comparison still reads
/// its declaration from the integrity metadata, not this view.
fn large_approved_deliver_fixture(count: usize) -> StubEnv {
    let stub = large_approved_merge_fixture(count);
    let root = stub.tempdir.path().to_path_buf();
    let view = root.join("view.json");
    let mut pr: Value = serde_json::from_str(&fs::read_to_string(&view).unwrap()).unwrap();
    pr["body"] = json!(
        "## Summary\n\nDeliver the 250-file fixture.\n\n## Test plan\n\n- [x] hermetic fixture\n"
    );
    fs::write(&view, pr.to_string()).unwrap();
    let pr_list = json!([{"number":7,"url":"https://github.com/acme/widgets/pull/7",
        "state":"OPEN","title":"example","headRefName":"feat/example",
        "author":{"login":"contributor"}}])
    .to_string();
    stub.write_stub(
        "deliver-gh",
        &format!(
            r#"#!/bin/sh
case "$1 $2" in
  "auth status")
    cat <<'EOF' 1>&2
github.com
  ✓ Logged in to github.com account testuser-gh (keyring)
  - Token scopes: 'repo', 'read:org'
EOF
    exit 0 ;;
  "pr list")
    echo '{pr_list}'
    exit 0 ;;
  "pr ready")
    exit 0 ;;
esac
exec "{root}/merge-gh" "$@"
"#,
            pr_list = pr_list,
            root = root.display(),
        ),
    );
    stub.write_stub(
        "gh",
        &format!(
            "#!/bin/sh\necho \"$*\" >> \"{root}/provider-calls.log\"\nexec \"{root}/deliver-gh\" \"$@\"\n",
            root = root.display()
        ),
    );
    stub
}

#[test]
fn large_finally_approved_live_deliver_runs_one_comparison() {
    use crate::integration::support::run_forge_cli_in;
    let repo = deliver_repo_with_head();
    let repo_path = repo.path().join("repo");
    let stub = large_approved_deliver_fixture(250);
    let output = run_forge_cli_in(&stub, &DELIVER_ARGS, Some(&repo_path));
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
    // The delivery gate's comparison carries into the merge gate: the same
    // file pages as `check`, never a second comparison.
    assert_eq!(file_reads, 9, "{calls:#?}");
    // The delivery-gate comparison reads the subject twice (the read and its
    // unchanged re-read); the merge gate and its recheck each confirm the
    // carried comparison unchanged once.
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.contains("author: .user.login"))
            .count(),
        4
    );
    let provider_calls =
        fs::read_to_string(stub.tempdir.path().join("provider-calls.log")).unwrap();
    // The delivery fits the default ceiling of 2000 with room to spare.
    assert!(provider_calls.lines().count() < 2000, "{provider_calls}");
}

/// Parse stdout as exactly one JSON record. Both budget refusals must print a
/// single envelope; a second record after the first fails this parse
/// (sympoies/nils-cli#4575 review F1).
fn single_record(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON record: {e}; stdout={stdout:?}"))
}

#[test]
fn deliver_call_ceiling_stops_before_the_merge() {
    use crate::integration::support::run_forge_cli_in;
    let repo = deliver_repo_with_head();
    let repo_path = repo.path().join("repo");
    let stub = large_approved_deliver_fixture(250).env("FORGE_CLI_MAX_PROVIDER_CALLS", "20");
    let output = run_forge_cli_in(&stub, &DELIVER_ARGS, Some(&repo_path));
    assert_refusal(&output, 69, "provider_call_budget_exhausted");
    let record = single_record(&output.stdout);
    let error = &record["error"];
    assert_eq!(
        error["details"]["detail"],
        "calls=20; ceiling=20; env=FORGE_CLI_MAX_PROVIDER_CALLS; retryable=false"
    );
    // Review F1: the refusal record is the deliver envelope, so it keeps the
    // deliver schema and the typed error and carries the delivery payload
    // (data.pr, data.steps), not the generic error envelope.
    assert_eq!(record["schema_version"], "cli.forge-cli.pr.deliver.v1");
    assert!(
        record["data"]["pr"].is_object(),
        "refusal record must carry data.pr: {record}"
    );
    assert!(
        record["data"]["steps"].is_array(),
        "refusal record must carry data.steps: {record}"
    );
    assert!(
        !stub.tempdir.path().join("merged").exists(),
        "a delivery refused by the call ceiling must not send a merge"
    );
    let provider_calls =
        fs::read_to_string(stub.tempdir.path().join("provider-calls.log")).unwrap();
    assert_eq!(provider_calls.lines().count(), 20, "{provider_calls}");
}

#[test]
fn deliver_low_core_remaining_stops_before_any_repository_call() {
    use crate::integration::support::run_forge_cli_in;
    let repo = deliver_repo_with_head();
    let repo_path = repo.path().join("repo");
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
    let output = run_forge_cli_in(&stub, &DELIVER_ARGS, Some(&repo_path));
    assert_refusal(&output, 69, "provider_rate_limit_low");
    let record = single_record(&output.stdout);
    let error = &record["error"];
    assert_eq!(
        error["details"]["detail"],
        "remaining=10; floor=1000; reset=1767225600; env=FORGE_CLI_CORE_MIN_REMAINING; retryable=true"
    );
    // Review F1: the refusal record is the deliver envelope, so it keeps the
    // deliver schema and the typed error and carries the delivery payload
    // (data.pr, data.steps), not the generic error envelope.
    assert_eq!(record["schema_version"], "cli.forge-cli.pr.deliver.v1");
    assert!(
        record["data"]["pr"].is_object(),
        "refusal record must carry data.pr: {record}"
    );
    assert!(
        record["data"]["steps"].is_array(),
        "refusal record must carry data.steps: {record}"
    );
    let calls = calls(&stub);
    assert!(
        calls.iter().all(|call| call == "api rate_limit"),
        "{calls:#?}"
    );
}
