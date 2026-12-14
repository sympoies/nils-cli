//! Account profiles and the prompt segment against a fake `agy` and a fake
//! `security`, in temp HOMEs. No real account, token or Keychain is touched.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::TempDir;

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
        // Stores the item as hex in $SEC_DIR/item; rejects writes equal to $SEC_DIR/reject.
        script(
            &bin.join("security"),
            r##"#!/bin/sh
D="$SEC_DIR"
if [ "$1" = "-i" ]; then
  read -r line
  hex=${line##*-X }
  if [ -f "$D/reject" ] && [ "$hex" = "$(cat "$D/reject")" ]; then echo failed >&2; exit 1; fi
  # Writes the item and then fails, like a Keychain that errors after changing it.
  if [ -f "$D/partial" ] && [ "$hex" = "$(cat "$D/partial")" ]; then printf '%s' "$hex" > "$D/item"; echo failed >&2; exit 1; fi
  # Stores a different value than requested, so the install cannot be verified.
  if [ -f "$D/corrupt" ] && [ "$hex" = "$(cat "$D/corrupt")" ]; then printf '%s00' "$hex" > "$D/item"; exit 0; fi
  printf '%s' "$hex" > "$D/item"; exit 0
fi
[ -f "$D/locked" ] && { echo "User interaction is not allowed." >&2; exit 36; }
[ -f "$D/item" ] || exit 44
case "$*" in
  *" -w"*) xxd -r -p "$D/item"; echo ;;
  *) echo '    "acct"<blob>="example-account"' ;;
esac
"##,
        );
        fs::create_dir_all(dir.path().join("sec")).unwrap();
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

    fn cmd(&self, keychain: bool) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agy-cli"));
        let p = self.dir.path();
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", p.join("home"))
            .env("TZ", "UTC")
            .env("AGY_CLI_BIN", p.join("bin/agy"))
            .env("AGY_SECRET_DIR", self.secrets())
            .env("AGY_AUTH_KEYCHAIN", if keychain { "on" } else { "off" })
            .env("AGY_AUTH_SECURITY_BIN", p.join("bin/security"))
            .env("SEC_DIR", p.join("sec"))
            .env("ZSH_CACHE_DIR", p.join("cache"))
            .env("FAKE_USAGE", USAGE);
        cmd
    }

    fn run(&self, keychain: bool, args: &[&str]) -> (i32, String, String) {
        let out = self.cmd(keychain).args(args).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    fn json(&self, keychain: bool, args: &[&str]) -> (i32, Value) {
        let mut args = args.to_vec();
        args.extend(["--format", "json"]);
        let (code, stdout, _) = self.run(keychain, &args);
        (code, serde_json::from_str(&stdout).unwrap())
    }
}

const TOKEN_A: &str = "synthetic-token-alpha";
const TOKEN_B: &str = "synthetic-token-beta";

#[test]
fn file_profiles_round_trip_and_keep_the_previous_login() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value) = env.json(false, &["auth", "save", "alpha"]);
    assert_eq!((code, value["ok"].clone()), (0, true.into()));
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut save_beta = env.cmd(false);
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

    let mut use_alpha = env.cmd(false);
    use_alpha
        .env("FAKE_EMAIL", "c@example.invalid")
        .args(["auth", "use", "alpha", "--format", "json"]);
    let out = use_alpha.output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{value}");
    assert_eq!(value["result"]["matched_secret"], "alpha.json");
    assert_eq!(fs::read_to_string(env.token()).unwrap(), TOKEN_A);
    let (code, value) = env.json(false, &["auth", "current"]);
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
    let (_, listing, errors) = env.run(false, &["auth", "current"]);
    for text in [stdout, stderr, listing, errors] {
        assert!(!text.contains("synthetic-token"));
    }
}

#[test]
fn refreshed_login_matches_by_email_and_is_synced_back_on_use() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(false, &["auth", "save", "alpha"]);
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut other = env.cmd(false);
    other
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    assert!(other.status().unwrap().success());

    // agy refreshed alpha's login in place: same email, new bytes.
    fs::write(env.token(), "synthetic-token-alpha-refreshed").unwrap();
    let (code, value) = env.json(false, &["auth", "current"]);
    assert_eq!(code, 0);
    assert_eq!(value["result"]["match_mode"], "identity");
    assert_eq!(value["result"]["email"], "a@example.invalid");

    let (code, _) = env.json(false, &["auth", "use", "beta"]);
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
    let (code, _) = env.json(false, &["auth", "use", "a@example.invalid"]);
    assert_eq!(code, 0);
    assert_eq!(
        fs::read_to_string(env.token()).unwrap(),
        "synthetic-token-alpha-refreshed"
    );
}

#[test]
fn keychain_profiles_round_trip_report_locked_and_restore_on_failure() {
    let env = Env::new();
    let item = env.dir.path().join("sec/item");
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    fs::write(&item, hex(TOKEN_A)).unwrap();
    assert_eq!(env.json(true, &["auth", "save", "alpha"]).0, 0);
    fs::write(&item, hex(TOKEN_B)).unwrap();
    assert_eq!(env.json(true, &["auth", "save", "beta"]).0, 0);

    let (code, value) = env.json(true, &["auth", "use", "alpha"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["result"]["auth_file"], "keychain:gemini");
    assert_eq!(fs::read_to_string(&item).unwrap(), hex(TOKEN_A));
    assert_eq!(
        env.json(true, &["auth", "current"]).1["result"]["matched_secret"],
        "alpha.json"
    );

    // Installing beta is rejected by the Keychain; alpha stays the live login.
    fs::write(env.dir.path().join("sec/reject"), hex(TOKEN_B)).unwrap();
    let (code, value) = env.json(true, &["auth", "use", "beta"]);
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "keychain-unavailable");
    assert_eq!(fs::read_to_string(&item).unwrap(), hex(TOKEN_A));
    fs::remove_file(env.dir.path().join("sec/reject")).unwrap();

    // A locked Keychain is an explicit state for status and a clear error elsewhere.
    fs::write(env.dir.path().join("sec/locked"), "").unwrap();
    let (code, value) = env.json(true, &["auth", "current"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "keychain-locked".into())
    );
    let (code, value) = env.json(true, &["prompt-segment", "status"]);
    assert_eq!(code, 0);
    assert_eq!(value["result"]["auth_reason"], "keychain-locked");
}

#[test]
fn profile_names_confirmation_and_removal_follow_codex_contract() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value) = env.json(false, &["auth", "save", "../escape"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (64, "invalid-secret-name".into())
    );
    assert_eq!(env.json(false, &["auth", "save", "alpha"]).0, 0);
    let (code, value) = env.json(false, &["auth", "save", "alpha"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "overwrite-confirmation-required".into())
    );
    assert_eq!(
        env.json(false, &["auth", "save", "alpha", "--yes"]).1["result"]["overwritten"],
        true
    );
    let (code, value) = env.json(false, &["auth", "use", "missing"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "secret-not-found".into())
    );
    let (code, value) = env.json(false, &["auth", "remove", "alpha"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (64, "usage-error".into())
    );
    let (code, value) = env.json(false, &["auth", "remove", "alpha", "--yes"]);
    assert_eq!((code, value["result"]["removed"].clone()), (0, true.into()));
    fs::write(env.token(), "synthetic-token-unsaved").unwrap();
    let (code, value) = env.json(false, &["auth", "current"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (2, "secret-not-matched".into())
    );
}

#[test]
fn prompt_segment_renders_one_cached_line_for_the_active_account() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(false, &["auth", "save", "alpha"]);
    let seg = |args: &[&str], enabled: bool| {
        let mut cmd = env.cmd(false);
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

    let mut cmd = env.cmd(false);
    cmd.env("AGY_PROMPT_SEGMENT_ENABLED", "1")
        .env("AGY_PROMPT_SEGMENT_ZSH_ESCAPE_ENABLED", "1")
        .env("AGY_PROMPT_SEGMENT_STALE_SUFFIX", "")
        .args(["prompt-segment", "--time-format", "%%"]);
    let escaped = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
    assert_eq!(escaped, "alpha 5h:90%% W:80%% %%\n");

    let (code, value) = {
        let mut cmd = env.cmd(false);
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
fn a_failed_install_restores_the_previous_login() {
    let env = Env::new();
    let item = env.dir.path().join("sec/item");
    let sec = env.dir.path().join("sec");
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let mut save_beta = env.cmd(true);
    fs::write(&item, hex(TOKEN_A)).unwrap();
    assert_eq!(env.json(true, &["auth", "save", "alpha"]).0, 0);
    fs::write(&item, hex(TOKEN_B)).unwrap();
    save_beta
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    assert!(save_beta.status().unwrap().success());
    fs::write(&item, hex(TOKEN_A)).unwrap();

    // The Keychain changes the item and then reports failure.
    fs::write(sec.join("partial"), hex(TOKEN_B)).unwrap();
    let (code, value) = env.json(true, &["auth", "use", "beta"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "keychain-unavailable".into())
    );
    assert_eq!(fs::read_to_string(&item).unwrap(), hex(TOKEN_A));
    fs::remove_file(sec.join("partial")).unwrap();

    // The Keychain stores something else, so the installed login cannot be verified.
    fs::write(sec.join("corrupt"), hex(TOKEN_B)).unwrap();
    let (code, value) = env.json(true, &["auth", "use", "beta"]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "use-verify-failed".into())
    );
    assert_eq!(fs::read_to_string(&item).unwrap(), hex(TOKEN_A));
}

#[test]
fn a_failed_file_install_leaves_the_previous_login() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    env.run(false, &["auth", "save", "alpha"]);
    fs::write(env.token(), TOKEN_B).unwrap();
    let mut save_beta = env.cmd(false);
    save_beta
        .env("FAKE_EMAIL", "b@example.invalid")
        .args(["auth", "save", "beta"]);
    assert!(save_beta.status().unwrap().success());
    fs::write(env.token(), TOKEN_A).unwrap();

    // The token directory cannot be written, so the install fails.
    let token_dir = env.token().parent().unwrap().to_path_buf();
    fs::set_permissions(&token_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let (code, value) = env.json(false, &["auth", "use", "beta"]);
    fs::set_permissions(&token_dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (1, "login-write-failed".into())
    );
    assert_eq!(fs::read_to_string(env.token()).unwrap(), TOKEN_A);
}
