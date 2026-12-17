use pretty_assertions::assert_eq;

use std::path::PathBuf;

use super::approval::{Class, classify as classify_in};

const VALIDATION: &str = "bash scripts/ci/checks.sh --local-fast";

fn roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/work/repo")]
}

fn classify(line: &str, validation: &[String]) -> Result<Class, &'static str> {
    classify_in(line, validation, &roots())
}

fn declared() -> Vec<String> {
    vec![VALIDATION.to_string()]
}

#[test]
fn plain_git_and_forge_cli_commands_are_approved() {
    for (line, class) in [
        ("git status --short", Class::Git("status".into())),
        ("git --no-pager log -n 3 HEAD~1", Class::Git("log".into())),
        (
            "git commit -m 'feat: add thing; fix (it)'",
            Class::Git("commit".into()),
        ),
        (
            "git push origin feat/4758-x:feat/4758-x",
            Class::Git("push".into()),
        ),
        ("forge-cli pr view 12 --format json", Class::ForgeCli),
        (
            "forge-cli pr comment 12 --body-file /work/repo/x.md",
            Class::ForgeCli,
        ),
        (VALIDATION, Class::Validation),
    ] {
        assert_eq!(classify(line, &declared()), Ok(class), "{line}");
    }
}

#[test]
fn anything_that_could_run_another_command_is_refused() {
    for line in [
        "git status; rm -rf x",
        "git status && id",
        "git status | cat",
        "git status > out",
        "git log $(id)",
        "git log `id`",
        "git log \"$HOME\"",
        "git log\nid",
        "git log *",
        "git log ~/x",
        "git log {a,b}",
        "git commit -m 'unterminated",
        "forge-cli pr view 1 || id",
        "forge-cli pr view \"$(id)\"",
        "FOO=1 git status",
        "env git status",
        "/usr/bin/git status",
        "sh -c 'git status'",
        "git -c core.sshCommand=x fetch",
        "git --config-env=core.x=Y fetch",
        "git --exec-path=/x status",
        "git config alias.x '!sh'",
        "git submodule foreach id",
        "git rebase --exec id main",
        "git rebase -x id main",
        "git fetch --upload-pack=id",
        "git push --receive-pack=id origin x",
        "git log --output=out",
        "git grep -O id x",
        "git some-alias",
        "git",
        "",
        "cargo build",
        "bash scripts/ci/checks.sh --local-fast --extra",
    ] {
        assert_eq!(
            classify(line, &declared()).is_err(),
            true,
            "{line:?} must be refused"
        );
    }
}

/// #4846: the shell starts a comment only at the start of an unquoted word.
#[test]
fn an_in_word_hash_is_literal_and_a_comment_hash_is_refused() {
    for (line, class) in [
        ("forge-cli issue view owner/repo#1", Class::ForgeCli),
        (
            "forge-cli pr view owner/repo#45 --comments",
            Class::ForgeCli,
        ),
        ("git log --grep=fix#12", Class::Git("log".into())),
    ] {
        assert_eq!(classify(line, &[]), Ok(class), "{line}");
    }
    for line in ["git log #x", "#", "git status # comment", "git status #"] {
        assert_eq!(
            classify(line, &[]).is_err(),
            true,
            "{line:?} must be refused"
        );
    }
}

#[test]
fn attached_and_abbreviated_helper_options_are_refused() {
    for line in [
        "git rebase -xid main",
        "git rebase -ix main",
        "git rebase --exe=id main",
        "git rebase --ex id main",
        "git grep -Oid x",
        "git grep -n1Oecho hello",
        "git grep -1Oid x",
        "git rebase -i1xid main",
        "git grep --open-files=id x",
        "git fetch --upload=id",
        "git push --receive=id origin x",
        "git log --out=file",
        "git diff --no-index a b",
        "git diff --no-ind a b",
        "git grep --no-index x",
    ] {
        assert_eq!(
            classify(line, &[]).is_err(),
            true,
            "{line:?} must be refused"
        );
    }
    for line in [
        "git log --oneline origin/main..HEAD",
        "git diff --stat origin/main...HEAD",
        "git commit -m 'fix: handle it' --signoff",
    ] {
        assert_eq!(
            classify(line, &[]).is_ok(),
            true,
            "{line:?} must stay approved"
        );
    }
}

#[test]
fn path_operands_must_stay_inside_the_workspace() {
    for line in [
        "forge-cli pr comment 1 --body-file /etc/hostname",
        "forge-cli pr comment 1 --body-file=/etc/hostname",
        "forge-cli pr comment 1 --body-file ../outside.md",
        "forge-cli pr comment 1 --body-file notes/../../outside.md",
        "forge-cli pr comment 1 --body-file '~/x.md'",
        "forge-cli pr comment 1 --body-file file:///etc/hostname",
        "git diff /etc/hostname",
        "git show /work/repo-other/x",
        "git commit -F/etc/hostname",
        "git commit -aF/etc/hostname",
        "git commit -saF/etc/hostname",
        "git tag -aF/etc/hostname v1",
        "git commit -aF../x",
        "git commit -aF../message",
        "git grep -f/etc/hostname x",
        "git grep -n1f/etc/hostname pattern",
        "git commit -F../outside.md",
        "git commit -F ../outside.md",
    ] {
        assert_eq!(
            classify(line, &[]).is_err(),
            true,
            "{line:?} must be refused"
        );
    }
    for line in [
        "forge-cli pr comment 1 --body-file notes/body.md",
        "forge-cli pr comment 1 --body-file /work/repo/notes/body.md",
        "forge-cli pr comment 1 --body-file=/work/repo/body.md",
        "git commit -F/work/repo/message.md",
        "git commit -aF/work/repo/message.md",
        "git log -n3",
    ] {
        assert_eq!(
            classify(line, &[]).is_ok(),
            true,
            "{line:?} must stay approved"
        );
    }
}

#[test]
fn autonomous_execute_requires_understood_attributable_auditable_requests() {
    use serde_json::{Value, json};

    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(
        &context,
        "fixture",
        directory.path(),
        None,
        super::LaunchProfile::Autonomous,
    )
    .unwrap();
    let request: Value = serde_json::from_str(&super::wake_tests::permission_request(
        "printf synthetic-command",
    ))
    .unwrap();
    let conversation = request["params"]["sessionId"].as_str().unwrap();
    let mut wrong_conversation = request.clone();
    wrong_conversation["params"]["sessionId"] = json!("other-session");
    let mut ambiguous = request.clone();
    ambiguous["params"]["options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "allow_once", "optionId": "also-allow"}));
    let mut malformed = request.clone();
    malformed["params"]["toolCall"]["rawInput"]["Env"] = json!({"KEY": "synthetic-canary"});
    let mut oversized = request.clone();
    oversized["params"]["toolCall"]["rawInput"]["CommandLine"] = json!("x".repeat(8193));
    let mut unknown = request.clone();
    unknown["params"]["toolCall"]["kind"] = json!("synthetic-kind-canary");
    for (candidate, reason) in [
        (wrong_conversation, "other-conversation"),
        (ambiguous, "allow-option-ambiguous"),
        (malformed, "unexpected-input"),
        (oversized, "command-too-long"),
        (unknown, "not-execute"),
    ] {
        assert_eq!(policy.decide(&candidate, conversation), None, "{reason}");
    }

    let path = context.state_dir.join("agy-approvals/fixture.jsonl");
    let audit = std::fs::read_to_string(&path).unwrap();
    let reasons: Vec<_> = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["reason"].clone())
        .collect();
    assert_eq!(
        reasons,
        [
            "other-conversation",
            "allow-option-ambiguous",
            "unexpected-input",
            "command-too-long",
            "not-execute"
        ]
    );
    assert!(!audit.contains("synthetic-"));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(policy.decide(&request, conversation), None);
}

#[test]
fn autonomous_repair_refuses_symlinked_cwd_and_unverified_tmpdir() {
    let lock = nils_test_support::GlobalStateLock::new();
    let root = nils_test_support::tempdir::ScopedTempDir::new();
    let outside = nils_test_support::tempdir::ScopedTempDir::new();
    let _tmp = nils_test_support::EnvGuard::set(&lock, "TMPDIR", outside.path().to_str().unwrap());
    let root = root.path().canonicalize().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let context = crate::CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(
        &context,
        "fixture",
        &root,
        None,
        super::LaunchProfile::Autonomous,
    )
    .unwrap();
    let request = super::wake_tests::permission_request("pwd");
    for cwd in [&link, &outside] {
        let mut request: serde_json::Value = serde_json::from_str(&request).unwrap();
        request["params"]["toolCall"]["rawInput"]["Cwd"] = serde_json::json!(cwd);
        assert_eq!(
            policy.decide(&request, request["params"]["sessionId"].as_str().unwrap()),
            None,
            "{cwd:?}"
        );
    }
}
