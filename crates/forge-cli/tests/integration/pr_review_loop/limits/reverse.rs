use super::*;
use pretty_assertions::assert_eq;

const POLICY: &str = "tests = ['tests/**','.github/**','scripts/**','.forge-review-risk.toml']\ndocs = ['docs/**','.forge-cli.toml']\ngenerated = ['generated/**']\nhigh = ['**']";
const OLD_FILE: (&str, &str) = ("src/worker.rs", "worker");
const TEST: (&str, &str) = ("tests/queue.rs", "assert");
const CODE: (&str, &str) = ("src/queue.rs", "original");
const GUIDE: (&str, &str) = ("docs/guide.md", "guide");

fn writer(before: &[(&str, &str)], files: &[(&str, &str)]) -> StubEnv {
    let stub = assigned(StubEnv::new().gh_stub(""), HEAD);
    provider_trees(&stub, HEAD, Some(POLICY), Some(ENABLED), before, files);
    stub
}

fn reverse(paths: &[&str]) -> Value {
    let mut review = claim();
    review["review"]["reverse_check"]["production_files"] = json!(paths);
    review
}

fn admission<'a>(
    queue: bool,
    before: &'a [(&'a str, &'a str)],
    files: &'a [(&'a str, &'a str)],
) -> Admission<'a> {
    Admission {
        queue,
        policy: POLICY,
        before,
        files,
        ..Default::default()
    }
}

fn admitted(queue: bool, before: &[(&str, &str)], files: &[(&str, &str)], input: Value) -> StubEnv {
    let stub = writer(before, files);
    record(&stub, HEAD, &input);
    admission(queue, before, files).check(&stub, None);
    stub
}

fn deletion(queue: bool) {
    let stub = admitted(queue, &[OLD_FILE], &[TEST], reverse(&[OLD_FILE.0]));
    let data = inspect(&stub);
    let check = &data["tier"]["review"]["reverse_check"];
    assert_eq!(
        check["deleted"][OLD_FILE.0],
        format!(
            "100644:{}",
            tier_retry::changed(&[OLD_FILE], &[])[0]["sha"]
                .as_str()
                .unwrap()
        )
    );
    assert_eq!(check["blobs"].as_object().unwrap().len(), 1);
    let base = [OLD_FILE, CODE];
    admitted(
        queue,
        &base,
        &[TEST, ("src/queue.rs", "fixed")],
        reverse(&[OLD_FILE.0, CODE.0]),
    );
    admitted(
        queue,
        &[OLD_FILE],
        &[TEST, ("src/new.rs", OLD_FILE.1)],
        reverse(&[OLD_FILE.0]),
    );
}

#[test]
fn direct_accepts_deletion() {
    deletion(false);
}
#[test]
fn queue_accepts_deletion() {
    deletion(true);
}

fn changed_test(queue: bool) {
    let stub = admitted(queue, &[CODE], &[CODE, TEST], reverse(&[CODE.0]));
    let data = inspect(&stub);
    assert_eq!(data["tier"]["production_lines"], 0);
    assert_eq!(
        data["tier"]["review"]["reverse_check"]["blobs"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    for path in [CODE.0, TEST.0] {
        let mut files = [CODE, TEST];
        files[usize::from(path == TEST.0)].1 = "edited";
        let stub = writer(&[CODE], &[CODE, TEST]);
        record(&stub, HEAD, &reverse(&[CODE.0]));
        provider_trees(&stub, REPAIR, Some(POLICY), Some(ENABLED), &[CODE], &files);
        record(&stub, REPAIR, &repair());
        Admission {
            original: &[CODE, TEST],
            ..admission(queue, &[CODE], &files)
        }
        .check(&stub, Some("review_reverse_check_stale"));
    }
}

#[test]
fn direct_accepts_test_against_unchanged_code() {
    changed_test(false);
}
#[test]
fn queue_accepts_test_against_unchanged_code() {
    changed_test(true);
}

#[test]
fn direct_accepts_protected_document() {
    admitted(false, &[], &[GUIDE], full(HEAD));
}
#[test]
fn queue_accepts_protected_document() {
    admitted(true, &[], &[GUIDE], full(HEAD));
}

fn require_production_check(queue: bool, old: (&str, &str), new: &str) {
    let before = [TEST, old];
    let files = [TEST, (old.0, new)];
    let stub = writer(&before, &files);
    record(&stub, HEAD, &full(HEAD));
    admission(queue, &before, &files).check(&stub, Some("review_reverse_check_required"));
    admitted(queue, &before, &files, reverse(&[old.0]));
}

#[test]
fn direct_requires_docs_cmake_check() {
    require_production_check(
        false,
        ("docs/CMakeLists.txt", "add_subdirectory(main)"),
        "add_subdirectory(tool)",
    );
}

#[test]
fn queue_requires_docs_cmake_check() {
    require_production_check(
        true,
        ("docs/CMakeLists.txt", "add_subdirectory(main)"),
        "add_subdirectory(tool)",
    );
}

#[test]
fn direct_requires_generated_cmake_check() {
    require_production_check(
        false,
        ("generated/CMakeLists.txt", "add_subdirectory(main)"),
        "add_subdirectory(tool)",
    );
}

#[test]
fn queue_requires_generated_cmake_check() {
    require_production_check(
        true,
        ("generated/CMakeLists.txt", "add_subdirectory(main)"),
        "add_subdirectory(tool)",
    );
}

#[test]
fn direct_requires_dependency_check() {
    require_production_check(false, ("docs/requirements.txt", "example==1"), "example==2");
}

#[test]
fn queue_requires_dependency_check() {
    require_production_check(true, ("docs/requirements.txt", "example==1"), "example==2");
}

#[test]
fn direct_requires_former_executable_check() {
    require_production_check(false, tier_retry::EXECUTABLE_GATE, "prose");
}

#[test]
fn queue_requires_former_executable_check() {
    require_production_check(true, tier_retry::EXECUTABLE_GATE, "prose");
}

#[test]
fn direct_requires_instruction_check() {
    require_production_check(false, ("docs/Claude.local.md", "old"), "new");
}

#[test]
fn queue_requires_instruction_check() {
    require_production_check(true, ("docs/Claude.local.md", "old"), "new");
}

#[test]
fn direct_requires_hidden_directory_check() {
    require_production_check(false, ("docs/.tools/guide.md", "old"), "new");
}

#[test]
fn queue_requires_hidden_directory_check() {
    require_production_check(true, ("docs/.tools/guide.md", "old"), "new");
}

fn deleted_test() -> Value {
    let mut input = full(HEAD);
    input["review"]["deleted_tests"] =
        json!([{"path":TEST.0,"tests":["empty_queue"],"reason":{"covered_by":"queue_boundaries"}}]);
    input
}

fn refuse_deleted_symlink(queue: bool) {
    // The writer saw a regular test. The merge provider sees a deleted link.
    let stub = writer(&[TEST], &[]);
    record(&stub, HEAD, &deleted_test());
    admission(queue, &[tier_retry::SYMLINK_TEST], &[])
        .check(&stub, Some("review_reverse_check_stale"));
}

#[test]
fn direct_refuses_deleted_symlink_as_test() {
    refuse_deleted_symlink(false);
}

#[test]
fn queue_refuses_deleted_symlink_as_test() {
    refuse_deleted_symlink(true);
}

#[test]
fn replaced_symlink_cannot_witness_a_different_production_change() {
    let stub = writer(
        &[tier_retry::SYMLINK_TEST, CODE],
        &[TEST, (CODE.0, "changed")],
    );
    let before = ledger(&stub);
    let out = submit(
        &stub,
        HEAD,
        &reverse(&[CODE.0]).to_string(),
        &["--auto-state"],
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_reverse_check_invalid"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn deleted_test_requires_an_exact_explanation() {
    let stub = writer(&[TEST], &[]);
    let mut empty = deleted_test();
    empty["review"]["deleted_tests"][0]["tests"] = json!([" "]);
    let mut reason = deleted_test();
    reason["review"]["deleted_tests"][0]["reason"]["covered_by"] = " ".into();
    let mut extra = deleted_test();
    extra["review"]["deleted_tests"][0]["path"] = "tests/other.rs".into();
    for input in [full(HEAD), empty, reason, extra] {
        let before = ledger(&stub);
        let out = submit(&stub, HEAD, &input.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_reverse_check_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), before);
    }
    for queue in [false, true] {
        admitted(queue, &[TEST], &[], deleted_test());
        let mut removed = deleted_test();
        removed["review"]["deleted_tests"][0]["reason"] = "behavior_removed".into();
        admitted(queue, &[TEST], &[], removed);
    }
}

#[test]
fn stats_counts_exemptions_once_per_merged_pr() {
    let stub = writer(&[], &[GUIDE]);
    record(&stub, HEAD, &full(HEAD));
    let bodies = read_records(&stub)
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let script = gh_stub_with_ledger(&stub, HEAD, &bodies)
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        );
    stub.write_stub("gh", &script);
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7,7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["reverse_check_exemptions"], 1, "{report}");
}

fn refuse_false_exemptions(queue: bool) {
    let stub = writer(&[], &[GUIDE]);
    record(&stub, HEAD, &full(HEAD));
    for path in [
        ".github/workflows/test.yml",
        "scripts/ci/check.sh",
        ".forge-cli.toml",
        ".forge-review-risk.toml",
        "generated/tool.sh",
        "unclassified",
        "tests/queue.rs",
    ] {
        admission(queue, &[], &[(path, "content")])
            .check(&stub, Some("review_reverse_check_stale"));
    }
    admission(queue, &[TEST], &[]).check(&stub, Some("review_reverse_check_stale"));
}

#[test]
fn direct_recomputes_exemption() {
    refuse_false_exemptions(false);
}
#[test]
fn queue_recomputes_exemption() {
    refuse_false_exemptions(true);
}

#[test]
fn settings_and_unknown_paths_require_normal_proof() {
    for path in [
        ".github/workflows/test.yml",
        "scripts/ci/check.sh",
        ".forge-cli.toml",
        ".forge-review-risk.toml",
        "generated/tool.sh",
        "unclassified",
    ] {
        let stub = writer(&[TEST], &[TEST, (path, "changed")]);
        record(&stub, HEAD, &reverse(&[path]));
        for queue in [false, true] {
            admission(queue, &[TEST], &[TEST, (path, "changed")]).check(&stub, None);
        }
    }
}

#[test]
fn no_regular_test_and_nonregular_production_have_actionable_refusals() {
    for (mode, kind, message) in [
        ("120000", "blob", "symlink"),
        ("160000", "commit", "gitlink"),
        ("100644", "blob", "regular test"),
    ] {
        let stub = writer(&[], &[CODE]);
        let script = fs::read_to_string(stub.tempdir.path().join("gh")).unwrap();
        let script = script
            .lines()
            .map(|line| {
                if line.contains(&format!("\"path\":\"{}\"", CODE.0)) {
                    line.replace("100644", mode)
                        .replace("\"type\":\"blob\"", &format!("\"type\":\"{kind}\""))
                } else {
                    line.into()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        stub.write_stub("gh", &script);
        let out = submit(
            &stub,
            HEAD,
            &reverse(&[CODE.0]).to_string(),
            &["--auto-state"],
        );
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_reverse_check_invalid"
        );
        assert!(out.stdout.contains(message), "{}", out.stdout);
    }
}

#[test]
fn deletion_must_remain_absent_and_have_a_readable_base() {
    for files in [&[TEST, GUIDE][..], &[TEST, OLD_FILE][..]] {
        let stub = writer(&[OLD_FILE], &[TEST]);
        record(&stub, HEAD, &reverse(&[OLD_FILE.0]));
        provider_trees(
            &stub,
            REPAIR,
            Some(POLICY),
            Some(ENABLED),
            &[OLD_FILE],
            files,
        );
        record(&stub, REPAIR, &repair());
        for queue in [false, true] {
            let check = Admission {
                original: &[TEST],
                ..admission(queue, &[OLD_FILE], files)
            };
            let returned = files.contains(&OLD_FILE);
            check.check(&stub, returned.then_some("review_reverse_check_stale"));
            if !returned {
                Admission {
                    unreadable: Some(OLD_FILE.0),
                    ..check
                }
                .check(&stub, Some("review_reverse_check_stale"));
                Admission {
                    truncate_original: true,
                    ..check
                }
                .check(&stub, Some("review_enrollment_unverifiable"));
            }
        }
    }
}

#[test]
fn incomplete_historical_inventory_never_grants_an_exemption() {
    let stub = writer(&[], &[GUIDE]);
    record(&stub, HEAD, &full(HEAD));
    let files = [("docs/guide.md", "updated")];
    provider_trees(&stub, REPAIR, Some(POLICY), Some(ENABLED), &[], &files);
    record(&stub, REPAIR, &repair());
    for queue in [false, true] {
        Admission {
            original: &[GUIDE],
            truncate_original: true,
            ..admission(queue, &[], &files)
        }
        .check(&stub, Some("review_enrollment_unverifiable"));
    }
}

#[test]
fn deleting_again_does_not_hide_an_intermediate_return() {
    let stub = writer(&[OLD_FILE], &[TEST]);
    record(&stub, HEAD, &reverse(&[OLD_FILE.0]));
    let middle = [TEST, OLD_FILE];
    provider_trees(
        &stub,
        REPAIR,
        Some(POLICY),
        Some(ENABLED),
        &[OLD_FILE],
        &middle,
    );
    record(&stub, REPAIR, &repair());
    provider_trees(
        &stub,
        FIXED,
        Some(POLICY),
        Some(ENABLED),
        &[OLD_FILE],
        &[TEST],
    );
    record(&stub, FIXED, &full(FIXED));
    for queue in [false, true] {
        Admission {
            original: &[TEST],
            intermediate: &middle,
            ..admission(queue, &[OLD_FILE], &[TEST])
        }
        .check(&stub, Some("review_reverse_check_stale"));
    }
}

#[test]
fn test_only_requires_a_changed_test_and_existing_production_file() {
    let other = ("tests/other.rs", "other");
    let stub = writer(&[CODE, other], &[CODE, other, TEST]);
    let mut unchanged = reverse(&[CODE.0]);
    unchanged["review"]["reverse_check"]["test_file"] = other.0.into();
    for input in [unchanged, reverse(&["src/missing.rs"]), reverse(&[other.0])] {
        let before = ledger(&stub);
        let out = submit(&stub, HEAD, &input.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_reverse_check_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), before);
    }
    record(&stub, HEAD, &full(HEAD));
    for queue in [false, true] {
        admission(queue, &[CODE, other], &[CODE, other, TEST])
            .check(&stub, Some("review_reverse_check_required"));
    }
}
