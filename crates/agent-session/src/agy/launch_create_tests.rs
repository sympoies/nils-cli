//! The serve daemon advertises agy creation and starts a fresh agy session.

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use super::tests::{BEARER, launch_serve, launch_serve_with_env};
use super::turn_tests::{PROVIDER, harness_with};

fn sessions(url: &reqwest::Url) -> Value {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .send()
        .unwrap()
        .json()
        .unwrap()
}

#[test]
fn serve_advertises_agy_create_and_creates_a_fresh_agy_session() {
    let h = harness_with(PROVIDER);

    // The daemon's PATH carries no agy, so creation is not advertised.
    let (daemon, url) = launch_serve(&h.context, &h.tmux, h.home());
    let listed = sessions(&url);
    assert_ne!(listed["data"]["capabilities"]["agy_create"], true);
    drop(daemon);

    let provider = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[("AGENT_SESSION_AGY_BIN", provider.as_path())],
    );
    assert_eq!(sessions(&url)["data"]["capabilities"]["agy_create"], true);

    h.sessions.lock().unwrap().push("agy-created".to_string());
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap()
        .post(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"agent": "agy", "id": "agy-created", "cwd": h.root}))
        .send()
        .unwrap();
    let status = response.status().as_u16();
    let body: Value = response.json().unwrap();
    assert_eq!(status, 200, "body={body}");
    assert_eq!(body["data"]["session"]["agent"], "agy");
    // The fixture provider runs only as `acp --stdio`, and readiness requires
    // the verified `default` mode: a Console create launches the one mode.
    assert_eq!(body["data"]["session"]["startup"]["state"], "ready");
    let record = crate::load_session_record(&h.context, "agy-created").unwrap();
    assert_eq!(
        crate::runtime_extra_string(&record, "agy_acp_version"),
        Some("1.5.32")
    );
}

fn capabilities_for(provider: &str) -> Value {
    capabilities_with_env(provider, &[])
}

fn capabilities_with_env(provider: &str, extra: &[(&str, &std::path::Path)]) -> Value {
    let h = harness_with(provider);
    let binary = h.home().join("fake-agy");
    let mut env: Vec<(&str, &std::path::Path)> = vec![("AGENT_SESSION_AGY_BIN", binary.as_path())];
    env.extend_from_slice(extra);
    let (_daemon, url) = launch_serve_with_env(&h.context, &h.tmux, h.home(), &env);
    sessions(&url)["data"]["capabilities"].clone()
}

#[test]
fn serve_advertises_agy_create_account_with_an_absolute_root() {
    // The capability checks only that the root is absolute; it never reads it.
    let capabilities = capabilities_with_env(
        PROVIDER,
        &[(
            "AGENT_SESSION_AGY_ACCOUNT_ROOT",
            std::path::Path::new("/agy-accounts"),
        )],
    );
    assert_eq!(capabilities["agy_create"], true);
    assert_eq!(capabilities["agy_create_account"], true);
}

#[test]
fn serve_withholds_agy_create_account_without_a_root() {
    let capabilities = capabilities_for(PROVIDER);
    assert_eq!(capabilities["agy_create"], true);
    assert_eq!(capabilities["agy_create_account"], false);
}

#[test]
fn serve_withholds_agy_create_account_for_a_relative_root() {
    let capabilities = capabilities_with_env(
        PROVIDER,
        &[(
            "AGENT_SESSION_AGY_ACCOUNT_ROOT",
            std::path::Path::new("relative-accounts"),
        )],
    );
    assert_eq!(capabilities["agy_create"], true);
    assert_eq!(capabilities["agy_create_account"], false);
}

#[test]
fn serve_withholds_agy_create_account_when_create_is_refused() {
    let capabilities = capabilities_with_env(
        &PROVIDER.replace("  --stdio  Run", "  --other  Run"),
        &[(
            "AGENT_SESSION_AGY_ACCOUNT_ROOT",
            std::path::Path::new("/agy-accounts"),
        )],
    );
    assert_eq!(capabilities["agy_create"], false);
    assert_eq!(capabilities["agy_create_account"], false);
}

#[test]
fn serve_admits_any_agy_version_that_passes_the_behavior_checks() {
    let capabilities = capabilities_for(PROVIDER);
    assert_eq!(capabilities["agy_create"], true);
    assert_eq!(capabilities["agy_version"], "1.5.32");
    assert_eq!(capabilities["agy_create_refusal"], Value::Null);
}

#[test]
fn serve_reports_the_reason_when_agy_lacks_a_launch_flag() {
    let capabilities = capabilities_for(&PROVIDER.replace("  --stdio  Run", "  --other  Run"));
    assert_eq!(capabilities["agy_create"], false);
    assert_eq!(capabilities["agy_version"], "1.5.32");
    assert_eq!(
        capabilities["agy_create_refusal"],
        json!({"code": "agy-autonomous-flags-unverified"})
    );
}

fn post(url: &reqwest::Url, request: Value) -> (u16, Value) {
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap()
        .post(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .json(&request)
        .send()
        .unwrap();
    (response.status().as_u16(), response.json().unwrap())
}

pub(super) fn install(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let home = root.join(name);
    let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    crate::write_private_file(
        &token,
        br#"{"token":{"access_token":"fixture-access","expiry":"2099-01-01T00:00:00Z"}}"#,
    )
    .unwrap();
    home
}

#[test]
fn serve_agy_account_binds_only_the_requested_home_and_checks_usage_before_acp() {
    // An access-only login launches with separate workers.
    let provider = PROVIDER
        .replace(
            "Run over stdio",
            "Run over stdio\n  --process-per-session  Separate workers",
        )
        .replace(
            "[ \"$*\" = \"acp --stdio\" ] || exit 10",
            r#"
if [ "$*" = "usage --json" ]; then
  cat "$HOME/usage.json"
  exit $?
fi
[ "$*" = "acp --stdio --process-per-session" ] || exit 10
touch "$HOME/started""#,
        );
    let h = harness_with(&provider);
    let accounts = h.home().join("accounts");
    let bound = install(&accounts, "bound");
    let empty = install(&accounts, "empty");
    install(&accounts, "unknown-usage");
    let disabled = "A\tFive Hour Limit Remaining\tdisabled\t";
    for (slot, group) in [("weekly-zero", "A"), ("other-group", "B")] {
        let home = install(&accounts, slot);
        let response = format!("{disabled}\n{group}\tWeekly Limit Remaining\t0%\t");
        std::fs::write(
            home.join("usage.json"),
            json!({"response": response}).to_string(),
        )
        .unwrap();
    }
    for (home, remaining) in [(&bound, 50), (&empty, 0)] {
        std::fs::write(home.join("usage.json"),json!({"windows":[{"label":"weekly","remaining_percent":remaining,"used_percent":100-remaining}]}).to_string()).unwrap();
    }
    let binary = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[
            ("AGENT_SESSION_AGY_BIN", binary.as_path()),
            ("AGENT_SESSION_AGY_ACCOUNT_ROOT", accounts.as_path()),
        ],
    );
    let id = "agy-bound";
    h.sessions.lock().unwrap().push(id.to_string());
    let (status, body) = post(
        &url,
        json!({"agent":"agy","id":id,"cwd":h.root,"account":"bound"}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["session"]["startup"]["state"], "ready");
    assert!(bound.join("started").exists());
    assert!(!h.home().join("started").exists());
    let (status, body) = post(
        &url,
        json!({"agent":"agy","id":"agy-refused","cwd":h.root,"account":"empty","model":"gemini-neon"}),
    );
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["error"]["code"], "agy-account-exhausted");
    assert!(crate::load_session_record(&h.context, "agy-refused").is_err());
    for (name, code) in [
        ("missing", "agy-account-unavailable"),
        ("../bound", "agy-account-invalid"),
        ("empty", "agy-account-exhausted"),
        ("weekly-zero", "agy-account-exhausted"),
        ("other-group", "agy-account-usage-unverified"),
        ("unknown-usage", "agy-account-usage-unverified"),
    ] {
        let (status, body) = post(
            &url,
            json!({"agent":"agy","id":"agy-refused","cwd":h.root,"prompt":"synthetic prompt","account":name}),
        );
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["error"]["code"], code, "{body}");
        assert!(crate::load_session_record(&h.context, "agy-refused").is_err());
    }
    assert!(!empty.join("started").exists());
    assert!(!h.root.join("prompt-seen").exists());
    for (field, code) in [
        ("codex_account", "invalid-account"),
        ("claude_account", "invalid-account"),
        ("provider_resume_id", "agy-account-provider-resume-conflict"),
    ] {
        let (status, body) = post(&url, json!({"agent":"agy","account":"bound",field:"other"}));
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], code);
    }
    let record = crate::load_session_record(&h.context, id).unwrap();
    assert_eq!(super::bound(&record), Some("bound"));
    assert_eq!(
        crate::runtime_extra_string(&record, super::CREDITS_KEY),
        Some("disabled")
    );
}

#[test]
fn serve_agy_model_overrides_the_default_in_each_selected_home() {
    let provider = super::model_tests::PROVIDER
        .replace("fixture-neon", "gemini-neon")
        .replace("fixture-carbon", "claude-carbon");
    let h = harness_with(&provider);
    let accounts = h.home().join("accounts");
    let binary = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[
            ("AGENT_SESSION_AGY_BIN", binary.as_path()),
            ("AGENT_SESSION_AGY_ACCOUNT_ROOT", accounts.as_path()),
            (
                "AGENT_SESSION_AGY_MODEL",
                std::path::Path::new("claude-carbon"),
            ),
        ],
    );
    let selections = [
        ("first", "gemini-neon-medium"),
        ("second", "claude-carbon"),
        ("ambient", "claude-carbon"),
    ];
    for (account, model) in selections {
        let home = install(&accounts, account);
        let (gemini, other) = if account == "first" { (50, 0) } else { (0, 50) };
        let mut response = format!(
            "Gemini Models\tWeekly Limit Remaining\t{gemini}%\t\nClaude and GPT models\tWeekly Limit Remaining\t{other}%\t"
        );
        if gemini == 0 {
            response.push_str("\nGemini Models\tFive Hour Limit Remaining\tdisabled\t");
        } else {
            response.insert_str(
                0,
                "Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t\n",
            );
        }
        std::fs::write(
            home.join("usage.json"),
            json!({"response":response}).to_string(),
        )
        .unwrap();
        std::fs::write(home.join("conversation"), uuid::Uuid::now_v7().to_string()).unwrap();
        h.sessions.lock().unwrap().push(account.to_string());
        let mut request = json!({"agent":"agy","id":account,"cwd":h.root,"account":account});
        if account != "ambient" {
            request["model"] = json!(model);
        }
        let (status, body) = post(&url, request);
        assert_eq!(status, 200, "{account}: {body}");
        let session = &body["data"]["session"];
        assert_eq!(session["startup"]["state"], "ready");
        assert_eq!(session["model"], model);
        if account != "ambient" {
            assert_eq!(session["launch_env"]["AGENT_SESSION_AGY_MODEL"], model);
        } else {
            assert!(
                session["launch_env"]
                    .get("AGENT_SESSION_AGY_MODEL")
                    .is_none()
            );
        }
        assert!(home.join("listed").exists());
        assert!(home.join("acp-started").exists());
    }
    for (account, model) in selections {
        let record = crate::load_session_record(&h.context, account).unwrap();
        assert_eq!(super::bound(&record), Some(account));
        assert_eq!(
            crate::runtime_extra_string(&record, super::MODEL_KEY),
            Some(model)
        );
        let request: Value = serde_json::from_slice(
            &std::fs::read(accounts.join(account).join("model-request")).unwrap(),
        )
        .unwrap();
        assert_eq!(request["params"]["value"], model);
    }
    assert!(!h.home().join("listed").exists());
}

#[test]
fn serve_agy_model_refuses_unknown_and_unverified_selections_before_prompt() {
    for (id, model) in [
        ("unlisted", "unknown"),
        ("echo-missing", "fixture-neon-medium"),
        ("echo-wrong-family", "fixture-neon-medium"),
        ("set-rejected", "fixture-neon-medium"),
    ] {
        let h = harness_with(super::model_tests::PROVIDER);
        h.touch(id);
        let binary = h.home().join("fake-agy");
        let (_daemon, url) = launch_serve_with_env(
            &h.context,
            &h.tmux,
            h.home(),
            &[("AGENT_SESSION_AGY_BIN", binary.as_path())],
        );
        h.sessions.lock().unwrap().push(id.to_string());
        let (status, body) = post(
            &url,
            json!({"agent":"agy","cwd":h.root,"id":id,"model":model,"prompt":"synthetic prompt"}),
        );
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["error"]["code"], "agy-model-unverified", "{body}");
        assert!(h.home().join("listed").exists());
        assert_eq!(h.home().join("acp-started").exists(), id != "unlisted");
        if id == "unlisted" {
            assert!(crate::load_session_record(&h.context, id).is_err());
        } else {
            let record = crate::load_session_record(&h.context, id).unwrap();
            assert_eq!(crate::startup_projection(&record).unwrap().state, "failed");
        }
        assert_eq!(h.root.join("model-set").exists(), id != "unlisted");
        assert!(!h.root.join("prompt-seen").exists());
    }
}

#[test]
fn serve_agy_model_checks_complete_usage_before_filtering_windows() {
    let h = harness_with(super::model_tests::PROVIDER);
    let accounts = h.home().join("accounts");
    let home = install(&accounts, "selected");
    let binary = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[
            ("AGENT_SESSION_AGY_BIN", binary.as_path()),
            ("AGENT_SESSION_AGY_ACCOUNT_ROOT", accounts.as_path()),
        ],
    );
    let gemini = "Gemini Models\tWeekly Limit Remaining\t75%\t";
    let weekly = "Claude and GPT models\tWeekly Limit Remaining\t0%\t";
    let hourly = "Claude and GPT models\tFive Hour Limit Remaining\t0%\t";
    let disabled = "Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t";
    let exhausted = "agy-account-exhausted";
    let unverified = "agy-account-usage-unverified";
    for (model, response, code) in [
        ("claude-carbon", format!("{gemini}\n{weekly}"), exhausted),
        ("gpt-sample", format!("{gemini}\n{hourly}"), exhausted),
        ("other-gemini", format!("{gemini}\n{weekly}"), exhausted),
        ("gemini-neon", format!("{gemini}\n{disabled}"), unverified),
        (
            "gemini-neon",
            format!("{gemini}\n{weekly}\nbad row"),
            unverified,
        ),
        ("gpt-sample", gemini.to_owned(), unverified),
    ] {
        std::fs::write(
            home.join("usage.json"),
            json!({"response":response}).to_string(),
        )
        .unwrap();
        let (status, body) = post(
            &url,
            json!({"agent":"agy","id":"refused","cwd":h.root,"account":"selected","model":model}),
        );
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["error"]["code"], code, "{model}: {body}");
        assert!(crate::load_session_record(&h.context, "refused").is_err());
    }
    assert!(!home.join("listed").exists());
    assert!(!home.join("acp-started").exists());
}
