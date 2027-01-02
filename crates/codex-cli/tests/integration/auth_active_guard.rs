// `auth use` and `auth login` keep an unsaved login recoverable. Races that
// need a paused writer run in the unit tests of `auth::active_guard`.
#[path = "auth_remote_guard.rs"]
mod remote;

use nils_test_support::cmd::{self, CmdOptions, CmdOutput};
use nils_test_support::{bin, write_exe};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::json;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

const USE: &[&str] = &["auth", "use", "next"];
const LOGIN: &[&str] = &["auth", "login"];
const LOGIN_METHODS: [&[&str]; 3] = [&[], &["--device-code"], &["--api-key"]];

/// Synthetic logins. Every token contains `canary`, which no output may show.
fn login(account: &str, refresh: &str) -> String {
    json!({
        "tokens": {
            // {"sub":"a","email":"alpha@example.com"}
            "id_token": "e30.eyJzdWIiOiJhIiwiZW1haWwiOiJhbHBoYUBleGFtcGxlLmNvbSJ9.canary",
            "access_token": "canary-access",
            "refresh_token": refresh,
            "account_id": account,
        },
        "last_refresh": "2025-01-20T12:34:56Z",
    })
    .to_string()
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    /// `next.json` is the saved login every `auth use` below switches to.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["secrets", "cache", "upstream", "bin"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let fixture = Self { dir };
        fs::write(
            fixture.path("secrets/next.json"),
            login("next", "canary-next"),
        )
        .unwrap();
        // The upstream program rewrites its own login file in place.
        write_exe(
            &fixture.path("bin"),
            "codex",
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG"
if [ -n "${USE_BIN:-}" ]; then
    "$USE_BIN" auth use next >/dev/null || exit 9
fi
: > "$CODEX_HOME/auth.json"
if [ -n "${STUB_INTERRUPT:-}" ]; then
    kill -9 $$
fi
printf '{"tokens":{"access_token":"replaced"}}' > "$CODEX_HOME/auth.json"
"#,
        );
        fixture
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn active(&self) -> PathBuf {
        self.path("auth.json")
    }

    fn upstream(&self) -> PathBuf {
        self.path("upstream/auth.json")
    }

    fn run_with(&self, args: &[&str], envs: &[(&str, &str)]) -> CmdOutput {
        let mut options = CmdOptions::default()
            .with_path_prepend(&self.path("bin"))
            .with_envs(envs);
        for (key, path) in [
            ("CODEX_AUTH_FILE", self.active()),
            ("CODEX_SECRET_DIR", self.path("secrets")),
            ("CODEX_SECRET_CACHE_DIR", self.path("cache")),
            ("CODEX_HOME", self.path("upstream")),
            ("STUB_LOG", self.path("codex.log")),
        ] {
            options = options.with_env(key, path.to_str().unwrap());
        }
        let output = cmd::run_with(&bin::resolve("codex-cli"), args, &options);
        for text in [output.stdout_text(), output.stderr_text()] {
            assert!(!text.contains("canary"), "credential content in output");
        }
        output
    }

    fn run(&self, args: &[&str]) -> CmdOutput {
        self.run_with(args, &[])
    }

    fn launches(&self) -> String {
        fs::read_to_string(self.path("codex.log")).unwrap_or_default()
    }

    fn archives(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.path("secrets/recovery")) else {
            return Vec::new();
        };
        entries.map(|entry| entry.unwrap().path()).collect()
    }

    /// The archived logins, sorted.
    fn archived(&self) -> Vec<String> {
        let mut contents: Vec<_> = self
            .archives()
            .iter()
            .map(|path| fs::read_to_string(path).unwrap())
            .collect();
        contents.sort();
        contents
    }
}

#[test]
fn use_archives_an_unsaved_login_before_replacing_it() {
    let fixture = Fixture::new();
    let unsaved = login("a", "canary-unsaved");
    fs::write(fixture.active(), &unsaved).unwrap();

    assert_eq!(fixture.run(&["auth", "use", "next"]).code, 0);
    assert!(fs::read_to_string(fixture.active()).unwrap() == login("next", "canary-next"));
    assert_eq!(fixture.archived(), [unsaved]);
}

#[test]
fn login_archives_unsaved_logins_before_the_upstream_launch() {
    for method in LOGIN_METHODS {
        for format in ["text", "json"] {
            let fixture = Fixture::new();
            let configured = login("a", "canary-configured");
            let upstream = login("b", "canary-upstream");
            fs::write(fixture.active(), &configured).unwrap();
            fs::write(fixture.upstream(), &upstream).unwrap();

            let args = [&["auth", "login", "--format", format], method].concat();
            assert_eq!(fixture.run(&args).code, 0);
            assert!(fs::read_to_string(fixture.upstream()).unwrap() != upstream);
            assert_eq!(fixture.archived(), [configured, upstream]);
            assert!(!fixture.launches().contains("canary"));
        }
    }
}

#[test]
fn use_archives_a_token_that_sync_refused_to_save() {
    let fixture = Fixture::new();
    let active = login("a", "canary-active").replace("2025-01-20T12:34:56Z", "unknown");
    fs::write(fixture.active(), &active).unwrap();
    fs::write(fixture.path("secrets/a.json"), login("a", "canary-saved")).unwrap();

    let output = fixture.run(&["auth", "use", "next"]);
    assert_eq!(output.code, 0);
    assert!(output.stderr_text().contains("refresh-order-unknown"));
    assert_eq!(fixture.archived(), [active]);
}

#[test]
fn login_archives_a_token_rotated_after_the_last_save() {
    let fixture = Fixture::new();
    let saved = login("a", "canary-saved");
    let rotated = login("a", "canary-rotated").replace("2025-01", "2025-02");
    fs::write(fixture.path("secrets/a.json"), &saved).unwrap();
    fs::write(fixture.upstream(), &rotated).unwrap();

    assert_eq!(fixture.run(&["auth", "login"]).code, 0);
    assert_eq!(fixture.archived(), [rotated]);
    // An archive is not a sync.
    assert!(fs::read_to_string(fixture.path("secrets/a.json")).unwrap() == saved);
}

#[test]
fn each_new_archive_is_reported_once_and_kept_private() {
    for (command, result_len) in [(USE, 5), (LOGIN, 4)] {
        let fixture = Fixture::new();
        let args = [command, &["--format", "json"]].concat();
        for (run, account) in [(0, "a"), (1, "a"), (2, "b")] {
            fs::write(fixture.active(), login(account, "canary-unsaved")).unwrap();
            let before = fixture.archives();
            let output = fixture.run(&args);
            assert_eq!(output.code, 0);
            let result = &output.stdout_json()["result"];
            if run == 1 {
                // An identical login is already archived.
                assert_eq!(fixture.archives(), before);
                assert_eq!(output.stderr_text(), "");
                assert_eq!(result.as_object().unwrap().len(), result_len - 1);
                continue;
            }
            let new: Vec<_> = fixture
                .archives()
                .into_iter()
                .filter(|path| !before.contains(path))
                .collect();
            assert_eq!(new.len(), 1);
            assert_eq!(result["archived_files"], json!(new));
            assert_eq!(result.as_object().unwrap().len(), result_len);
            assert_eq!(output.stderr_text().lines().count(), 1);
            assert!(output.stderr_text().contains(new[0].to_str().unwrap()));
            for (path, mode) in [(new[0].as_path(), 0o600), (new[0].parent().unwrap(), 0o700)] {
                assert_eq!(
                    fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    mode
                );
            }
        }
    }
}

#[test]
fn a_login_that_loses_no_token_is_replaced_without_a_message() {
    let active = login("a", "canary-active");
    let newer = login("a", "canary-newer").replace("2025-01", "2025-02");
    for command in [USE, LOGIN] {
        for (name, active, saved) in [
            ("missing", None, None),
            ("access only", Some(login("a", "")), None),
            (
                "placeholder",
                Some(login("a", "codex-remote-access-only-placeholder")),
                None,
            ),
            ("same token", Some(active.clone()), Some(active.clone())),
            // A sync refuses this copy and says so, as before.
            ("newer profile", Some(active.clone()), Some(newer.clone())),
        ] {
            let fixture = Fixture::new();
            if let Some(active) = &active {
                fs::write(fixture.active(), active).unwrap();
            }
            if let Some(saved) = &saved {
                fs::write(fixture.path("secrets/a.json"), saved).unwrap();
            }
            let output = fixture.run(command);
            assert_eq!(output.code, 0, "{name}");
            assert!(!output.stderr_text().contains("archived"), "{name}");
            assert!(!fixture.path("secrets/recovery").exists(), "{name}");
        }
    }
}

#[test]
fn only_an_independent_copy_of_the_same_account_counts_as_saved() {
    let unsaved = login("a", "canary-unsaved");
    for command in [USE, LOGIN] {
        for case in ["nickname", "link", "unknown identity", "damaged"] {
            let fixture = Fixture::new();
            let profile = fixture.path("secrets/a.json");
            let active = match case {
                // The marker and the nickname name `a`, but hold another account.
                "nickname" => {
                    fs::write(&profile, login("b", "canary-unsaved")).unwrap();
                    unsaved.clone()
                }
                "link" => {
                    symlink(fixture.active(), &profile).unwrap();
                    unsaved.clone()
                }
                "unknown identity" => {
                    let opaque = json!({"refresh_token": "canary-unsaved"}).to_string();
                    fs::write(&profile, &opaque).unwrap();
                    opaque
                }
                _ => unsaved[..unsaved.len() - 1].to_string(),
            };
            fs::write(fixture.active(), &active).unwrap();
            assert_eq!(fixture.run(command).code, 0, "{case}");
            assert_eq!(fixture.archived(), [active], "{case}");
        }
    }
}

#[test]
fn a_login_that_cannot_be_protected_stays_in_place() {
    for command in [USE, LOGIN] {
        for case in ["archive", "lock", "unreadable"] {
            let fixture = Fixture::new();
            let unsaved = login("a", "canary-unsaved");
            fs::write(fixture.active(), &unsaved).unwrap();
            match case {
                "archive" => fs::write(fixture.path("secrets/recovery"), "").unwrap(),
                "lock" => symlink("elsewhere", fixture.path("auth.json.lock")).unwrap(),
                _ => {
                    // A directory is unreadable for every user, root included.
                    fs::remove_file(fixture.active()).unwrap();
                    fs::create_dir(fixture.active()).unwrap();
                }
            }

            let args = [command, &["--format", "json"]].concat();
            let output = fixture.run(&args);
            assert_eq!(output.code, 1, "{case}");
            let code = match (command == USE, case) {
                (true, "lock") => "apply-failed",
                _ => "login-protection-failed",
            };
            assert_eq!(output.stdout_json()["error"]["code"], code, "{case}");
            assert_eq!(fixture.launches(), "", "{case}");
            assert!(fixture.archived().is_empty(), "{case}");
            if case == "unreadable" {
                assert!(fixture.active().is_dir());
            } else {
                assert!(fs::read_to_string(fixture.active()).unwrap() == unsaved);
            }

            if case == "archive" {
                let args = [command, &["--discard-unsaved"]].concat();
                let output = fixture.run(&args);
                assert_eq!(output.code, 0);
                assert_eq!(output.stderr_text(), "");
            }
        }
    }
}

#[test]
fn an_interrupted_login_can_be_restored_from_the_archive() {
    let fixture = Fixture::new();
    let unsaved = login("a", "canary-unsaved");
    fs::write(fixture.upstream(), &unsaved).unwrap();
    let output = fixture.run_with(LOGIN, &[("STUB_INTERRUPT", "1")]);
    assert_eq!(output.code, 1);
    assert_eq!(fs::read_to_string(fixture.upstream()).unwrap(), "");

    let archive = fixture.archives().pop().expect("archive");
    fs::copy(archive, fixture.path("secrets/restored.json")).unwrap();
    assert_eq!(fixture.run(&["auth", "use", "restored"]).code, 0);
    assert!(fs::read_to_string(fixture.active()).unwrap() == unsaved);
}

#[test]
fn login_releases_the_credential_locks_before_the_upstream_launch() {
    let fixture = Fixture::new();
    fs::write(fixture.active(), login("a", "canary-unsaved")).unwrap();
    let bin = bin::resolve("codex-cli");
    let output = fixture.run_with(LOGIN, &[("USE_BIN", bin.to_str().unwrap())]);
    assert_eq!(output.code, 0);
    assert!(fs::read_to_string(fixture.active()).unwrap() == login("next", "canary-next"));
}

#[test]
fn profile_commands_never_pick_up_an_archive() {
    let fixture = Fixture::new();
    let unsaved = login("a", "canary-unsaved");
    fs::write(fixture.active(), &unsaved).unwrap();
    assert_eq!(fixture.run(USE).code, 0);
    let archives = fixture.archives();
    let name = archives[0].file_name().unwrap().to_str().unwrap();

    // Only the archive holds this account, with an older token than the login.
    let newer = login("a", "canary-newer").replace("2025-01", "2025-02");
    fs::write(fixture.active(), &newer).unwrap();
    let sync = fixture.run(&["auth", "sync", "--format", "json"]);
    assert_eq!(sync.stdout_json()["result"]["synced"], 0);
    let current = fixture.run(&["auth", "current", "--format", "json"]);
    assert!(!current.stdout_text().contains("\"matched\":true"));

    let list = fixture.run(&["diag", "rate-limits", "--all", "--cached"]);
    assert_eq!(list.code, 0);
    assert!(list.stdout_text().contains("next"));
    assert!(!list.stdout_text().contains(&name[..8]));
    let select = ["account", "select", "--strategy", "current-default"];
    let select = fixture.run(&[&select[..], &["--format", "json"]].concat());
    let select = select.stdout_json();
    let candidates = select["error"]["details"]["candidates"].as_array().unwrap();
    let names: Vec<_> = candidates.iter().map(|profile| &profile["name"]).collect();
    assert_eq!(names, ["next"]);

    for command in ["use", "remove"] {
        for target in [name, "recovery", &format!("recovery/{name}")] {
            assert_ne!(fixture.run(&["auth", command, target]).code, 0);
        }
    }
    // An archive is not a backup that permits removing the last profile.
    fs::write(fixture.path("secrets/a.json"), &unsaved).unwrap();
    fs::remove_file(fixture.active()).unwrap();
    let remove = fixture.run(&["auth", "remove", "--yes", "a"]);
    assert_eq!(remove.code, 1);
    assert!(remove.stderr_text().contains("only current refresh token"));
    assert!(fixture.path("secrets/a.json").exists());

    assert_eq!(fixture.archives(), archives);
    assert_eq!(fixture.archived(), [unsaved]);
}
