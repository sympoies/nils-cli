use super::super::script;
use super::{Env, TOKEN_A, TOKEN_B, access, fs, named, run};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::os::unix::fs::symlink;

fn saved() -> Env {
    let env = Env::new();
    fs::write(env.token(), access(TOKEN_A, "a@example.invalid")).unwrap();
    assert_eq!(run(&env, &["auth", "save", "alpha"]).0, 0);
    env
}

fn linked() -> Env {
    let env = saved();
    let profile = env.secrets().join("alpha.json");
    let target = env.dir.path().join("profile");
    fs::rename(&profile, &target).unwrap();
    symlink(target, profile).unwrap();
    env
}

fn mixed() -> Env {
    let env = saved();
    fs::write(env.token(), access(TOKEN_B, "A@example.invalid")).unwrap();
    named(&env, "alpha", &access(TOKEN_A, "a@example.invalid"));
    env
}

fn current(env: &Env) -> Value {
    let (code, text) = run(env, &["auth", "current", "--format", "json"]);
    assert_eq!(code, 0);
    serde_json::from_str::<Value>(&text).unwrap()["result"].clone()
}

fn check_live_row(env: &Env) {
    let (code, text) = run(env, &["diag", "rate-limits", "--all", "--format", "json"]);
    assert_eq!(code, 0);
    let data: Value = serde_json::from_str(&text).unwrap();
    let rows = data["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["target_file"], "alpha.json");
    assert_eq!(rows[0]["current"], true);
}

#[test]
fn linked_profile_matches_current_login() {
    let result = current(&linked());
    assert_eq!(result["matched_secret"], "alpha.json");
    assert_eq!(result["match_mode"], "exact");
}

#[test]
fn diagnostics_list_linked_profile() {
    check_live_row(&linked());
}

#[test]
fn switching_writes_renewed_login_back_to_linked_profile() {
    let env = linked();
    fs::write(env.token(), access(TOKEN_B, "b@example.invalid")).unwrap();
    let out = env
        .cmd()
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"])
        .output()
        .unwrap();
    assert!(out.status.success());
    for bytes in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("synthetic-token"));
    }
    let renewed = access(TOKEN_B, "a@example.invalid");
    fs::write(env.token(), &renewed).unwrap();
    assert_eq!(run(&env, &["auth", "use", "beta"]).0, 0);
    let bytes = fs::read(env.secrets().join("alpha.json")).unwrap();
    let profile: Value = serde_json::from_slice(&bytes).unwrap();
    let hex: String = renewed.bytes().map(|b| format!("{b:02x}")).collect();
    assert!(profile["payload"] == hex);
}

#[test]
fn saved_identity_wins_over_named_email() {
    let result = current(&mixed());
    assert_eq!(result["matched_secret"], "alpha.json");
    assert_eq!(result["match_mode"], "identity");
    assert_eq!(result["email"], "a@example.invalid");
}

fn email_prompt(env: &Env, refresh: bool) {
    let mut cmd = env.cmd();
    cmd.env("AGY_PROMPT_SEGMENT_ENABLED", "1")
        .env("AGY_PROMPT_SEGMENT_NAME_SOURCE", "email")
        .arg("prompt-segment");
    if refresh {
        cmd.arg("--refresh");
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    for bytes in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("synthetic-token"));
    }
    assert!(out.stdout.starts_with(b"a 5h:90%"));
}

#[test]
fn saved_identity_keeps_email_prompt() {
    let env = mixed();
    email_prompt(&env, true);
    email_prompt(&env, false);
}

#[test]
fn diagnostics_probe_only_the_live_saved_identity() {
    let env = mixed();
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
case "$1" in
  login) echo 'Signed in as a@example.invalid (Google OAuth).' ;;
  usage) [ "$HOME" -ef "$AGY_SECRET_DIR/../home" ] || exit 1
         printf '%s\n' "$FAKE_USAGE" ;;
esac
"#,
    );
    check_live_row(&env);
}

#[test]
fn diagnostics_skip_directories_and_dangling_links() {
    let env = saved();
    fs::create_dir(env.secrets().join("x.json")).unwrap();
    symlink("missing", env.secrets().join("dangling.json")).unwrap();
    check_live_row(&env);
}

fn record_provider_calls(env: &Env) -> std::path::PathBuf {
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
echo "$1" >> "$AGY_SECRET_DIR/../calls"
case "$1" in
  login) echo 'Signed in as a@example.invalid (Google OAuth).' ;;
  usage) printf '%s\n' "$FAKE_USAGE" ;;
esac
"#,
    );
    env.dir.path().join("calls")
}

fn change_saved_account(env: &Env) {
    let path = env.secrets().join("alpha.json");
    let saved = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        saved.replace("a@example.invalid", "b@example.invalid"),
    )
    .unwrap();
}

#[test]
fn retained_email_beats_exact_named_copy_without_status_and_rechecks_saved_account() {
    let env = saved();
    let live = access(TOKEN_B, "A@example.invalid");
    fs::write(env.token(), &live).unwrap();
    named(&env, "replica", &live);
    let calls = record_provider_calls(&env);
    assert_eq!(current(&env)["matched_secret"], "alpha.json");
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("alpha ")
    );
    assert!(run(&env, &["prompt-segment"]).1.starts_with("alpha "));
    change_saved_account(&env);
    assert_eq!(current(&env)["matched_secret"], "replica");
    assert!(run(&env, &["prompt-segment"]).1.starts_with("replica "));
    assert_eq!(fs::read_to_string(calls).unwrap(), "usage\n");
}

#[test]
fn cached_provider_identity_precedes_named_copy_only_while_valid() {
    let env = saved();
    let mut value: Value = serde_json::from_str(&access(TOKEN_B, "")).unwrap();
    value.as_object_mut().unwrap().remove("id_token_email");
    let live = value.to_string();
    fs::write(env.token(), &live).unwrap();
    named(&env, "replica", &live);
    let calls = record_provider_calls(&env);
    assert_eq!(current(&env)["matched_secret"], "alpha.json");
    email_prompt(&env, true);
    assert_eq!(fs::read_to_string(&calls).unwrap(), "login\nusage\nlogin\n");
    fs::remove_file(&calls).unwrap();
    assert!(run(&env, &["prompt-segment"]).1.starts_with("alpha "));
    change_saved_account(&env);
    assert!(run(&env, &["prompt-segment"]).1.starts_with("replica "));
    assert!(!calls.exists());
}
