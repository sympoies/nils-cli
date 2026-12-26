//! User-global `[private_terms]` guard: text that names a private term stops
//! before any provider call unless the repository is listed as private or the
//! caller passes `--allow-private-terms`.

use std::fs;

use pretty_assertions::assert_eq;

use super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli};

const DATA: i32 = 65;
const NEVER_RUN: &str = "#!/bin/sh\necho 'private terms must block before backend' >&2\nexit 99\n";
const POLICY: &str = "[private_terms]\nterms = [\"box-a\", \"Example Family\"]\nprivate_repos = [\"acme-private/*\"]\nprivate_hosts = [\"gitlab.example.com\"]\n";
const NAMED: &str = "Plan:\nrestart BOX-A tonight";

fn policy_env(stub: StubEnv, toml: &str) -> StubEnv {
    let dir = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&dir).expect("config dir");
    fs::write(dir.join("config.toml"), toml).expect("config");
    stub
}

fn run(stub: &StubEnv, repo: &str, args: &[&str]) -> CmdOutput {
    let mut full = vec!["--provider", "github", "--repo", repo, "--format", "json"];
    full.extend_from_slice(args);
    run_forge_cli(stub, &full)
}

#[test]
fn every_issue_and_pr_text_surface_is_refused_before_the_backend() {
    // `body.md` holds NAMED, so its match is on line 2.
    let cases = [
        ("title", "issue create --title box-a --body ok"),
        ("body", "issue create --title ok --body-file body.md"),
        ("body", "issue edit 4 --body-file body.md"),
        ("body", "issue comment 4 --body-file body.md"),
        ("body", "issue comment-edit 9 --body-file body.md"),
        ("body", "comment edit 9 --body-file body.md"),
        (
            "body",
            "pr create --title ok --kind feature --body-file body.md",
        ),
        (
            "body",
            "pr deliver --title ok --kind feature --body-file body.md",
        ),
        ("title", "pr edit 4 --title box-a"),
        ("body", "pr comment 4 --body-file body.md"),
        ("body", "pr comment-edit 9 --body-file body.md"),
        ("review body", "pr review 4 --comment-file body.md"),
        ("lens", "pr review 4 --comment ok --lens box-a"),
        ("body", "pr review edit 4 --review 9 --body-file body.md"),
        (
            "body",
            "pr review-threads reply 4 --thread T --body-file body.md",
        ),
        (
            "note",
            "pr review-threads resolve 4 --thread T --note-file body.md",
        ),
    ];
    for (field, command) in cases {
        let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), POLICY);
        fs::write(stub.tempdir.path().join("body.md"), NAMED).expect("body file");
        let args: Vec<&str> = command.split(' ').collect();
        let out = run(&stub, "acme/widgets", &args);
        assert_eq!(
            out.code, DATA,
            "{command}: stderr={} stdout={}",
            out.stderr, out.stdout
        );
        let env = parse_envelope(&out.stdout);
        assert_eq!(env["error"]["code"], "private_terms_present", "{command}");
        let line = if command.ends_with("body.md") { 2 } else { 1 };
        assert_eq!(
            env["error"]["details"]["matches"],
            serde_json::json!([{ "field": field, "line": line, "term": "box-a" }]),
            "{command}"
        );
        let message = env["error"]["message"].as_str().expect("message");
        assert!(message.contains(&format!("{field} line {line}: \"box-a\"")));
        assert!(message.contains("--allow-private-terms"), "{message}");
    }
}

#[test]
fn the_same_body_passes_for_a_private_repository_and_without_a_policy() {
    for (repo, toml) in [("acme-private/notes", POLICY), ("acme/widgets", "")] {
        let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), toml);
        let args = ["--dry-run", "issue", "comment", "4", "--body", NAMED];
        let out = run(&stub, repo, &args);
        assert_eq!(
            out.code, 0,
            "{repo} stderr={} stdout={}",
            out.stderr, out.stdout
        );
    }
}

#[test]
fn a_private_host_covers_its_repositories_but_not_the_same_path_elsewhere() {
    for (host, code) in [("gitlab.example.com", 0), ("gitlab.com", DATA)] {
        let stub = policy_env(StubEnv::new().glab_stub(NEVER_RUN), POLICY);
        let target = ["--provider", "gitlab", "--host", host, "--repo", "team/app"];
        let comment = ["--dry-run", "issue", "comment", "4", "--body", NAMED];
        let out = run_forge_cli(&stub, &[&target[..], &comment[..]].concat());
        assert_eq!(
            out.code, code,
            "{host} stderr={} stdout={}",
            out.stderr, out.stdout
        );
    }
}

#[test]
fn an_override_lets_one_write_through_and_records_the_reason_privately() {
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
        POLICY,
    );
    let comment = |reason: &str| {
        let flag = "--allow-private-terms";
        let args = ["issue", "comment", "4", "--body", NAMED, flag, reason];
        run(&stub, "acme/widgets", &args)
    };
    let blank = comment("  ");
    assert_eq!(blank.code, DATA, "{}", blank.stdout);

    let out = comment("public product name");
    assert_eq!(out.code, 0, "stderr={} stdout={}", out.stderr, out.stdout);
    let warning = "private_terms_allowed: public product name";
    assert!(out.stderr.contains(warning), "{}", out.stderr);
    let log = fs::read_to_string(stub.tempdir.path().join("calls.log")).expect("calls");
    let writes = log.lines().filter(|line| line.starts_with("api ")).count();
    assert_eq!(writes, 1, "{log}");
    assert!(!log.contains("public product name"), "reason leaked: {log}");
    let audit = stub.tempdir.path().join("xdg-state/forge-cli");
    let audit = fs::read_to_string(audit.join("identity-audit.jsonl")).expect("audit");
    let record: serde_json::Value = serde_json::from_str(audit.trim()).expect("one record");
    assert_eq!(record["outcome"], "private_terms_bypass");
    assert_eq!(record["matched_rule"], "box-a");
    assert_eq!(record["reason"], "public product name");
}

#[test]
fn a_malformed_policy_stops_the_write_instead_of_disabling_the_guard() {
    let toml = "[private_terms]\nterm = [\"box-a\"]\n";
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), toml);
    let args = ["issue", "comment", "4", "--body", "ok"];
    let out = run(&stub, "acme/widgets", &args);
    assert_eq!(
        out.code, DATA,
        "stderr={} stdout={}",
        out.stderr, out.stdout
    );
    let env = parse_envelope(&out.stdout);
    assert_eq!(env["error"]["code"], "private_terms_config_invalid");
}

fn preview_comment(stub: &StubEnv, body: &str) -> CmdOutput {
    run(
        stub,
        "acme/widgets",
        &["--dry-run", "issue", "comment", "4", "--body", body],
    )
}

fn assert_invalid_config(stub: &StubEnv) {
    let out = preview_comment(stub, NAMED);
    assert_eq!(out.code, DATA, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "private_terms_config_invalid"
    );
}

#[test]
fn a_toml_syntax_error_stops_the_write() {
    let stub = policy_env(
        StubEnv::new().gh_stub(NEVER_RUN),
        "[private_terms]\nterms = ['box-a'",
    );
    assert_invalid_config(&stub);
}

#[test]
fn an_unreadable_global_config_stops_the_write() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), POLICY);
    // Invalid UTF-8 makes read_to_string fail even for a privileged test runner.
    fs::write(
        stub.tempdir.path().join("xdg-config/forge-cli/config.toml"),
        [0xff],
    )
    .unwrap();
    assert_invalid_config(&stub);
}

#[test]
fn a_directory_at_the_config_path_stops_the_write() {
    let stub = StubEnv::new().gh_stub(NEVER_RUN);
    fs::create_dir_all(stub.tempdir.path().join("xdg-config/forge-cli/config.toml")).unwrap();
    assert_invalid_config(&stub);
}

#[cfg(unix)]
#[test]
fn a_dangling_config_link_stops_the_write() {
    let stub = StubEnv::new().gh_stub(NEVER_RUN);
    let dir = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("missing.toml", dir.join("config.toml")).unwrap();
    assert_invalid_config(&stub);
}

#[test]
fn a_missing_global_config_leaves_the_guard_off() {
    let stub = StubEnv::new().gh_stub(NEVER_RUN);
    assert_eq!(preview_comment(&stub, NAMED).code, 0);
}

#[test]
fn a_wrapped_term_reports_its_start_line() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), POLICY);
    for separator in ["\n", " \r\n\t", "\t  "] {
        let out = preview_comment(&stub, &format!("Plan:\nExample{separator}FAMILY."));
        assert_eq!(out.code, DATA, "{separator:?} {}", out.stdout);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["details"]["matches"],
            serde_json::json!([{ "field": "body", "line": 2, "term": "Example Family" }])
        );
    }
}

#[test]
fn a_blank_line_breaks_a_term() {
    let stub = policy_env(StubEnv::new().gh_stub(NEVER_RUN), POLICY);
    assert_eq!(preview_comment(&stub, "Example\n \nFamily").code, 0);
}
