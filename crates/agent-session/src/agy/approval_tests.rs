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
