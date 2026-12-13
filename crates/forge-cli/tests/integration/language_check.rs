//! Provider-write language check: a configured repository language stops a
//! mismatching write before any provider call, and `--allow-language-mismatch`
//! lets one intentional write through.

use std::fs;

use pretty_assertions::assert_eq;

use super::support::{StubEnv, parse_envelope, run_forge_cli};

const DATA: i32 = 65;
const NEVER_RUN: &str = "#!/bin/sh\necho 'language check must block before backend' >&2\nexit 99\n";
const CJK: &str = "請更新文件";

fn policy_env(stub: StubEnv, toml: &str) -> StubEnv {
    let dir = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&dir).expect("config dir");
    fs::write(dir.join("config.toml"), toml).expect("config");
    stub
}

const EN_ORG: &str = "[language_check]\nenabled = true\n\n[[language_check.rules]]\nmatch = \"acme/*\"\nlanguage = \"en\"\n";

fn run(stub: &StubEnv, args: &[&str]) -> super::support::CmdOutput {
    let mut full = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
    ];
    full.extend_from_slice(args);
    run_forge_cli(stub, &full)
}

#[test]
fn every_posting_surface_blocks_cjk_before_the_backend() {
    let cases: Vec<(&str, Vec<&str>)> = vec![
        (
            "title",
            vec!["issue", "create", "--title", CJK, "--body", "ok"],
        ),
        (
            "body",
            vec!["issue", "create", "--title", "ok", "--body", CJK],
        ),
        ("body", vec!["issue", "edit", "4", "--body", CJK]),
        ("body", vec!["issue", "comment", "4", "--body", CJK]),
        ("title", vec!["pr", "edit", "4", "--title", CJK]),
        ("body", vec!["pr", "comment", "4", "--body", CJK]),
        (
            "body",
            vec![
                "pr", "create", "--title", "feat: ok", "--kind", "feature", "--body", CJK,
            ],
        ),
    ];
    for (field, args) in cases {
        let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
        let out = run(&stub, &args);
        assert_eq!(out.code, DATA, "{args:?} stderr={}", out.stderr);
        let env = parse_envelope(&out.stdout);
        assert_eq!(env["error"]["code"], "language_mismatch", "{args:?}");
        let text = env["error"]["details"].to_string();
        for needle in [
            "acme/widgets",
            "acme/*",
            "en",
            field,
            "--allow-language-mismatch",
            "i18n, quoted text",
        ] {
            assert!(text.contains(needle), "{args:?} missing {needle}: {text}");
        }
    }
}

#[test]
fn mismatch_reports_the_original_line_number() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
    let body = format!("first\n\n```\n{CJK}\n```\n{CJK}");
    let out = run(&stub, &["issue", "comment", "4", "--body", &body]);
    assert_eq!(out.code, DATA);
    let env = parse_envelope(&out.stdout);
    assert_eq!(env["error"]["details"]["line"], 6, "{env}");
}

#[test]
fn cjk_in_a_fenced_block_passes_the_check() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
    let body = format!("Example:\n\n```\n{CJK}\n```\n");
    let out = run(
        &stub,
        &["--dry-run", "issue", "comment", "4", "--body", &body],
    );
    assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
}

#[test]
fn disabled_policy_and_unmatched_repo_leave_writes_unchanged() {
    for toml in [
        "[language_check]\nenabled = false\n\n[[language_check.rules]]\nmatch = \"acme/*\"\nlanguage = \"en\"\n",
        "[language_check]\nenabled = true\n\n[[language_check.rules]]\nmatch = \"other/*\"\nlanguage = \"en\"\n",
    ] {
        let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), toml);
        let out = run(
            &stub,
            &["--dry-run", "issue", "comment", "4", "--body", CJK],
        );
        assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
    }
}

#[test]
fn exact_repo_rule_beats_the_org_wildcard() {
    let toml = format!(
        "{EN_ORG}\n[[language_check.rules]]\nmatch = \"acme/widgets\"\nlanguage = \"any\"\n"
    );
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), &toml);
    let out = run(
        &stub,
        &["--dry-run", "issue", "comment", "4", "--body", CJK],
    );
    assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
}

#[test]
fn bypass_reason_is_reported_and_the_write_proceeds_once() {
    let stub = policy_env(
        StubEnv::new().gh_stub(
            r#"#!/bin/sh
echo "$*" >> "$(dirname "$0")/calls.log"
case "$1 $2" in
  "issue view")
    echo '{"number":4,"url":"https://github.com/acme/widgets/issues/4","state":"OPEN","title":"t","body":"b","labels":[],"assignees":[],"comments":[]}'
    ;;
  api\ *) echo "https://github.com/acme/widgets/issues/4#issuecomment-9" ;;
  *) echo "unexpected: $*" >&2; exit 99 ;;
esac
"#,
        ),
        EN_ORG,
    );
    let out = run(
        &stub,
        &[
            "issue",
            "comment",
            "4",
            "--body",
            CJK,
            "--allow-language-mismatch",
            "quoted user text",
        ],
    );
    assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
    let env = parse_envelope(&out.stdout);
    assert_eq!(
        env["warnings"][0],
        "language_mismatch_allowed: quoted user text"
    );
    let log = fs::read_to_string(stub.tempdir.path().join("calls.log")).expect("calls");
    assert_eq!(
        log.lines().filter(|l| l.starts_with("api ")).count(),
        1,
        "{log}"
    );
    assert!(
        !log.contains("quoted user text"),
        "reason leaked to backend: {log}"
    );

    let audit_dir = stub.tempdir.path().join("xdg-state/forge-cli");
    let audit = fs::read_to_string(audit_dir.join("identity-audit.jsonl")).expect("audit");
    assert_eq!(audit.lines().count(), 1, "{audit}");
    assert!(audit.contains("language_mismatch_bypass"), "{audit}");
    assert!(audit.contains("quoted user text"), "{audit}");
}

#[test]
fn blank_bypass_reason_is_rejected() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
    let out = run(
        &stub,
        &[
            "issue",
            "comment",
            "4",
            "--body",
            CJK,
            "--allow-language-mismatch",
            "  ",
        ],
    );
    assert_ne!(out.code, 0);
    assert!(!out.stdout.contains("\"ok\":true"), "{}", out.stdout);
}

#[test]
fn pr_review_blocks_a_mismatching_summary_and_any_thread_before_the_backend() {
    let thread = |body: &str| format!(r#"{{"path":"src/lib.rs","line":7,"body":"{body}"}}"#);
    let cases: Vec<(Vec<String>, &str)> = vec![
        (vec!["--comment".into(), CJK.into()], "review body"),
        (
            vec![
                "--submit-review".into(),
                "--expected-head".into(),
                "head-44".into(),
                "--comment".into(),
                "Review summary.".into(),
                "--thread-file".into(),
                "threads.json".into(),
            ],
            "thread 2 body",
        ),
    ];
    for (extra, field) in cases {
        let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
        fs::write(
            stub.tempdir.path().join("threads.json"),
            format!("[{},{}]", thread("Clear."), thread(CJK)),
        )
        .expect("threads");
        let mut args = vec!["pr", "review", "44"];
        args.extend(extra.iter().map(String::as_str));
        let out = run(&stub, &args);
        assert_eq!(
            out.code, DATA,
            "{args:?} stderr={} stdout={}",
            out.stderr, out.stdout
        );
        let env = parse_envelope(&out.stdout);
        assert_eq!(env["error"]["code"], "language_mismatch", "{env}");
        assert_eq!(env["error"]["details"]["field"], field, "{env}");
    }
}

#[test]
fn bodyless_native_approval_is_unchanged_by_the_policy() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), EN_ORG);
    let out = run(
        &stub,
        &[
            "--dry-run",
            "pr",
            "review",
            "44",
            "--decision",
            "approve",
            "--submit-review",
            "--expected-head",
            "head-44",
        ],
    );
    assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
}
