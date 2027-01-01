mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use pretty_assertions::{assert_eq, assert_ne};
use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.pre-edit"
products = ["codex"]
events = ["PreToolUse"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "pre-edit" }
"#;

// The generated 1.41.3 notify assignment with the #4099 suffix and no final LF.
const PRIOR_CONFIG: &str = include_str!("fixtures/codex-notify-1.41.3.toml");
const USER_TOML: &str = "\n# unrelated comment\nweb_search = \"cached\"";
const MANAGED_BLOCK: &str = "\n# >>> agent-hook:provider-ingress:v1 >>>\n";

fn write_config(fixture: &Fixture, contents: &str) -> PathBuf {
    let codex = fixture.home.join(".codex");
    fs::create_dir_all(&codex).expect("Codex directory");
    let config = codex.join("config.toml");
    fs::write(&config, contents).expect("Codex config");
    Fixture::set_private(&config);
    config
}

fn notify_argv(raw: &str) -> Vec<String> {
    let document = raw.parse::<toml_edit::DocumentMut>().expect("Codex TOML");
    document["notify"]
        .as_array()
        .expect("notify array")
        .iter()
        .map(|arg| arg.as_str().expect("notify argument").to_string())
        .collect()
}

#[test]
fn exact_prior_codex_notify_requires_reviewed_migration() {
    let fixture = Fixture::new(POLICY);
    let config = write_config(&fixture, PRIOR_CONFIG);
    assert!(PRIOR_CONFIG.ends_with(USER_TOML));

    let doctor = fixture.run(&["doctor", "--product", "codex", "--format", "json"], None);
    assert_eq!(doctor.code, 0, "doctor output: {}", doctor.stdout_json());
    assert_eq!(
        doctor.stdout_json()["data"][0]["status"],
        "migration-needed"
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), PRIOR_CONFIG);
    assert_eq!(
        agent_hook::setup::codex_notification_ownership(&config, &notify_argv(PRIOR_CONFIG)),
        None
    );

    let preview = fixture.run(
        &[
            "setup",
            "--product",
            "codex",
            "--dry-run",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(preview.code, 0, "setup preview: {}", preview.stdout_json());
    let preview_json = preview.stdout_json();
    let plan = &preview_json["data"];
    assert_eq!(plan["status"], "migration-needed");
    assert_eq!(plan["configured"], false);
    assert_eq!(plan["would_configure"], true);
    assert_eq!(plan["would_change"], true);
    assert_eq!(plan["apply_allowed"], false);
    let digest = plan["plan_digest"].as_str().expect("plan digest");
    assert_eq!(fs::read_to_string(&config).unwrap(), PRIOR_CONFIG);

    let apply = ["setup", "--product", "codex", "--apply", "--format", "json"];
    let unreviewed = fixture.run(&apply, None);
    assert_eq!(unreviewed.code, 65);
    assert_eq!(
        unreviewed.stdout_json()["error"]["code"],
        "setup-plan-digest-required"
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), PRIOR_CONFIG);

    let mut reviewed_args = apply.to_vec();
    reviewed_args.extend(["--expected-plan-digest", digest]);
    let reviewed = fixture.run(&reviewed_args, None);
    assert_eq!(
        reviewed.code,
        0,
        "reviewed apply: {}",
        reviewed.stdout_json()
    );
    assert_eq!(reviewed.stdout_json()["data"]["configured"], true);
    let migrated = fs::read_to_string(&config).expect("migrated config");
    assert_eq!(notify_argv(&migrated), support::codex_notify_argv());
    let (user_config, _) = migrated.split_once(MANAGED_BLOCK).expect("managed block");
    assert_eq!(
        &user_config[user_config.find(USER_TOML).unwrap()..],
        USER_TOML
    );

    let doctor = fixture.run(&["doctor", "--product", "codex", "--format", "json"], None);
    assert_eq!(doctor.code, 0);
    assert_eq!(doctor.stdout_json()["data"][0]["status"], "converged");
    let second = fixture.run(&apply, None);
    assert_eq!(second.code, 0);
    assert_eq!(second.stdout_json()["data"]["changed"], false);
    assert_eq!(fs::read_to_string(&config).unwrap(), migrated);
}

#[test]
fn prior_selector_lookalikes_keep_the_foreign_callback_removal_guard() {
    let fixture = Fixture::new(POLICY);
    for foreign in [
        PRIOR_CONFIG.replace("exit 127\"\"\"", "exit 126\"\"\""),
        PRIOR_CONFIG.replace(
            "\"--agent\", \"codex\"]",
            "\"--agent\", \"codex\", \"--user-flag\"]",
        ),
    ] {
        assert_ne!(foreign, PRIOR_CONFIG);
        let config = write_config(&fixture, &foreign);
        for args in [
            &["doctor", "--product", "codex", "--format", "json"][..],
            &[
                "setup",
                "--product",
                "codex",
                "--dry-run",
                "--format",
                "json",
            ],
        ] {
            let refused = fixture.run(args, None);
            assert_eq!(refused.code, 65);
            assert_eq!(
                refused.stdout_json()["error"]["code"],
                "provider-notification-config-nonreversible"
            );
            assert_eq!(fs::read_to_string(&config).unwrap(), foreign);
        }
    }
}

fn forwarding(mut argv: Vec<String>, user: &[String]) -> Vec<String> {
    argv.push("--forward-notify-argv-json".into());
    argv.push(serde_json::to_string(user).unwrap());
    argv
}

fn codex_setup(fixture: &Fixture, options: &[&str]) -> serde_json::Value {
    let args = ["setup", "--product", "codex", "--format", "json"];
    let result = fixture.run(&[&args[..], options].concat(), None);
    assert_eq!(result.code, 0, "{}", result.stdout_json());
    result.stdout_json()["data"].clone()
}

fn installed_with_forward(fixture: &Fixture, forwarded: &[String]) -> PathBuf {
    installed_with_notify(fixture, forwarding(support::codex_notify_argv(), forwarded))
}

fn installed_with_notify(fixture: &Fixture, argv: Vec<String>) -> PathBuf {
    let config = write_config(fixture, "web_search = \"cached\"\n");
    codex_setup(fixture, &["--apply"]);
    let mut doc = fs::read_to_string(&config)
        .unwrap()
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    doc["notify"] = toml_edit::value(argv.into_iter().collect::<toml_edit::Array>());
    fs::write(&config, doc.to_string()).unwrap();
    config
}

fn migrate_nested(fixture: &Fixture, action: &str) {
    let plan = codex_setup(fixture, &["--dry-run"]);
    assert_eq!(plan["status"], "migration-needed");
    assert_eq!(plan["would_change"], true);
    assert_eq!(plan["apply_allowed"], false);
    let digest = plan["plan_digest"].as_str().unwrap();
    let applied = codex_setup(fixture, &[action, "--expected-plan-digest", digest]);
    assert_eq!(applied["changed"], true);
}

#[test]
fn current_codex_notify_drops_nested_prior_selector() {
    let fixture = Fixture::new(POLICY);
    let config = installed_with_forward(&fixture, &notify_argv(PRIOR_CONFIG));
    let original = fs::read(&config).unwrap();
    let doctor = ["doctor", "--product", "codex", "--format", "json"];
    assert_eq!(
        fixture.run(&doctor, None).stdout_json()["data"][0]["status"],
        "migration-needed"
    );
    let apply = ["setup", "--product", "codex", "--apply", "--format", "json"];
    assert_eq!(fixture.run(&apply, None).code, 65);
    assert_eq!(fs::read(&config).unwrap(), original);

    migrate_nested(&fixture, "--apply");
    let migrated = fs::read_to_string(&config).unwrap();
    assert_eq!(
        notify_argv(&migrated).len(),
        support::codex_notify_argv().len(),
        "nested selector still forwarded"
    );
    assert_eq!(notify_argv(&migrated), support::codex_notify_argv());
    assert_eq!(
        fixture.run(&doctor, None).stdout_json()["data"][0]["status"],
        "converged"
    );
    assert_eq!(codex_setup(&fixture, &["--apply"])["changed"], false);
    assert_eq!(fs::read_to_string(&config).unwrap(), migrated);
}

#[test]
fn nested_prior_selector_restores_user_argv_on_direct_and_post_migration_removal() {
    let user = [
        "user-notifier",
        "--title",
        "a \"quoted\" argument",
        "",
        "\u{1f514}",
    ]
    .map(String::from);
    for migrate in [false, true] {
        let fixture = Fixture::new(POLICY);
        let config =
            installed_with_forward(&fixture, &forwarding(notify_argv(PRIOR_CONFIG), &user));
        if migrate {
            migrate_nested(&fixture, "--repair");
            let bytes = fs::read_to_string(&config).unwrap();
            assert_eq!(
                notify_argv(&bytes),
                forwarding(support::codex_notify_argv(), &user)
            );
            assert_eq!(codex_setup(&fixture, &["--apply"])["changed"], false);
            assert_eq!(fs::read_to_string(&config).unwrap(), bytes);
        }
        codex_setup(&fixture, &["--remove"]);
        assert_eq!(notify_argv(&fs::read_to_string(&config).unwrap()), user);
    }
}

#[test]
fn computer_use_wrapper_migrates_nested_prior_selector() {
    let user = [
        "user-notifier",
        "--title",
        "a \"quoted\" argument",
        "",
        "🔔",
    ]
    .map(String::from);
    for callback in [None, Some(user.as_slice())] {
        let fixture = Fixture::new(POLICY);
        let helper = fixture.home.join(
            ".codex/computer-use/Codex Computer Use.app/Contents/SharedSupport/SkyComputerUseClient.app/Contents/MacOS/SkyComputerUseClient",
        );
        fs::create_dir_all(helper.parent().unwrap()).unwrap();
        fs::write(&helper, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        let wrap = |previous: &[String]| {
            vec![
                helper.to_string_lossy().into_owned(),
                "turn-ended".into(),
                "--previous-notify".into(),
                serde_json::to_string(previous).unwrap(),
            ]
        };
        let mut prior = notify_argv(PRIOR_CONFIG);
        let mut expected = support::codex_notify_argv();
        if let Some(args) = callback {
            prior = forwarding(prior, args);
            expected = forwarding(expected, args);
        }
        let config = installed_with_notify(
            &fixture,
            wrap(&forwarding(support::codex_notify_argv(), &prior)),
        );
        let original = fs::read(&config).unwrap();
        let doctor = ["doctor", "--product", "codex", "--format", "json"];
        let status = fixture.run(&doctor, None).stdout_json();
        assert_eq!(status["data"][0]["status"], "migration-needed");
        let apply = ["setup", "--product", "codex", "--apply", "--format", "json"];
        assert_eq!(fixture.run(&apply, None).code, 65);
        assert_eq!(fs::read(&config).unwrap(), original);

        migrate_nested(&fixture, "--apply");
        let migrated = fs::read_to_string(&config).unwrap();
        assert_eq!(notify_argv(&migrated), wrap(&expected));
        assert_eq!(
            fixture.run(&doctor, None).stdout_json()["data"][0]["status"],
            "converged"
        );
        assert_eq!(codex_setup(&fixture, &["--apply"])["changed"], false);
        assert_eq!(fs::read_to_string(&config).unwrap(), migrated);
    }
}

#[test]
fn nested_lookalikes_and_foreign_chains_remain_byte_exact() {
    let prior = notify_argv(PRIOR_CONFIG);
    let mut edited = prior.clone();
    edited[2] = edited[2].replacen("exit 127", "exit 126", 1);
    assert_ne!(edited, prior);
    let mut extra = prior.clone();
    extra.push("--user-option".into());
    let chain = vec![
        "user-wrapper".into(),
        "--previous-notify".into(),
        serde_json::to_string(&prior).unwrap(),
    ];
    for forwarded in [
        edited,
        extra,
        vec!["user-notifier".into(), "two words".into()],
        chain,
    ] {
        let fixture = Fixture::new(POLICY);
        let config = installed_with_forward(&fixture, &forwarded);
        let original = fs::read(&config).unwrap();
        assert_eq!(codex_setup(&fixture, &["--apply"])["changed"], false);
        assert_eq!(fs::read(&config).unwrap(), original);
        codex_setup(&fixture, &["--remove"]);
        assert_eq!(
            notify_argv(&fs::read_to_string(&config).unwrap()),
            forwarded
        );
    }
}

#[test]
fn unsafe_or_repeated_forwarding_is_not_a_user_callback() {
    let prior = notify_argv(PRIOR_CONFIG);
    let unsafe_user = ["custom", "--forward-notify-argv-json", "[]"].map(String::from);
    for chain in [
        forwarding(prior.clone(), &prior),
        forwarding(prior.clone(), &unsafe_user),
    ] {
        let fixture = Fixture::new(POLICY);
        let config = installed_with_forward(&fixture, &chain);
        let original = fs::read(&config).unwrap();
        let apply = ["setup", "--product", "codex", "--apply", "--format", "json"];
        let refused = fixture.run(&apply, None);
        assert_eq!(refused.code, 65);
        assert_eq!(
            refused.stdout_json()["error"]["code"],
            "provider-notification-config-conflict"
        );
        assert_eq!(fs::read(&config).unwrap(), original);
    }
}
