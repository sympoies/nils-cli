//! Account profiles and the prompt segment against a fake `agy` and a fake
//! in temp HOMEs. No real account or token is touched.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::TempDir;

#[path = "accounts/named_pull.rs"]
mod named_pull;

const USAGE: &str = r#"{"windows":[{"label":"5h","window_minutes":300,"used_percent":10,"remaining_percent":90,"reset_at":"2026-12-03T05:00:00Z"},{"label":"Weekly","window_minutes":10080,"used_percent":20,"remaining_percent":80,"reset_at":"2026-12-03T00:00:00Z"}]}"#;

struct Env {
    dir: TempDir,
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        script(
            &bin.join("agy"),
            r##"#!/bin/sh
case "$1" in
  --version) echo 1.5.30 ;;
  login) echo "Signed in as ${FAKE_EMAIL:-a@example.invalid} (Google OAuth)." ;;
  usage) printf '%s\n' "$FAKE_USAGE" ;;
esac
"##,
        );
        fs::create_dir_all(dir.path().join("home/.gemini/antigravity-cli")).unwrap();
        Self { dir }
    }

    fn token(&self) -> std::path::PathBuf {
        self.dir
            .path()
            .join("home/.gemini/antigravity-cli/antigravity-oauth-token")
    }

    fn secrets(&self) -> std::path::PathBuf {
        self.dir.path().join("secrets")
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agy-cli"));
        let p = self.dir.path();
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", p.join("home"))
            .env("TZ", "UTC")
            .env("AGY_CLI_BIN", p.join("bin/agy"))
            .env("AGY_SECRET_DIR", self.secrets())
            .env("ZSH_CACHE_DIR", p.join("cache"))
            .env("FAKE_USAGE", USAGE);
        cmd
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.cmd().args(args).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let mut args = args.to_vec();
        args.extend(["--format", "json"]);
        let (code, stdout, _) = self.run(&args);
        (code, serde_json::from_str(&stdout).unwrap())
    }
}

const TOKEN_A: &str = "synthetic-token-alpha";
const TOKEN_B: &str = "synthetic-token-beta";

#[test]
fn file_profiles_round_trip_and_keep_the_previous_login() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value) = env.json(&["auth", "save", "alpha"]);
    assert_eq!((code, value["ok"].clone()), (0, true.into()));
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut save_beta = env.cmd();
    save_beta
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    let saved = save_beta.output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8(saved.stdout).unwrap(),
        String::from_utf8(saved.stderr).unwrap(),
    );
    // An unsaved third account is live when `use` runs.
    fs::write(env.token(), "synthetic-token-other").unwrap();
    let mode = fs::metadata(env.secrets().join("alpha.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut use_alpha = env.cmd();
    use_alpha
        .env("FAKE_EMAIL", "c@example.invalid")
        .args(["auth", "use", "alpha", "--format", "json"]);
    let out = use_alpha.output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{value}");
    assert_eq!(value["result"]["matched_secret"], "alpha.json");
    assert_eq!(fs::read_to_string(env.token()).unwrap(), TOKEN_A);
    let (code, value) = env.json(&["auth", "current"]);
    assert_eq!(code, 0);
    assert_eq!(value["result"]["matched_secret"], "alpha.json");
    assert_eq!(value["result"]["match_mode"], "exact");

    // The login that was live before `use` is kept as a restorable profile.
    let previous = env.secrets().join(".previous-login.json");
    assert_eq!(
        fs::metadata(&previous).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        fs::read_to_string(previous).unwrap().contains(
            &"synthetic-token-other"
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    );

    // Token values never reach output.
    let (_, listing, errors) = env.run(&["auth", "current"]);
    for text in [stdout, stderr, listing, errors] {
        assert!(!text.contains("synthetic-token"));
    }
}

#[test]
fn refreshed_login_matches_by_email_and_is_synced_back_on_use() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(&["auth", "save", "alpha"]);
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut other = env.cmd();
    other
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    assert!(other.status().unwrap().success());

    // agy refreshed alpha's login in place: same email, new bytes.
    fs::write(env.token(), "synthetic-token-alpha-refreshed").unwrap();
    let (code, value) = env.json(&["auth", "current"]);
    assert_eq!(code, 0);
    assert_eq!(value["result"]["match_mode"], "identity");
    assert_eq!(value["result"]["email"], "a@example.invalid");

    let (code, _) = env.json(&["auth", "use", "beta"]);
    assert_eq!(code, 0);
    let alpha = fs::read_to_string(env.secrets().join("alpha.json")).unwrap();
    let refreshed: String = "synthetic-token-alpha-refreshed"
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(
        alpha.contains(&refreshed),
        "alpha keeps the refreshed login"
    );

    // Resolve by email local part and full email.
    let (code, _) = env.json(&["auth", "use", "a@example.invalid"]);
    assert_eq!(code, 0);
    assert_eq!(
        fs::read_to_string(env.token()).unwrap(),
        "synthetic-token-alpha-refreshed"
    );
}

#[test]
fn profile_names_confirmation_and_removal_follow_codex_contract() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value) = env.json(&["auth", "save", "../escape"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (64, "invalid-secret-name".into())
    );
    assert_eq!(env.json(&["auth", "save", "alpha"]).0, 0);
    let (code, value) = env.json(&["auth", "save", "alpha"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "overwrite-confirmation-required".into())
    );
    assert_eq!(
        env.json(&["auth", "save", "alpha", "--yes"]).1["result"]["overwritten"],
        true
    );
    let (code, value) = env.json(&["auth", "use", "missing"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "secret-not-found".into())
    );
    let (code, value) = env.json(&["auth", "remove", "alpha"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (64, "usage-error".into())
    );
    let (code, value) = env.json(&["auth", "remove", "alpha", "--yes"]);
    assert_eq!((code, value["result"]["removed"].clone()), (0, true.into()));
    fs::write(env.token(), "synthetic-token-unsaved").unwrap();
    let (code, value) = env.json(&["auth", "current"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (2, "secret-not-matched".into())
    );
}

#[test]
fn prompt_cache_keeps_usage_in_one_model_group() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let response = concat!(
        "Group A\tFive Hour Limit Remaining\t90%\t\n",
        "Group A\tWeekly Limit Remaining\t80%\t\n",
        "Group B\tWeekly Limit Remaining\t10%\t2030-01-01T00:00:00Z\n",
    );
    let usage = serde_json::json!({"response": response}).to_string();
    for args in [&["--refresh"][..], &[]] {
        let out = env
            .cmd()
            .env("AGY_PROMPT_SEGMENT_ENABLED", "true")
            .env("FAKE_USAGE", &usage)
            .arg("prompt-segment")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "5h:90%\n");
    }
}

#[test]
fn prompt_segment_renders_one_cached_line_for_the_active_account() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(&["auth", "save", "alpha"]);
    let seg = |args: &[&str], enabled: bool| {
        let mut cmd = env.cmd();
        if enabled {
            cmd.env("AGY_PROMPT_SEGMENT_ENABLED", "true");
        }
        let out = cmd.arg("prompt-segment").args(args).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    };

    assert_eq!(
        seg(&["--refresh"], false),
        (0, String::new()),
        "disabled prints nothing"
    );
    let (code, line) = seg(&["--refresh", "--time-format", "%Y-%m-%d"], true);
    assert_eq!(code, 0);
    assert_eq!(line, "alpha 5h:90% W:80% 2026-12-03\n");
    let (_, cached) = seg(&["--time-format", "%Y-%m-%d", "--no-5h"], true);
    assert_eq!(cached, "alpha W:80% 2026-12-03\n");

    let cache = fs::read_dir(env.dir.path().join("cache/agy/prompt-segment-rate-limits"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "kv"))
        .unwrap();
    let text = fs::read_to_string(&cache).unwrap();
    fs::write(&cache, text.replacen("fetched_at=", "fetched_at=1", 1)).unwrap();
    let (_, stale) = seg(&["--time-format", "%Y"], true);
    assert!(stale.trim_end().ends_with("(stale)"), "{stale}");
    fs::write(&cache, text).unwrap();

    let mut cmd = env.cmd();
    cmd.env("AGY_PROMPT_SEGMENT_ENABLED", "1")
        .env("AGY_PROMPT_SEGMENT_ZSH_ESCAPE_ENABLED", "1")
        .env("AGY_PROMPT_SEGMENT_STALE_SUFFIX", "")
        .args(["prompt-segment", "--time-format", "%%"]);
    let escaped = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
    assert_eq!(escaped, "alpha 5h:90%% W:80%% %%\n");

    let (code, value) = {
        let mut cmd = env.cmd();
        cmd.env("AGY_PROMPT_SEGMENT_ENABLED", "1").args([
            "prompt-segment",
            "status",
            "--format",
            "json",
        ]);
        let out = cmd.output().unwrap();
        (
            out.status.code().unwrap(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, 0);
    assert_eq!(value["schema_version"], "agy-cli.prompt-segment.v1");
    assert_eq!(value["result"]["reason"], "ready");
    assert_eq!(seg(&["--is-enabled"], true).0, 0);
    assert_eq!(seg(&["--is-enabled"], false).0, 1);
    assert_eq!(seg(&["--ttl", "bogus"], true).0, 2);
}

#[test]
fn a_failed_use_leaves_the_previous_login() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(&["auth", "save", "alpha"]);
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut save_beta = env.cmd();
    save_beta
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    assert!(save_beta.status().unwrap().success());
    fs::write(env.token(), TOKEN_A).unwrap();

    // The previous login cannot be kept restorable, so nothing is installed.
    fs::set_permissions(env.secrets(), fs::Permissions::from_mode(0o500)).unwrap();
    let (code, value) = env.json(&["auth", "use", "beta"]);
    fs::set_permissions(env.secrets(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "save-write-failed".into())
    );
    assert_eq!(fs::read_to_string(env.token()).unwrap(), TOKEN_A);
}

#[test]
fn an_old_format_profile_is_refused_with_a_resave_hint() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    fs::create_dir_all(env.secrets()).unwrap();
    // A profile saved before the file store was forced (it could hold a Keychain login).
    fs::write(
        env.secrets().join("old.json"),
        r#"{"schema":"agy-cli.profile.v1","storage":"keychain","account":null,"email":null,"payload":"00"}"#,
    )
    .unwrap();
    let (code, value) = env.json(&["auth", "use", "old"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "profile-outdated".into())
    );
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("auth save")
    );
    assert_eq!(fs::read_to_string(env.token()).unwrap(), TOKEN_A);
}

#[test]
#[cfg(target_os = "linux")]
fn interactive_save_follows_the_callers_marker_without_changing_either() {
    let env = Env::new();
    let file = env.token();
    let unified = file.with_file_name("antigravity-oauth-token-unified");
    let inner = file.with_file_name("antigravity-oauth-token-unified-session");
    let parent = env
        .dir
        .path()
        .join("home/.gemini/antigravity-unified-session");
    fs::write(&file, std::process::id().to_le_bytes()).unwrap();
    fs::write(&unified, std::process::id().to_be_bytes()).unwrap();
    let mut index = 0;
    for (outer, local) in [(false, false), (false, true), (true, false), (true, true)] {
        for (path, present) in [(&parent, outer), (&inner, local)] {
            if present {
                fs::write(path, []).unwrap();
            } else if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
        for (setting, expected) in [
            (None, outer),
            (Some(("SSH_CONNECTION", "set")), local),
            (Some(("SSH_TTY", "set")), local),
            (Some(("SSH_CLIENT", "set")), local),
            (Some(("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")), local),
            (Some(("AGY_UNIFIED_LOGIN", "false")), false),
        ] {
            let mut cmd = env.cmd();
            cmd.envs(setting);
            index += 1;
            let name = index.to_string();
            let output = cmd
                .args(["auth", "save", &name, "--format", "json"])
                .output()
                .unwrap();
            assert!(output.status.success());
            let saved: Value = serde_json::from_slice(
                &fs::read(env.secrets().join(format!("{name}.json"))).unwrap(),
            )
            .unwrap();
            assert_eq!(saved["login_format"] == "unified", expected);
            let warning = String::from_utf8_lossy(&output.stderr);
            assert_eq!(warning.contains("markers disagree"), outer != local);
            assert!(parent.exists() == outer && inner.exists() == local);
        }
    }
}

#[test]
#[cfg(target_os = "linux")]
fn status_and_current_follow_the_interactive_login_on_split_markers() {
    let env = Env::new();
    let file = env.token();
    let parent = env
        .dir
        .path()
        .join("home/.gemini/antigravity-unified-session");
    fs::write(&parent, []).unwrap();
    fs::write(&file, std::process::id().to_le_bytes()).unwrap();
    fs::write(
        file.with_file_name("antigravity-oauth-token-unified"),
        std::process::id().to_be_bytes(),
    )
    .unwrap();
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
case "$1" in
  --version) echo 1.6.5 ;;
  usage|login)
    [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ] || exit 1
    file="$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
    [ -s "$file-unified" ] && [ -f "$file-unified-session" ] && [ ! -e "$file" ] || exit 1
    echo '{}' ;;
esac
"#,
    );
    let (code, _, warning) = env.run(&["auth", "status", "--format", "json"]);
    assert_eq!(code, 0);
    assert!(warning.contains("markers disagree"));
    let name = std::process::id().to_string();
    assert_eq!(env.json(&["auth", "save", &name]).0, 0);
    let (code, value) = env.json(&["auth", "current"]);
    assert_eq!(code, 0);
    assert!(
        value["result"]["auth_file"]
            .as_str()
            .unwrap()
            .ends_with("-unified")
    );
    assert!(
        parent.exists()
            && !file
                .with_file_name("antigravity-oauth-token-unified-session")
                .exists()
    );
}

#[test]
fn unified_switch_tracks_layout_even_for_identical_bytes_and_identity() {
    let env = Env::new();
    let original = env.token();
    let unified = original.with_file_name("antigravity-oauth-token-unified");
    let marker = original.with_file_name("antigravity-oauth-token-unified-session");
    let opaque = std::process::id().to_string();
    fs::write(&original, &opaque).unwrap();
    assert_eq!(env.json(&["auth", "save", "one"]).0, 0);
    let saved = || fs::read(env.secrets().join("one.json")).unwrap();
    let before = saved();
    let parent = env
        .dir
        .path()
        .join("home/.gemini/antigravity-unified-session");
    fs::write(&parent, []).unwrap();
    fs::write(&marker, []).unwrap();
    let (status, missing) = env.json(&["auth", "current"]);
    assert_eq!(status, 1);
    assert_eq!(missing["error"]["code"], "unsupported-login-format");
    let forced = env
        .cmd()
        .env("AGY_UNIFIED_LOGIN", "false")
        .args(["auth", "current", "--format", "json"])
        .output()
        .unwrap();
    assert!(forced.status.success());
    let forced: Value = serde_json::from_slice(&forced.stdout).unwrap();
    assert!(forced["result"]["auth_file"] == original.to_str().unwrap());
    fs::write(&unified, &opaque).unwrap();
    assert_ne!(env.json(&["auth", "current"]).0, 0);
    let (status, save) = env.json(&["auth", "save", "two"]);
    assert_eq!(status, 0);
    assert!(save["result"]["auth_file"] == unified.to_str().unwrap());
    fs::write(&unified, format!("{opaque}0")).unwrap();
    let (_, current) = env.json(&["auth", "current"]);
    assert!(current["result"]["matched_secret"] == "two.json");
    assert_eq!(env.json(&["auth", "use", "one"]).0, 0);
    assert!(!marker.exists() && fs::read_to_string(&original).unwrap() == opaque);
    assert!(saved() == before);
    assert_eq!(env.json(&["auth", "use", "two"]).0, 0);
    assert!(marker.is_file() && fs::read_to_string(&unified).unwrap() == format!("{opaque}0"));
    assert!(saved() == before);
    assert!(env.json(&["auth", "current"]).1["result"]["matched_secret"] == "two.json");
}

#[test]
fn unified_save_and_failed_install_keep_the_previous_selection() {
    let env = Env::new();
    let original = env.token();
    let unified = original.with_file_name("antigravity-oauth-token-unified");
    let marker = original.with_file_name("antigravity-oauth-token-unified-session");
    let parent = env
        .dir
        .path()
        .join("home/.gemini/antigravity-unified-session");
    fs::write(&parent, []).unwrap();
    fs::write(&marker, []).unwrap();
    fs::write(&unified, std::process::id().to_le_bytes()).unwrap();
    assert_eq!(env.json(&["auth", "save", "two"]).0, 0);
    fs::remove_file(&marker).unwrap();
    fs::remove_file(&parent).unwrap();
    fs::write(&original, std::process::id().to_be_bytes()).unwrap();
    fs::remove_file(&unified).unwrap();
    fs::create_dir(&unified).unwrap();
    assert_ne!(env.json(&["auth", "use", "two"]).0, 0);
    assert!(!marker.exists() && fs::read(&original).unwrap() == std::process::id().to_be_bytes());
    assert!(env.secrets().join(".previous-login.json").is_file());
}

#[test]
fn missing_selected_original_can_be_restored_without_importing_the_inactive_file() {
    let env = Env::new();
    let original = env.token();
    let unified = original.with_file_name("antigravity-oauth-token-unified");
    let saved = std::process::id().to_be_bytes();
    fs::write(&original, saved).unwrap();
    assert_eq!(env.json(&["auth", "save", "slot"]).0, 0);
    fs::write(&unified, [1]).unwrap();
    fs::remove_file(&original).unwrap();
    for args in [&["auth", "current"][..], &["auth", "save", "other"]] {
        let (code, result) = env.json(args);
        assert_ne!(code, 0);
        assert!(result["error"]["code"] == "unsupported-login-format");
    }
    assert_eq!(env.json(&["auth", "use", "slot"]).0, 0);
    assert!(fs::read(original).unwrap() == saved);
    assert!(fs::read(unified).unwrap() == [1]);
    assert!(!env.secrets().join(".previous-login.json").exists());
}

#[test]
fn missing_selected_unified_can_be_replaced_by_a_saved_original() {
    let env = Env::new();
    let original = env.token();
    let marker = original.with_file_name("antigravity-oauth-token-unified-session");
    let saved = std::process::id().to_le_bytes();
    fs::write(&original, saved).unwrap();
    assert_eq!(env.json(&["auth", "save", "slot"]).0, 0);
    fs::remove_file(&original).unwrap();
    let parent = env
        .dir
        .path()
        .join("home/.gemini/antigravity-unified-session");
    fs::write(&parent, []).unwrap();
    fs::write(&marker, []).unwrap();
    assert_eq!(env.json(&["auth", "use", "slot"]).0, 0);
    assert!(!marker.exists() && fs::read(original).unwrap() == saved);
    assert!(!env.secrets().join(".previous-login.json").exists());
}

#[test]
fn unsupported_layouts_have_a_redacted_error_and_never_install() {
    let env = Env::new();
    let original = env.token();
    fs::write(&original, std::process::id().to_le_bytes()).unwrap();
    assert_eq!(env.json(&["auth", "save", "saved"]).0, 0);
    fs::remove_file(&original).unwrap();
    let future = original.with_file_name("antigravity-oauth-token-unknown");
    fs::write(&future, std::process::id().to_le_bytes()).unwrap();
    let (_, result) = env.json(&["auth", "save", "slot"]);
    assert!(result["error"]["code"] == "unsupported-login-format");
    let (code, stdout, stderr) = env.run(&["auth", "remote", "export", "--access-only"]);
    assert_ne!(code, 0);
    assert!(stdout.is_empty() && stderr.contains("unsupported-login-format"));
    let (_, result) = env.json(&["auth", "use", "saved"]);
    assert!(result["error"]["code"] == "unsupported-login-format");
    assert!(!original.exists());
    fs::remove_file(future).unwrap();
    fs::write(&original, std::process::id().to_be_bytes()).unwrap();
    assert_eq!(env.json(&["auth", "save", "slot"]).0, 0);
    let file = env.secrets().join("slot.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    profile["login_format"] = Value::Bool(true);
    fs::write(&file, serde_json::to_vec(&profile).unwrap()).unwrap();
    let (_, result) = env.json(&["auth", "use", "slot"]);
    assert!(result["error"]["code"] == "unsupported-login-format");
    assert!(fs::read(original).unwrap() == std::process::id().to_be_bytes());
}

#[test]
fn use_warns_before_losing_track_of_an_unidentified_renewal() {
    let env = Env::new();
    let live = env.token();
    fs::write(&live, std::process::id().to_le_bytes()).unwrap();
    assert_eq!(env.json(&["auth", "save", "slot"]).0, 0);
    let copy = env.secrets().join("slot.json");
    let old = fs::read(&copy).unwrap();
    let next = std::process::id().to_be_bytes();
    fs::write(&live, next).unwrap();
    assert_eq!(env.json(&["auth", "save", "other"]).0, 0);
    script(&env.dir.path().join("bin/agy"), "#!/bin/sh\nexit 1\n");
    let switch = || env.run(&["auth", "use", "other", "--format", "json"]);
    let (status, _, warning) = switch();
    assert!(status == 0 && warning.is_empty());

    let changed =
        serde_json::json!({"token":{"refresh_token":std::process::id().to_string()}}).to_string();
    fs::write(&live, &changed).unwrap();
    let (status, stdout, warning) = switch();
    assert_eq!(status, 0);
    let response: Value = serde_json::from_str(&stdout).unwrap();
    assert!(response["result"]["applied"] == true);
    assert!(fs::read(copy).unwrap() == old && fs::read(live).unwrap() == next);
    assert!(warning.contains("agy-cli auth save") && warning.contains("--yes"));
    assert!(!warning.contains(&changed) && !warning.contains("slot") && !warning.contains("other"));
}
