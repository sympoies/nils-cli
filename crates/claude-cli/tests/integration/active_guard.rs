use super::*;
use nils_test_support::cmd::CmdOutput;
use pretty_assertions::{assert_eq, assert_ne};
use std::fs;

const USE: &[&str] = &["auth", "use", "max", "--format", "json"];
const SAVE: &[&str] = &["auth", "save", "saved", "--yes", "--format", "json"];
const REFRESH: &[&str] = &["auth", "refresh", "max", "--format", "json"];
const AUTO: &[&str] = &["auth", "auto-refresh", "--format", "json"];
const PULL: &[&str] = &[
    "auth",
    "remote",
    "pull",
    "--ssh",
    "authority",
    "--current",
    "--access-only",
    "--write-active",
    "--format",
    "json",
];

fn fixture() -> Fixture {
    let fx = Fixture::new();
    fx.write_active_login("canary-file", "alpha");
    fx.write_profile("max", "canary-old", "canary-profile", SOON_MS, "beta");
    fs::write(fx.secret_dir().join("current"), "max\n").unwrap();
    fake_refresh_login(
        &fx,
        &json!({"claudeAiOauth":oauth("canary-new","canary-rotated",FUTURE_MS)}).to_string(),
    );
    let payload = json!({"profile":"max","claudeAiOauth":oauth("canary-pull","",FUTURE_MS),"oauthAccount":account_json("beta")});
    fx.script("ssh",&format!("#!/bin/sh\nprintf '%s' \"$*\" > \"$CLAUDE_SECRET_DIR/ssh.args\"\nprintf '%s' '{payload}'\n"));
    fx
}

fn with_keychain(fx: &Fixture, token: &str) -> CmdOptions {
    let item = json!({"claudeAiOauth":oauth("canary-item",token,FUTURE_MS)});
    write_json(&fx.root.join("item"), &item);
    fx.script(
        "security",
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$STORE/security.args"
if [ "$1" = find-generic-password ]; then
    cat "$STORE/item"
elif [ "$1" = -i ]; then
    cat >/dev/null
    touch "$STORE/written"
else
    exit 1
fi
"#,
    );
    fx.options()
        .with_env("CLAUDE_AUTH_KEYCHAIN", "on")
        .with_env(
            "CLAUDE_AUTH_SECURITY_BIN",
            &path_str(&fx.bin.join("security")),
        )
        .with_env("STORE", &path_str(&fx.root))
}

fn checked(fx: &Fixture, args: &[&str], options: &CmdOptions) -> CmdOutput {
    let out = run(args, options);
    for text in [
        stdout(&out),
        stderr(&out),
        fs::read_to_string(fx.root.join("security.args")).unwrap_or_default(),
        fs::read_to_string(fx.secret_dir().join("ssh.args")).unwrap_or_default(),
    ] {
        assert!(!text.contains("canary"), "credential leaked");
    }
    out
}

fn archives(fx: &Fixture) -> Vec<PathBuf> {
    let mut paths = fs::read_dir(fx.secret_dir().join("recovery"))
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

fn check_archive(args: &[&str]) {
    let fx = fixture();
    let output = checked(&fx, args, &fx.options());
    assert_exit(&output, 0);
    let file = fx.config_dir().join(".credentials.json");
    assert_eq!(read_json(&file)["claudeAiOauth"]["refreshToken"], "");
    let paths = archives(&fx);
    assert_eq!(paths.len(), 1, "missing outgoing login");
    let login = read_json(&paths[0]);
    assert!(login["claudeAiOauth"]["refreshToken"] == "canary-file");
    assert_eq!(login["oauthAccount"], account_json("alpha"));
    assert!(login.get("mcpOAuth").is_none());
    assert_eq!(mode(&paths[0]), 0o600);
    assert_eq!(mode(&fx.secret_dir().join("recovery")), 0o700);
    assert_eq!(
        output.stdout_json()["result"]["archived_files"],
        json!(paths)
    );
    assert_eq!(stderr(&output).lines().count(), 1);
    assert!(stderr(&output).contains(&path_str(&paths[0])));
    fx.write_active_login("canary-file", "alpha");
    let retry = checked(&fx, USE, &fx.options());
    assert_exit(&retry, 0);
    assert_eq!(archives(&fx), paths);
    assert!(stderr(&retry).is_empty());
    assert!(
        retry.stdout_json()["result"]
            .get("archived_files")
            .is_none()
    );
}

#[test]
fn use_preserves_unsaved_login() {
    check_archive(USE);
}
#[test]
fn pull_preserves_unsaved_login() {
    check_archive(PULL);
}
#[test]
fn current_refresh_preserves_unsaved_login() {
    check_archive(REFRESH);
}
#[test]
fn due_refresh_preserves_unsaved_login() {
    check_archive(AUTO);
}

#[test]
fn save_protects_a_different_keychain_login() {
    let fx = fixture();
    let options = with_keychain(&fx, "canary-keychain");
    let output = checked(&fx, SAVE, &options);
    assert_exit(&output, 0);
    assert!(fx.profile("saved")["claudeAiOauth"]["refreshToken"] == "canary-file");
    assert!(fx.root.join("written").exists());
    let paths = archives(&fx);
    assert_eq!(paths.len(), 1, "missing independent Keychain login");
    assert!(read_json(&paths[0])["claudeAiOauth"]["refreshToken"] == "canary-keychain");
    assert_eq!(
        output.stdout_json()["result"]["archived_files"],
        json!(paths)
    );
}

#[test]
fn auto_keychain_protection_is_independent_of_the_file_match() {
    for args in [USE, PULL, SAVE] {
        let fx = fixture();
        fx.write_profile("saved", "saved", "canary-file", SOON_MS, "alpha");
        // Even a saved token under the file account cannot establish the
        // owner of an unrelated Keychain item.
        fx.write_profile("other", "other", "canary-profile", SOON_MS, "alpha");
        let previous = fx.profile("saved");
        let options = with_keychain(&fx, "canary-profile");
        fs::write(fx.secret_dir().join("recovery"), "blocked").unwrap();
        let out = checked(&fx, args, &options);
        assert_exit(&out, 1);
        assert_eq!(
            out.stdout_json()["error"]["code"],
            "login-protection-failed"
        );
        assert!(fx.profile("saved") == previous);
        assert!(!fx.root.join("written").exists());
        assert!(
            read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
                == "canary-file"
        );
        assert_eq!(
            read_json(&fx.config_dir().join(".claude.json"))["oauthAccount"],
            account_json("alpha")
        );
        let discard = checked(&fx, &[args, &["--discard-unsaved"]].concat(), &options);
        assert_exit(&discard, 0);
        assert!(fx.root.join("written").exists());
    }
}

#[test]
fn both_unsaved_logins_are_reported_once() {
    let fx = fixture();
    let options = with_keychain(&fx, "canary-keychain");
    let out = checked(&fx, USE, &options);
    assert_exit(&out, 0);
    let paths = archives(&fx);
    assert_eq!(paths.len(), 2);
    let reported = out.stdout_json()["result"]["archived_files"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(reported.len(), 2);
    assert_eq!(stderr(&out).lines().count(), 2);
    for path in &paths {
        assert!(reported.contains(&json!(path)));
        assert!(stderr(&out).contains(&path_str(path)));
    }
    for token in ["canary-file", "canary-keychain"] {
        assert!(
            paths
                .iter()
                .any(|p| read_json(p)["claudeAiOauth"]["refreshToken"] == token)
        );
    }
}

#[test]
fn only_a_matching_account_and_token_count_as_saved() {
    for (owner, token, expires, expected) in [
        ("alpha", "canary-file", SOON_MS, 0),
        ("alpha", "different", SOON_MS, 1),
        ("alpha", "different", FUTURE_MS + 1, 1),
        ("alpha", "", FUTURE_MS, 1),
        ("beta", "canary-file", FUTURE_MS, 1),
    ] {
        let fx = fixture();
        fx.write_profile("saved", "saved", token, expires, owner);
        let output = checked(&fx, USE, &fx.options());
        assert_exit(&output, 0);
        assert_eq!(archives(&fx).len(), expected);
        assert_eq!(stderr(&output).is_empty(), expected == 0);
    }
}

#[test]
fn failure_precedes_exchange_and_replacement() {
    for args in [REFRESH, AUTO] {
        let fx = fixture();
        fs::write(fx.secret_dir().join("recovery"), "blocked").unwrap();
        let before = fx.profile("max");
        let output = checked(&fx, args, &fx.options());
        assert_exit(&output, 1);
        assert_eq!(
            output.stdout_json()["error"]["code"],
            "login-protection-failed"
        );
        assert!(fx.profile("max") == before);
        assert!(
            read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
                == "canary-file"
        );
        let discard = checked(&fx, &[args, &["--discard-unsaved"]].concat(), &fx.options());
        if args == AUTO {
            assert_ne!(discard.code, 0);
        } else {
            assert_exit(&discard, 0);
        }
    }
}

#[test]
fn refresh_recognizes_only_the_token_it_exchanged() {
    for token in ["canary-profile", "canary-third"] {
        let fx = fixture();
        fx.write_active_login(token, "beta");
        let out = checked(&fx, REFRESH, &fx.options());
        assert_exit(&out, 0);
        assert!(fx.profile("max")["claudeAiOauth"]["refreshToken"] == "canary-rotated");
        if token == "canary-profile" {
            assert!(archives(&fx).is_empty() && stderr(&out).is_empty());
        } else {
            assert_eq!(archives(&fx).len(), 1);
            assert!(read_json(&archives(&fx)[0])["claudeAiOauth"]["refreshToken"] == token);
        }
    }
}

#[test]
fn a_login_changed_during_exchange_is_rechecked() {
    let fx = fixture();
    fx.write_active_login("canary-profile", "beta");
    let active = fx.config_dir().join(".credentials.json");
    let changed = json!({"claudeAiOauth":oauth("access","canary-third",FUTURE_MS)});
    let script = fs::read_to_string(fx.bin.join("claude")).unwrap();
    fx.script(
        "claude",
        &format!(
            "{script}\nprintf '%s' '{changed}' > '{}'\n",
            active.display()
        ),
    );
    let out = checked(&fx, REFRESH, &fx.options());
    assert_exit(&out, 0);
    assert_eq!(archives(&fx).len(), 1);
    assert!(read_json(&archives(&fx)[0])["claudeAiOauth"]["refreshToken"] == "canary-third");
}

#[test]
fn cannot_read_or_lock_means_no_replacement() {
    let fx = fixture();
    fs::create_dir(fx.secret_dir().join(".lock")).unwrap();
    let out = checked(&fx, PULL, &fx.options());
    assert_eq!(out.stdout_json()["error"]["code"], "store-lock-failed");
    assert!(
        read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
            == "canary-file"
    );
    let fx = fixture();
    let path = fx.config_dir().join(".credentials.json");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let out = checked(&fx, USE, &fx.options());
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "login-protection-failed"
    );
    assert!(path.is_dir());
    let fx = fixture();
    let opts = with_keychain(&fx, "canary-keychain");
    fx.script("security", "#!/bin/sh\necho canary-error >&2\nexit 1\n");
    let out = checked(&fx, USE, &opts);
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "login-protection-failed"
    );
    assert!(
        read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
            == "canary-file"
    );
}

#[test]
fn interrupted_keychain_write_leaves_both_tokens_recoverable() {
    let fx = fixture();
    let opts = with_keychain(&fx, "canary-keychain");
    fx.script(
        "security",
        r#"#!/bin/sh
if [ "$1" = find-generic-password ]; then cat "$STORE/item"; exit 0; fi
kill -TERM $$
"#,
    );
    let out = checked(&fx, USE, &opts);
    assert_eq!(out.stdout_json()["result"]["keychain"], "unavailable");
    assert_eq!(archives(&fx).len(), 2);
}

#[test]
fn profile_operations_leave_recovery_alone() {
    let fx = fixture();
    let opts = fx.options();
    assert_exit(&checked(&fx, USE, &opts), 0);
    let paths = archives(&fx);
    assert_eq!(paths.len(), 1);
    let name = paths[0].file_name().unwrap().to_str().unwrap();
    let list = checked(&fx, &["auth", "current", "--format", "json"], &opts);
    assert_eq!(list.stdout_json()["result"]["profiles"], json!(["max"]));
    fx.write_profile("max", "exported", "canary-profile", FUTURE_MS, "beta");
    let export = checked(
        &fx,
        &["auth", "remote", "export", "--all", "--access-only"],
        &opts,
    );
    assert_exit(&export, 0);
    assert_eq!(
        export.stdout_json()["profiles"].as_array().unwrap().len(),
        1
    );
    for args in [
        &["auth", "remote", "export", "--name", name, "--access-only"][..],
        &["auth", "remove", "--yes", name],
    ] {
        assert_ne!(checked(&fx, args, &opts).code, 0);
    }
    assert_eq!(archives(&fx), paths);
}

#[test]
fn a_saved_source_and_identical_keychain_copy_need_no_archive() {
    let fx = fixture();
    let opts = with_keychain(&fx, "canary-file");
    let out = checked(&fx, SAVE, &opts);
    assert_exit(&out, 0);
    assert!(stderr(&out).is_empty());
    assert!(archives(&fx).is_empty());
    assert!(fx.root.join("written").exists());
}

#[test]
fn interrupted_refresh_reports_the_preflight_archive() {
    let fx = fixture();
    fx.script("claude", "#!/bin/sh\nkill -TERM $$\n");
    let out = checked(&fx, REFRESH, &fx.options());
    assert_exit(&out, 1);
    let paths = archives(&fx);
    assert_eq!(paths.len(), 1);
    assert_eq!(out.stdout_json()["result"]["archived_files"], json!(paths));
    assert!(
        read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
            == "canary-file"
    );
}

#[test]
fn a_file_change_during_keychain_revalidation_stops_both_writes() {
    let fx = fixture();
    let opts = with_keychain(&fx, "canary-keychain");
    fx.script("security",r#"#!/bin/sh
if [ "$1" = find-generic-password ]; then
    if [ -f "$STORE/read" ]; then
        printf '%s' '{"claudeAiOauth":{"refreshToken":"canary-outside"}}' > "$CLAUDE_CONFIG_DIR/.credentials.json"
    fi
    touch "$STORE/read"
    cat "$STORE/item"
else
    touch "$STORE/written"
fi
"#);
    let out = checked(&fx, USE, &opts);
    assert_exit(&out, 1);
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "login-protection-failed"
    );
    assert!(!fx.root.join("written").exists());
    assert!(
        read_json(&fx.config_dir().join(".credentials.json"))["claudeAiOauth"]["refreshToken"]
            == "canary-outside"
    );
}

#[test]
fn discard_respects_keychain_mode_without_writing_an_unreadable_item() {
    for (failure, code, status) in [
        ("exit 36", "keychain-unavailable", 1),
        ("echo canary-invalid", "keychain-item-invalid", 65),
    ] {
        for args in [USE, PULL] {
            let fx = fixture();
            let options = with_keychain(&fx, "canary-keychain");
            fx.script(
                "security",
                &format!(
                    r#"#!/bin/sh
if [ "$1" = find-generic-password ]; then
    {failure}
else
    touch "$STORE/written"
fi
"#
                ),
            );
            let discard = [args, &["--discard-unsaved"]].concat();
            let out = checked(&fx, &discard, &options);
            assert_eq!(out.code, 0);
            assert_eq!(out.stdout_json()["result"]["keychain"], "unavailable");
            assert!(archives(&fx).is_empty());
            assert!(!fx.root.join("written").exists());
            if args == PULL {
                let required = [discard.as_slice(), &["--keychain", "required"]].concat();
                let out = checked(&fx, &required, &options);
                assert_exit(&out, status);
                assert_eq!(out.stdout_json()["error"]["code"], code);
                assert!(!fx.root.join("written").exists());
            }
            // Without a file login, save needs the Keychain as its source.
            fs::remove_file(fx.config_dir().join(".credentials.json")).unwrap();
            let save = [SAVE, &["--discard-unsaved"]].concat();
            let out = checked(&fx, &save, &options);
            assert_exit(&out, status);
            assert_eq!(out.stdout_json()["error"]["code"], code);
            assert!(!fx.root.join("written").exists());
            let protected = checked(&fx, args, &options);
            assert_exit(&protected, 1);
            let error = &protected.stdout_json()["error"];
            assert_eq!(error["code"], "login-protection-failed");
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("--discard-unsaved")
            );
            assert!(!fx.root.join("written").exists());
        }
    }
}

#[test]
fn auto_refuses_a_keychain_change_after_file_projection() {
    let fx = fixture();
    let opts = with_keychain(&fx, "canary-keychain");
    fx.script(
        "security",
        r#"#!/bin/sh
if [ "$1" = find-generic-password ]; then
    case "$(cat "$CLAUDE_CONFIG_DIR/.credentials.json")" in
    *canary-file*)
        cat "$STORE/item" ;;
    *)
        printf '%s' '{"claudeAiOauth":{"refreshToken":"canary-outside"}}' > "$STORE/item"
        cat "$STORE/item" ;;
    esac
else
    touch "$STORE/written"
fi
"#,
    );
    let out = checked(&fx, USE, &opts);
    assert_exit(&out, 1);
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "login-protection-failed"
    );
    assert!(!fx.root.join("written").exists());
    assert!(read_json(&fx.root.join("item"))["claudeAiOauth"]["refreshToken"] == "canary-outside");
}
