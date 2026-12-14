use pretty_assertions::assert_eq;

use super::approval::{Class, classify};

const VALIDATION: &str = "bash scripts/ci/checks.sh --local-fast";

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
            "forge-cli pr comment 12 --body-file /tmp/x.md",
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
