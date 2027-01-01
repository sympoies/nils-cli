#[path = "saved_profiles.rs"]
mod saved_profiles;

use super::{Env, TOKEN_A, TOKEN_B, fs};
use nils_common::provider_runtime::agy::LoginKind;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::Path;

fn access(token: &str, email: &str) -> String {
    json!({
        "token": {"access_token": token, "expiry": "2099-01-01T00:00:00Z"},
        "id_token_email": email,
    })
    .to_string()
}

fn named(env: &Env, name: &str, payload: &str) {
    let file = LoginKind::Original.file(&env.secrets().join(name));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, payload).unwrap();
}

fn replica() -> Env {
    let env = Env::new();
    fs::write(env.token(), access(TOKEN_A, "a@example.invalid")).unwrap();
    named(&env, "alpha", &access(TOKEN_B, "A@example.invalid"));
    env
}

fn run(env: &Env, args: &[&str]) -> (i32, String) {
    let out = env
        .cmd()
        .env("AGY_PROMPT_SEGMENT_ENABLED", "1")
        .args(args)
        .output()
        .unwrap();
    for bytes in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(TOKEN_A) && !text.contains(TOKEN_B));
    }
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

#[test]
fn prompt_shows_named_pull_after_token_rotation() {
    let env = replica();
    let (code, line) = run(&env, &["prompt-segment", "--refresh"]);
    assert_eq!(code, 0);
    assert!(line.starts_with("alpha 5h:90%"));
    assert_eq!(run(&env, &["prompt-segment"]).1, line);
}

#[test]
fn current_reports_named_pull_after_token_rotation() {
    let env = replica();
    let (code, text) = run(&env, &["auth", "current"]);
    assert!(code == 0 && text.contains("alpha"));
    let (code, output) = run(&env, &["auth", "current", "--format", "json"]);
    assert_eq!(code, 0);
    let result = &serde_json::from_str::<Value>(&output).unwrap()["result"];
    assert_eq!(result["matched_secret"], "alpha");
    assert_eq!(result["match_mode"], "identity");
}

#[test]
fn cached_prompt_drops_a_replaced_account_and_current_stays_unmatched() {
    let env = replica();
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("alpha ")
    );
    named(&env, "alpha", &access(TOKEN_B, "b@example.invalid"));
    assert!(run(&env, &["prompt-segment"]).1.starts_with("5h:90%"));
    let (code, text) = run(&env, &["auth", "current"]);
    assert_eq!(code, 2);
    assert!(!text.contains("alpha"));
}

#[test]
fn exact_copies_win_then_sort_by_nickname_and_saved_files_take_precedence() {
    let env = replica();
    let live = access(TOKEN_A, "a@example.invalid");
    named(&env, "zulu", &live);
    named(&env, "bravo", &live);
    let current = || {
        let (code, text) = run(&env, &["auth", "current", "--format", "json"]);
        assert_eq!(code, 0);
        let data: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["result"]["match_mode"], "exact");
        data["result"]["matched_secret"].clone()
    };
    assert_eq!(current(), "bravo");
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("bravo ")
    );
    assert_eq!(run(&env, &["auth", "save", "saved"]).0, 0);
    assert_eq!(current(), "saved.json");
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("saved ")
    );
}

#[test]
fn stale_invalid_and_unselected_copies_cannot_supply_a_name() {
    let env = replica();
    let live = access(TOKEN_A, "a@example.invalid");
    named(&env, "alpha", &live.replace("2099-", "2000-"));
    named(&env, "broken", "{");
    named(&env, "unknown", &access(TOKEN_B, ""));
    named(&env, "bad name", &live);
    named(&env, "bad.json", &live);
    named(&env, "inactive", &live);
    let home = env.secrets().join("inactive");
    fs::write(nils_common::provider_runtime::agy::marker(&home), []).unwrap();
    fs::write(LoginKind::Unified.file(&home), &live).unwrap();
    assert_eq!(run(&env, &["auth", "current"]).0, 2);
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("5h:90%")
    );
}

#[test]
fn ignores_symlinks_at_every_level_of_the_named_login() {
    use std::os::unix::fs::symlink;
    let env = Env::new();
    fs::write(env.token(), access(TOKEN_A, "a@example.invalid")).unwrap();
    let home = env.dir.path().join("home");
    let file = LoginKind::Original.file(Path::new(""));
    for (index, component) in file.ancestors().enumerate() {
        let mut link = env.secrets().join(format!("alias{index}"));
        link.extend(component.components());
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(home.join(component), link).unwrap();
    }
    assert_eq!(run(&env, &["auth", "current"]).0, 2);
}

#[test]
fn diagnostics_label_the_live_row_without_installing_or_probing_a_copy() {
    let env = replica();
    let probe = env.dir.path().join("probed");
    super::script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
case "$1" in
  login) touch "$AGY_SECRET_DIR/../probed" ;;
  usage) printf '%s\n' "$FAKE_USAGE" ;;
esac
"#,
    );
    let (code, text) = run(&env, &["diag", "rate-limits", "--all", "--format", "json"]);
    assert_eq!(code, 0);
    let value: Value = serde_json::from_str(&text).unwrap();
    let rows = value["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "alpha");
    assert_eq!(rows[0]["target_file"], "");
    assert_eq!(rows[0]["current"], true);
    assert_eq!(run(&env, &["auth", "current"]).0, 0);
    assert!(
        run(&env, &["prompt-segment", "--refresh"])
            .1
            .starts_with("alpha ")
    );
    assert!(!probe.exists());
    assert_eq!(fs::read_dir(env.secrets()).unwrap().count(), 1);
    assert!(fs::read_to_string(env.token()).unwrap() == access(TOKEN_A, "a@example.invalid"));
    let copy = LoginKind::Original.file(&env.secrets().join("alpha"));
    assert!(fs::read_to_string(copy).unwrap() == access(TOKEN_B, "A@example.invalid"));
}
