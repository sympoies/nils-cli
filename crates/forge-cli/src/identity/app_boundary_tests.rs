use super::*;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use std::fs;

#[test]
fn bare_auth_status_is_an_app_read() {
    let target = Target::new("github.com", "acme/widgets").unwrap();
    let call = BackendCall::new(BackendProgram::Gh, ["auth", "status"]);
    assert_eq!(app_operation::classify(&call, &target), Operation::ApiRead);
}

#[test]
fn comment_write_denies_other_writes_and_unknown_calls_before_exchange() {
    let lock = GlobalStateLock::new();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("forge-cli");
    fs::create_dir(&dir).unwrap();
    let _config = EnvGuard::set(&lock, "XDG_CONFIG_HOME", home.path().to_str().unwrap());
    let _state = EnvGuard::set(&lock, "XDG_STATE_HOME", home.path().to_str().unwrap());
    let _principal = EnvGuard::set(&lock, "FORGE_IDENTITY_PRINCIPAL", "publisher");
    fs::write(
        dir.join("identity.toml"),
        format!(
            include_str!("../../tests/fixtures/comment-app.toml.in"),
            std::process::id()
        ),
    )
    .unwrap();
    let target = Target::new("github.com", "acme/widgets").unwrap();
    let _scope = enter_scope(Some((target, Operation::ApiRead)));
    let comment = "repos/acme/widgets/issues/7/comments";
    for args in [
        &["auth", "token"][..],
        &["auth", "login"],
        &["auth", "status", "--show-token"],
        &["auth", "status", "--hostname", "github.com", "--show-token"],
        &["auth", "status", "--hostname", "other.invalid"],
        &["auth", "status", "--unknown"],
        &["api", "repos/acme/widgets/pulls/7/merge", "-X", "PUT"][..],
        &[
            "api",
            "repos/acme/widgets/pulls/7/reviews",
            "--method",
            "POST",
        ],
        &[
            "api",
            "repos/acme/widgets/pulls/7/comments/1/replies",
            "-f",
            "body=x",
        ],
        &["api", "repos/acme/widgets/issues/7", "-X", "PATCH"],
        &[
            "api",
            "repos/acme/widgets/issues/7/labels",
            "-F",
            "labels[]=bug",
        ],
        &["api", "repos/acme/widgets/issues/comments/7", "-X", "PATCH"],
        &[
            "api",
            "repos/acme/widgets/issues/comments/7",
            "-X",
            "DELETE",
        ],
        &["api", "graphql", "-f", "query=mutation M { x }"],
        &["api", "graphql", "-f", "query=unknown"],
        &[
            "api",
            "repos/acme/widgets/rulesets/7",
            "--method",
            "PUT",
            "--input",
            "plan",
        ],
        &["api", "graphql", "--input", "plan"],
        &[
            "api",
            "graphql",
            "-f",
            "query={viewer{login}}",
            "--input",
            "-",
        ],
        &[
            "api",
            "graphql",
            "-f",
            "query={viewer{login}}",
            "-f",
            "query=mutation M{x}",
        ],
        &[
            "api",
            "repos/acme/other/issues/7/comments",
            "--method",
            "POST",
        ],
        &["api", "repos/acme/widgets/issues/../comments", "-X", "POST"],
        &["api", comment, "-X", "POST", "--method", "DELETE"],
        &["api", comment, "--unknown"],
        &["api", comment, "--input", "-", "-X", "PATCH"],
        &["pr", "merge", "7"],
    ] {
        let call = BackendCall::new(BackendProgram::Gh, args.iter().copied());
        let err = prepare_api(&call, &mut std::process::Command::new("gh"), None)
            .err()
            .unwrap();
        assert_eq!(err.kind(), "identity_operation_denied", "{args:?}");
    }
}
