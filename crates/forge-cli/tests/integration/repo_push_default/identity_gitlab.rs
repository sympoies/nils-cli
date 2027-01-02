use super::super::support::CmdOutput;
use super::{BASE, GitScenario, StubEnv, git_stub, parse_envelope, run_forge_cli_in};
use nils_test_support::git::{git, init_repo_main};
use pretty_assertions::{assert_eq, assert_ne};
use std::fs;

const REMOTE: &str = "git@code.example.invalid:group/sub/project.git";

fn run(args: &[&str], mode: &str) -> (StubEnv, CmdOutput) {
    let repo = init_repo_main();
    git(repo.path(), &["remote", "add", "origin", REMOTE]);
    let stub = StubEnv::new()
        .gh_stub("#!/bin/sh\necho gh >> \"$CALLS\"\nexit 1\n")
        .glab_stub(
            r#"#!/bin/sh
echo session >> "$CALLS"
test "$*" = 'config get token --host code.example.invalid' || exit 1
echo synthetic-project-token
"#,
        );
    let root = stub.tempdir.path();
    stub.write_stub("curl",r#"#!/bin/sh
test "$(cat)" = 'Authorization: Bearer synthetic-project-token' || exit 91
test "$1" = -q || exit 92
case " $* " in *synthetic*|*--location*|*" -L "*) exit 93;; esac
for arg in '--proto =https' '--max-redirs 0' '--header @-' '--include' '--max-time'; do
  case " $* " in *" $arg "*) ;; *) exit 94;; esac
done
case " $* " in
  *" https://code.example.invalid/api/v4/user "*)
    echo actor >> "$CALLS"
    printf 'HTTP/2 200\r\n\r\n{"username":"account-a"}';;
  *" https://code.example.invalid/api/v4/projects/group%2Fsub%2Fproject "*)
    echo project >> "$CALLS"
    if test "$MODE" = expired; then
      printf 'HTTP/2 401\r\n\r\n{}'
      exit 0
    fi
    if test "$MODE" = redirect; then
      printf 'HTTP/2 302\r\nLocation: https://redirect.invalid\r\n\r\nsynthetic-project-token'
      exit 0
    fi
    host=code.example.invalid
    path=project
    if test "$MODE" = wrong-host; then host=other.invalid; fi
    if test "$MODE" = wrong-path; then path=other; fi
    printf 'HTTP/2 200\r\n\r\n{"path":"%s","namespace":{"full_path":"group/sub"},"web_url":"https://%s/group/sub/%s","default_branch":"main"}' "$path" "$host" "$path";;
  *) echo unexpected >> "$CALLS"; exit 99;;
esac
"#);
    let config = root.join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    let ops = if mode == "no-push" {
        "'api_read','git_read'"
    } else {
        "'api_read','git_read','git_push'"
    };
    fs::write(
        config.join("identity.toml"),
        format!(
            r#"version=1
gitlab_hosts=['code.example.invalid']
[credentials.lab]
kind='glab_session'
host='code.example.invalid'
[profiles.lab]
expected_login='account-a'
credential='lab'
commit_name='Example'
commit_email='example@example.invalid'
signing_fingerprint='AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
operations=[{ops}]
[principals.contributor]
profiles=['lab']
[[rules]]
id='nested'
principal='contributor'
profile='lab'
repo='code.example.invalid/group/sub/project'
"#
        ),
    )
    .unwrap();
    let delivery = git_stub(
        &root.join("pushed").to_string_lossy(),
        &root.join("git.log").to_string_lossy(),
        GitScenario {
            push_urls: REMOTE,
            after_push_remote: if mode == "stale" { BASE } else { super::HEAD },
            ..Default::default()
        },
    );
    let delivery = stub.write_stub("delivery-git", &delivery);
    let reason = root.join("reason");
    fs::write(&reason, "Exercise the protected delivery path.").unwrap();
    let path = format!("{}:{}", root.display(), std::env::var("PATH").unwrap());
    let calls = root.join("calls");
    let stub = stub
        .env("PATH", path)
        .env("CALLS", calls.to_string_lossy())
        .env("MODE", mode)
        .env("FORGE_CLI_GIT_BIN", delivery.to_string_lossy())
        .env("FORGE_IDENTITY_PRINCIPAL", "contributor")
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
    let mut argv = vec!["--provider", "gitlab", "--host", "code.example.invalid"];
    if mode != "text" {
        argv.extend(["--format", "json"]);
    }
    argv.extend_from_slice(args);
    if args.contains(&"push-default") {
        argv.extend([
            "--expected-base",
            BASE,
            "--reason-file",
            reason.to_str().unwrap(),
        ]);
    }
    if mode == "expired" {
        let first = run_forge_cli_in(&stub, &argv, Some(repo.path()));
        assert!(
            first.stdout.contains("identity_credential_missing"),
            "{}",
            first.stdout
        );
    }
    let output = run_forge_cli_in(&stub, &argv, Some(repo.path()));
    for text in [
        &output.stdout,
        &output.stderr,
        &fs::read_to_string(
            stub.tempdir
                .path()
                .join("xdg-state/forge-cli/identity-audit.jsonl"),
        )
        .unwrap_or_default(),
    ] {
        assert!(!text.contains("synthetic-project-token") && !text.contains("redirect.invalid"));
    }
    (stub, output)
}

#[test]
fn gitlab_project_read_and_default_push_pin_the_nested_project() {
    for command in ["view", "push-default"] {
        let (stub, out) = run(&["repo", command], "ok");
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        let calls = fs::read_to_string(stub.tempdir.path().join("calls")).unwrap();
        assert_eq!(calls.matches("project").count(), 1);
        assert!(
            calls
                .lines()
                .all(|line| matches!(line, "actor" | "session" | "project"))
        );
        let data = &parse_envelope(&out.stdout)["data"];
        if command == "push-default" {
            assert_eq!(data["pushed"], true);
            assert_eq!(data["repository"], "group/sub/project");
            assert!(stub.tempdir.path().join("pushed").exists());
            let audit = fs::read_to_string(
                stub.tempdir
                    .path()
                    .join("xdg-state/forge-cli/identity-audit.jsonl"),
            )
            .unwrap();
            for operation in ["api_read", "git_read", "git_push"] {
                assert!(
                    audit.lines().any(|line| {
                        let row: serde_json::Value = serde_json::from_str(line).unwrap();
                        row["operation"] == operation
                            && row["outcome"] == "execution_succeeded"
                            && row["actor"] == "account-a"
                    }),
                    "missing {operation} execution audit"
                );
            }
        } else {
            assert_eq!(data["owner"], "group/sub");
            assert_eq!(calls, "session\nactor\nproject\n");
        }
    }
}

#[test]
fn gitlab_never_pushes_after_untrusted_metadata_or_denied_git_permission() {
    for mode in ["redirect", "wrong-host", "wrong-path", "no-push"] {
        let (stub, out) = run(&["repo", "push-default"], mode);
        assert_ne!(out.code, 0);
        let refusal = match mode {
            "redirect" => "identity_gitlab_project_unavailable",
            "no-push" => "identity_operation_denied",
            _ => "identity_target_ambiguous",
        };
        assert!(out.stdout.contains(refusal), "{mode}: {}", out.stdout);
        assert!(!stub.tempdir.path().join("pushed").exists());
        let calls = fs::read_to_string(stub.tempdir.path().join("calls")).unwrap_or_default();
        assert_eq!(
            calls.matches("project").count(),
            1,
            "{mode}: {}",
            out.stdout
        );
    }
}

#[test]
fn gitlab_protected_merge_request_and_api_write_refuse_before_lookup() {
    for args in [
        &["pr", "view", "1"][..],
        &["identity", "explain", "--operation", "api-write"],
    ] {
        let (stub, out) = run(args, "ok");
        assert_eq!(out.code, 65);
        assert!(
            out.stdout.contains("identity_provider_unsupported"),
            "{}",
            out.stdout
        );
        assert!(!stub.tempdir.path().join("calls").exists());
    }
}

#[test]
fn gitlab_explain_names_the_probe_without_reading_credentials() {
    for mode in ["json", "text"] {
        let (stub, out) = run(&["identity", "explain"], mode);
        assert_eq!(out.code, 0);
        assert!(out.stdout.contains("GET /api/v4/user (curl)"));
        assert!(out.stdout.contains("project metadata only"));
        assert!(!stub.tempdir.path().join("calls").exists());
        assert!(
            !stub
                .tempdir
                .path()
                .join("xdg-state/forge-cli/identity-audit.jsonl")
                .exists()
        );
    }
}

#[test]
fn gitlab_project_rejection_invalidates_actor_verification() {
    let (stub, out) = run(&["repo", "view"], "expired");
    assert!(out.stdout.contains("identity_credential_missing"));
    let calls = fs::read_to_string(stub.tempdir.path().join("calls")).unwrap();
    assert_eq!(calls.matches("actor").count(), 2);
}

#[test]
fn gitlab_project_plan_shows_the_pinned_read_without_lookup() {
    let (stub, out) = run(&["--dry-run", "repo", "view"], "ok");
    assert_eq!(out.code, 0);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["plan"][0], "curl");
    assert!(
        out.stdout
            .contains("https://code.example.invalid/api/v4/projects/group%2Fsub%2Fproject")
    );
    assert!(!stub.tempdir.path().join("calls").exists());
}

#[test]
fn gitlab_failed_readback_does_not_repeat_the_push() {
    let (stub, out) = run(&["repo", "push-default"], "stale");
    assert_ne!(out.code, 0);
    let log = fs::read_to_string(stub.tempdir.path().join("git.log")).unwrap();
    assert_eq!(log.matches("push --porcelain").count(), 1);
    assert_eq!(log.matches("ls-remote").count(), 2);
}
