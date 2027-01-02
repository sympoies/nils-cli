use super::*;
use crate::agy::tests::{BEARER, agent_session_command, launch_serve_with_env};
use nils_test_support::EnvGuard;
use pretty_assertions::assert_eq;
use std::path::PathBuf;
use std::process::Command;

/// A model the scripted host lists, so a source can run under it.
const SOURCE_MODEL: &str = "fixture-configured";

/// Another model the same host lists, so a later source can move the
/// conversation on to one.
const OTHER_MODEL: &str = "fixture-other";

fn seed(h: &Harness, archive: bool) -> PathBuf {
    let path = crate::provider_history::agy::conversations_root(h.home())
        .join(SID)
        .join(".system_generated/logs/transcript_full.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    h.touch("exact");
    h.launch_with(ID, &["--title", "Saved question"], true)
        .unwrap();
    h.wait_phase(ID, "waiting");
    stop(h, ID);
    if archive {
        let record = crate::load_session_record(&h.context, ID).unwrap();
        crate::archive_session_with_expected_incarnation(
            &h.context,
            ID,
            h.tmux.0.clone(),
            launch_id(&record),
        )
        .unwrap();
        assert!(!crate::session_dir(&h.context, ID).exists());
    }
    fs::write(h.root.join("methods.log"), "").unwrap();
    path
}

pub(super) fn start(h: &Harness, id: &str) -> Command {
    h.sessions.lock().unwrap().push(id.into());
    let mut command = agent_session_command(h.home());
    command
        .env("AGENT_SESSION_AGY_MODEL", "fixture-configured")
        .arg("--state-dir")
        .arg(&h.context.state_dir)
        .args([
            "start", "--agent", "agy", "--resume", SID, "--id", id, "--format", "json",
        ])
        .arg("--tmux-bin")
        .arg(&h.tmux.0)
        .arg("--agent-bin")
        .arg(h.home().join("fake-agy"));
    command
}

pub(super) fn run(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}

#[test]
fn exact_start_continues_stopped_history_once() {
    let h = harness_with(PROVIDER);
    let path = seed(&h, false);
    let first = fs::read_to_string(&path).unwrap();
    assert!(first.contains("synthetic prompt"));
    let result = run(&mut start(&h, "replacement"));
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["session"]["id"], "replacement");
    let record = crate::load_session_record(&h.context, "replacement").unwrap();
    assert_eq!(record.cwd, h.root.to_str().unwrap());
    assert_eq!(
        control::inspect(&h.context, &record)
            .unwrap()
            .conversation_id,
        SID
    );
    assert_eq!(
        methods(&h),
        [
            "initialize",
            "session/load",
            "session/set_config_option",
            "session/set_mode"
        ]
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), first);
    assert_eq!(h.turn_state("replacement")["current_turn"], Value::Null);
    assert!(!pane(&h, &record).contains(CANARY));
    let before = h.turn_state("replacement");
    crate::agy::send_tests::send(&h, "replacement", "continue", &[]).unwrap();
    h.wait_next_result("replacement", &before);
    h.wait_phase("replacement", "waiting");
    assert_eq!(fs::read_to_string(h.root.join("recalled")).unwrap(), first);
    let after = fs::read_to_string(path).unwrap();
    let appended = after.strip_prefix(&first).unwrap();
    assert_eq!(appended.lines().count(), 1);
    assert!(appended.contains("continue"));
    assert_eq!(refusal(resume(&h, ID)).0, "agy-resume-writer-live");
}

/// The model option the bridge set on the loaded conversation, if any.
fn applied_model(h: &Harness) -> Option<String> {
    fs::read_to_string(h.root.join("model-recorded"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The model a resumed record bound to its own runtime.
fn recorded_model(h: &Harness, id: &str) -> Option<String> {
    let record = crate::load_session_record(&h.context, id).unwrap();
    crate::agy::recorded_model(&record).map(str::to_owned)
}

/// Seed a stopped (or archived) source that ran under SOURCE_MODEL, then
/// resume it with no model environment at all.
fn seed_with_source_model(h: &Harness, archive: bool) {
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", SOURCE_MODEL);
    // The seeding launch applies SOURCE_MODEL through session/new, so the
    // conversation has to offer the option to select it.
    h.touch("model-offered");
    seed(h, archive);
    // Only the resumed launch may record a model option: the seeding launch
    // already applied SOURCE_MODEL and would otherwise satisfy the assertion.
    fs::write(h.root.join("model-recorded"), b"").unwrap();
}

#[test]
fn exact_start_inherits_the_stopped_source_recorded_model() {
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    let mut command = start(&h, "inherited");
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    let result = run(&mut command);
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(SOURCE_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_inherits_the_archived_source_recorded_model() {
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, true);
    let mut command = start(&h, "inherited");
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    let result = run(&mut command);
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(SOURCE_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_inherits_the_model_without_a_launch_environment() {
    // A source launched before the model was recorded still knows it through
    // the runtime binding, which is what the archive keeps as well.
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", SOURCE_MODEL);
    h.touch("model-offered");
    seed(&h, false);
    let record = crate::load_session_record(&h.context, ID).unwrap();
    let mut cleared = record.clone();
    cleared.extra.remove("launch_env");
    crate::write_session_record(&h.context, &cleared).unwrap();
    let mut command = start(&h, "inherited");
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    let result = run(&mut command);
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(SOURCE_MODEL.to_owned())
    );
}

#[test]
fn exact_start_says_so_when_the_source_recorded_no_model() {
    // The harness clears AGENT_SESSION_AGY_MODEL, so this source has none.
    let h = harness_with(PROVIDER);
    seed(&h, false);
    let mut command = start(&h, "unknown");
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    let result = run(&mut command);
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(recorded_model(&h, "unknown"), None);
    assert_eq!(result["data"]["model_source"], "unknown", "{result}");
    assert_eq!(applied_model(&h), None, "no model option may be set");
}

#[test]
fn history_resume_inherits_the_archived_source_model() {
    // History resume shares the exact-ID admission, so the archived model is
    // the same inheritance and needs its own route covered (#5681).
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, true);
    let history_id = crate::provider_history::stable_history_id("agy", None, SID);
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[("AGENT_SESSION_AGY_BIN", &h.home().join("fake-agy"))],
    );
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let endpoint = url
        .join(&format!("history/sessions/{history_id}/resume"))
        .unwrap();
    let lock =
        h.context
            .state_dir
            .join("coordination")
            .join(crate::start_resume::conversation_lock_name(
                AgentKind::Agy,
                SID,
            ));
    fs::remove_file(&lock).unwrap();
    let response: Value = client
        .post(endpoint)
        .bearer_auth(BEARER)
        .json(&json!({}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    std::assert_eq!(response["ok"], true, "{response}");
    let id = response["data"]["session"]["id"].as_str().unwrap();
    assert_eq!(recorded_model(&h, id), Some(SOURCE_MODEL.to_owned()));
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_reports_a_source_model_the_listing_no_longer_carries() {
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    let mut record = crate::load_session_record(&h.context, ID).unwrap();
    // Replace the recorded model with one the scripted host does not list.
    record
        .runtime
        .as_mut()
        .unwrap()
        .extra
        .insert("agy_acp_model".into(), serde_json::json!("fixture-retired"));
    record.extra.remove("launch_env");
    crate::write_session_record(&h.context, &record).unwrap();
    let mut command = start(&h, "unavailable");
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    let result = run(&mut command);
    assert_eq!(result["error"]["code"], "agy-model-unavailable", "{result}");
    assert!(methods(&h).is_empty(), "no launch may run");
}

/// A further stopped record for the conversation under test, which is another
/// source for the next resume. `model` is the model that source ran under; none
/// leaves it recording no model.
///
/// A record without a model is the population a resume can no longer produce,
/// because a resume now inherits one, so it is the record a conversation left
/// behind before the model was recorded. Launching a session that selected none
/// is the only way the fixture can make one.
///
/// It launches on a conversation of its own and is then bound to the one under
/// test: the harness stops a session it launched itself, and a resume the CLI
/// ran cannot be stopped that way, so the second source cannot be a real resume
/// of the same conversation.
fn stopped_source(h: &Harness, id: &str, model: Option<&str>) {
    // A conversation of its own, so the launch does not take the writer the
    // source under test holds, and one that offers the model to select.
    h.touch("model-offered");
    h.touch("new-other");
    let selected = model.map(|model| EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", model));
    h.start_idle(id);
    h.wait_phase(id, "waiting");
    stop(h, id);
    drop(selected);
    let mut record = crate::load_session_record(&h.context, id).unwrap();
    record.provider_resume.as_mut().unwrap().session_id = SID.into();
    crate::write_session_record(&h.context, &record).unwrap();
}

/// An exact-ID resume whose own request names no model, with the provider's
/// recorded options cleared so only that launch can be observed.
fn resume_without_model(h: &Harness, id: &str) -> Value {
    fs::write(h.root.join("model-recorded"), b"").unwrap();
    let mut command = start(h, id);
    command.env_remove("AGENT_SESSION_AGY_MODEL");
    run(&mut command)
}

#[test]
fn exact_start_ignores_a_source_that_recorded_no_model() {
    // A source that recorded no model sits beside the one that has it. Refusing
    // that population would drop a resume that worked before, so the resume
    // inherits the model the conversation last verifiably ran under and leaves
    // the silent source out of the choice.
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    stopped_source(&h, "silent", None);
    assert_eq!(recorded_model(&h, "silent"), None);
    let result = resume_without_model(&h, "inherited");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(SOURCE_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_keeps_the_model_of_the_most_recent_source() {
    // A later source moved the conversation onto another model. The newest
    // source that recorded one is the model to inherit, not the oldest and not
    // a refusal over the difference.
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    stopped_source(&h, "moved-on", Some(OTHER_MODEL));
    assert_eq!(recorded_model(&h, "moved-on"), Some(OTHER_MODEL.to_owned()));
    let result = resume_without_model(&h, "inherited");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(OTHER_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(OTHER_MODEL));
}

#[test]
fn exact_start_inherits_the_model_beside_an_archive_without_one() {
    // An archive written before the model was recorded carries none. A record
    // that has one is enough: the pair is not a disagreement to refuse.
    let h = harness_with(PROVIDER);
    seed(&h, true);
    let archive = crate::provider_history::archive_root(&h.context.state_dir).join(format!(
        "{}.json",
        crate::provider_history::stable_history_id("agy", None, SID)
    ));
    let stored: Value = serde_json::from_slice(&fs::read(&archive).unwrap()).unwrap();
    assert_eq!(stored["agy_acp_model"], Value::Null, "{stored}");
    stopped_source(&h, "recorded", Some(SOURCE_MODEL));
    let result = resume_without_model(&h, "inherited");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(SOURCE_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_keeps_the_newer_archived_model_when_an_older_conversation_is_archived_last() {
    // A ran under the costly SOURCE_MODEL, then B resumed it under the cheaper
    // OTHER_MODEL. Both share one history id, so archiving B first and A last
    // replaces B's archive file with A's. The surviving archive must keep B's
    // newer verified choice, and exact resume must still apply it.
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    let a = crate::load_session_record(&h.context, ID).unwrap();
    stopped_source(&h, "moved-on", Some(OTHER_MODEL));
    let b = crate::load_session_record(&h.context, "moved-on").unwrap();
    assert!(b.created_at > a.created_at, "{a:?} {b:?}");
    assert_eq!(recorded_model(&h, ID), Some(SOURCE_MODEL.to_owned()));
    assert_eq!(recorded_model(&h, "moved-on"), Some(OTHER_MODEL.to_owned()));
    crate::archive_session_with_expected_incarnation(
        &h.context,
        "moved-on",
        h.tmux.0.clone(),
        launch_id(&b),
    )
    .unwrap();
    crate::archive_session_with_expected_incarnation(
        &h.context,
        ID,
        h.tmux.0.clone(),
        launch_id(&a),
    )
    .unwrap();
    assert!(!crate::session_dir(&h.context, "moved-on").exists());
    assert!(!crate::session_dir(&h.context, ID).exists());

    let result = resume_without_model(&h, "inherited");
    assert_eq!(result["data"]["model_source"], "source", "{result}");
    assert_eq!(
        recorded_model(&h, "inherited"),
        Some(OTHER_MODEL.to_owned())
    );
    assert_eq!(applied_model(&h).as_deref(), Some(OTHER_MODEL));
}

#[test]
fn exact_start_lets_an_explicit_model_win_over_what_the_sources_recorded() {
    // A request that names a model is the operator's own choice and outranks
    // every source, including the newest one.
    let h = harness_with(PROVIDER);
    seed_with_source_model(&h, false);
    stopped_source(&h, "moved-on", Some(OTHER_MODEL));
    fs::write(h.root.join("model-recorded"), b"").unwrap();
    let mut chosen = start(&h, "chosen");
    chosen.env("AGENT_SESSION_AGY_MODEL", SOURCE_MODEL);
    let result = run(&mut chosen);
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"].get("model_source"), None, "{result}");
    assert_eq!(recorded_model(&h, "chosen"), Some(SOURCE_MODEL.to_owned()));
    assert_eq!(applied_model(&h).as_deref(), Some(SOURCE_MODEL));
}

#[test]
fn exact_start_reports_no_model_when_only_the_provider_reported_one() {
    // The owner never chose a model, so the conversation ran on whatever the
    // provider defaults to and reports it back. That is not the owner's choice,
    // so the archive keeps no model and the resume reports none rather than
    // inheriting a default as though the source had picked it.
    let h = harness_with(PROVIDER);
    h.touch("model-reported");
    seed(&h, true);
    let archive = crate::provider_history::archive_root(&h.context.state_dir).join(format!(
        "{}.json",
        crate::provider_history::stable_history_id("agy", None, SID)
    ));
    let stored: Value = serde_json::from_slice(&fs::read(&archive).unwrap()).unwrap();
    assert_eq!(stored["agy_acp_model"], Value::Null, "{stored}");
    let result = resume_without_model(&h, "inherited");
    std::assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["model_source"], "unknown", "{result}");
    assert_eq!(recorded_model(&h, "inherited"), None);
    assert_eq!(applied_model(&h), None, "no model option may be set");
}

#[test]
fn exact_archive_requires_the_same_isolated_home() {
    let h = harness_with(PROVIDER);
    let root = h.home().join("accounts");
    let home = crate::agy::launch_create_tests::install(&root, "sample");
    let _accounts = EnvGuard::set(
        &h.lock,
        "AGENT_SESSION_AGY_ACCOUNT_ROOT",
        root.to_str().unwrap(),
    );
    let transcript = crate::provider_history::agy::conversations_root(&home)
        .join(SID)
        .join(".system_generated/logs/transcript_full.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    h.touch("exact");
    h.launch_with(ID, &["--account", "sample"], true).unwrap();
    h.wait_phase(ID, "waiting");
    stop(&h, ID);
    let record = crate::load_session_record(&h.context, ID).unwrap();
    crate::archive_session_with_expected_incarnation(
        &h.context,
        ID,
        h.tmux.0.clone(),
        launch_id(&record),
    )
    .unwrap();
    fs::write(h.root.join("methods.log"), "").unwrap();
    let other = h.home().join("other");
    crate::agy::launch_create_tests::install(&other, "sample");
    let mut cmd = start(&h, "replacement");
    cmd.env("AGENT_SESSION_AGY_ACCOUNT_ROOT", &other);
    assert_eq!(run(&mut cmd)["error"]["code"], "resume-account-mismatch");
    assert!(methods(&h).is_empty());
    cmd.env("AGENT_SESSION_AGY_ACCOUNT_ROOT", &root);
    let reclassified = run(start(&h, "reclassified")
        .env("HOME", &home)
        .env("AGENT_SESSION_AGY_ACCOUNT_ROOT", &root)
        .arg("--check-resume"));
    std::assert_eq!(reclassified["error"]["code"], "resume-account-mismatch");
    assert!(methods(&h).is_empty());
    let checked = run(start(&h, "checked")
        .env("AGENT_SESSION_AGY_ACCOUNT_ROOT", &root)
        .arg("--check-resume"));
    assert_eq!(checked["data"]["account"], "sample");
    let history = crate::provider_history::stable_history_id("agy", None, SID);
    let archive =
        crate::provider_history::archive_root(&h.context.state_dir).join(format!("{history}.json"));
    let original = fs::read(&archive).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed.as_object_mut().unwrap().remove("account");
    fs::write(&archive, changed.to_string()).unwrap();
    assert_eq!(run(&mut cmd)["error"]["code"], "resume-source-unknown");
    assert!(methods(&h).is_empty());
    let state = &h.context.state_dir;
    let row = crate::provider_history::HistoryCatalog::new(
        Vec::new(),
        crate::provider_history::archive_root(state),
        crate::provider_history::star_root(state),
    )
    .with_session_state_dir(state.clone())
    .resolve_fresh(&history)
    .unwrap();
    assert!(!row.resumable);
    changed = serde_json::from_slice(&original).unwrap();
    changed["provider_session_id"] = json!("00000000-0000-4000-8000-000000000007");
    fs::write(&archive, changed.to_string()).unwrap();
    assert_eq!(run(&mut cmd)["error"]["code"], "resume-source-unknown");
    assert!(methods(&h).is_empty());
    fs::write(&archive, original).unwrap();
    let result = run(&mut cmd);
    assert_eq!(result["ok"], true, "{result}");
    let loaded = crate::load_session_record(&h.context, "replacement").unwrap();
    assert_eq!(crate::agy::bound(&loaded), Some("sample"));
    assert_eq!(
        crate::runtime_extra_string(&loaded, "agy_acp_home"),
        home.to_str()
    );
}

#[test]
fn exact_start_race_on_archive_loads_once() {
    let h = harness_with(PROVIDER);
    seed(&h, true);
    let mut a = start(&h, "first");
    let mut b = start(&h, "second");
    let barrier = std::sync::Barrier::new(2);
    let mut results = std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            barrier.wait();
            run(&mut a)
        });
        barrier.wait();
        [run(&mut b), other.join().unwrap()]
    });
    results.sort_by_key(|r| r["ok"] == true);
    assert_eq!(results[1]["ok"], true, "{results:?}");
    assert!(
        matches!(
            results[0]["error"]["code"].as_str(),
            Some("agy-resume-writer-live" | "resume-source-live")
        ),
        "{results:?}"
    );
    assert_eq!(
        methods(&h),
        [
            "initialize",
            "session/load",
            "session/set_config_option",
            "session/set_mode"
        ]
    );
    assert_eq!(
        run(&mut start(&h, "third"))["error"]["code"],
        "resume-source-live"
    );
    assert_eq!(
        fs::read_dir(h.context.state_dir.join("sessions"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn exact_start_refuses_unproven_sources_and_wrong_load() {
    let h = harness_with(PROVIDER);
    let transcript = seed(&h, false);
    let before = crate::load_session_record(&h.context, ID).unwrap();
    for (args, code) in [
        (["--account", "other"], "resume-account-mismatch"),
        (
            ["--cwd", h.home().to_str().unwrap()],
            "resume-source-unknown",
        ),
        (["--prompt", "unexpected"], "agy-resume-unsupported"),
    ] {
        assert_eq!(run(start(&h, "denied").args(args))["error"]["code"], code);
        assert!(!crate::session_dir(&h.context, "denied").exists());
    }
    let writer = crate::start_resume::conversation_lock(&h.context, AgentKind::Agy, SID).unwrap();
    assert_eq!(
        run(start(&h, "denied").arg("--check-resume"))["error"]["code"],
        "agy-resume-writer-live"
    );
    assert_eq!(
        run(&mut start(&h, "denied"))["error"]["code"],
        "agy-resume-writer-live"
    );
    drop(writer);
    let mut incomplete = before.clone();
    incomplete
        .runtime
        .as_mut()
        .unwrap()
        .extra
        .remove(PROCESS_KEY);
    crate::write_session_record(&h.context, &incomplete).unwrap();
    assert_eq!(
        run(&mut start(&h, "denied"))["error"]["code"],
        "resume-source-unknown"
    );
    crate::write_session_record(&h.context, &before).unwrap();
    let moved = h.root.join("moved");
    fs::rename(&transcript, &moved).unwrap();
    assert_eq!(
        run(&mut start(&h, "denied"))["error"]["code"],
        "resume-history-missing"
    );
    std::os::unix::fs::symlink(&moved, &transcript).unwrap();
    assert_eq!(
        run(&mut start(&h, "denied"))["error"]["code"],
        "resume-source-unknown"
    );
    fs::rename(&moved, &transcript).unwrap();
    assert!(methods(&h).is_empty());
    for (switch, code, expected) in [
        ("no-load", "agy-resume-unsupported", vec!["initialize"]),
        (
            "wrong-result",
            "agy-resume-conversation-mismatch",
            vec!["initialize", "session/load"],
        ),
    ] {
        h.touch(switch);
        let result = run(&mut start(&h, switch));
        assert_eq!(result["error"]["code"], code, "{result}");
        assert_eq!(methods(&h), expected);
        assert_rolled_back(&h, &before);
        assert!(
            crate::load_session_record(&h.context, switch)
                .ok()
                .is_none_or(|r| r.provider_resume.is_none())
        );
        fs::remove_file(h.root.join(switch)).unwrap();
        fs::write(h.root.join("methods.log"), "").unwrap();
    }
}

#[test]
fn authenticated_serve_resumes_archived_agy_by_provider_and_history_id() {
    for history in [false, true] {
        let h = harness_with(PROVIDER);
        let path = seed(&h, true);
        let first = fs::read_to_string(&path).unwrap();
        let state = &h.context.state_dir;
        let stars = crate::provider_history::star_root(state);
        let history_id = crate::provider_history::stable_history_id("agy", None, SID);
        let starred = "2026-01-02T03:04:05Z";
        crate::provider_history::write_star(&stars, &history_id, starred).unwrap();
        let (_daemon, url) = launch_serve_with_env(
            &h.context,
            &h.tmux,
            h.home(),
            &[("AGENT_SESSION_AGY_BIN", &h.home().join("fake-agy"))],
        );
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let (route, body, id) = if history {
            (
                format!("history/sessions/{history_id}/resume"),
                json!({}),
                ID,
            )
        } else {
            (
                "sessions/resume/v1".into(),
                json!({"agent":"agy","resume":SID,"id":"replacement"}),
                "replacement",
            )
        };
        let endpoint = url.join(&route).unwrap();
        let listed: Value = client
            .get(url.join("history/sessions?provider=agy").unwrap())
            .bearer_auth(BEARER)
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(listed["data"]["sessions"][0]["resumable"], true, "{listed}");
        assert_eq!(
            client
                .post(endpoint.clone())
                .json(&body)
                .send()
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        let lock = h.context.state_dir.join("coordination").join(
            crate::start_resume::conversation_lock_name(AgentKind::Agy, SID),
        );
        fs::remove_file(&lock).unwrap();
        let preflight: Value = client
            .post(url.join("resume-preflight/v1").unwrap())
            .bearer_auth(BEARER)
            .json(&json!({"agent":"agy","resume":SID}))
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(preflight["data"]["provider_session_id"], SID, "{preflight}");
        assert_eq!(preflight["data"]["account"], Value::Null);
        assert!(!lock.exists());
        assert!(methods(&h).is_empty());
        h.sessions.lock().unwrap().push(id.into());
        let response: Value = client
            .post(endpoint)
            .bearer_auth(BEARER)
            .json(&body)
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(response["data"]["session"]["id"], id, "{response}");
        if history {
            assert_eq!(response["data"]["session"]["title"], "Saved question");
            assert_eq!(response["data"]["original_account_known"], true);
        }
        assert!(!response.to_string().contains("agy_acp_home"));
        assert_eq!(
            methods(&h),
            ["initialize", "session/load", "session/set_mode"]
        );
        assert_eq!(fs::read_to_string(path).unwrap(), first);
        let restored = crate::provider_history::HistoryCatalog::new(
            Vec::new(),
            crate::provider_history::archive_root(state),
            stars,
        )
        .with_session_state_dir(state.clone())
        .resolve_fresh(&history_id)
        .unwrap();
        assert!(restored.archived_at.is_none());
        assert_eq!(restored.starred_at.as_deref(), Some(starred));
        let messages: Value = client
            .get(
                url.join(&format!("history/sessions/{history_id}/messages"))
                    .unwrap(),
            )
            .bearer_auth(BEARER)
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert!(
            messages["data"].to_string().contains("synthetic prompt"),
            "{messages}"
        );
    }
}

#[test]
fn history_resumes_archived_replacement_with_stopped_source() {
    use crate::provider_history::{self, HistoryCatalog};
    use crate::provider_prompt::row_classes::shell_command::ShellCommand;

    let h = harness_with(PROVIDER);
    let path = seed(&h, false);
    let first = fs::read_to_string(&path).unwrap();
    h.launch_with(
        "replacement",
        &["--resume", SID, "--title", "Current question"],
        false,
    )
    .unwrap();
    let record = crate::load_session_record(&h.context, "replacement").unwrap();
    assert_eq!(
        control::inspect(&h.context, &record)
            .unwrap()
            .conversation_id,
        SID
    );
    provider_history::agy::shell::record(
        &h.context,
        &record,
        "fixture-request",
        ShellCommand::Input {
            command: "echo current".into(),
        },
    )
    .unwrap();
    let state = &h.context.state_dir;
    let history = provider_history::stable_history_id("agy", None, SID);
    let catalog = HistoryCatalog::new(
        Vec::new(),
        provider_history::archive_root(state),
        provider_history::star_root(state),
    )
    .with_session_state_dir(state.clone());
    let current = catalog.resolve_fresh(&history).unwrap();
    let page = catalog
        .messages(&history, None, 10, Default::default())
        .unwrap();
    stop(&h, "replacement");
    crate::archive_session_with_expected_incarnation(
        &h.context,
        "replacement",
        h.tmux.0.clone(),
        launch_id(&record),
    )
    .unwrap();
    assert!(crate::session_dir(&h.context, ID).exists());
    let archived = catalog.resolve_fresh(&history).unwrap();
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[("AGENT_SESSION_AGY_BIN", &h.home().join("fake-agy"))],
    );
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let endpoint = url
        .join(&format!("history/sessions/{history}/resume"))
        .unwrap();
    let resume = || -> Value {
        client
            .post(endpoint.clone())
            .bearer_auth(BEARER)
            .json(&json!({}))
            .send()
            .unwrap()
            .json()
            .unwrap()
    };
    let response = resume();
    std::assert_eq!(
        response["data"]["session"]["id"],
        "replacement",
        "{response}"
    );
    assert_eq!(response["data"]["session"]["title"], "Current question");
    let refused = resume();
    assert_eq!(refused["error"]["code"], "history-session-live");
    assert_eq!(refused["error"]["details"]["id"], "replacement");
    assert_eq!(current.title.as_deref(), Some("Current question"));
    assert!(
        page.messages
            .iter()
            .any(|m| m.text.contains("echo current"))
    );
    assert_eq!(archived.archived_session_id.as_deref(), Some("replacement"));
    assert!(archived.resumable);
    assert!(crate::session_dir(&h.context, ID).exists());
    assert_eq!(fs::read_to_string(path).unwrap(), first);
    assert_eq!(
        methods(&h).iter().filter(|m| *m == "session/load").count(),
        2
    );
    assert!(!methods(&h).iter().any(|m| m == "session/new"));
}
