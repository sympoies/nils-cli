// Synthetic native notice rows use the same physical response/client event pair.
use super::*;
use std::io::Write;

pub(super) fn composer_tmux(root: &Path, launch: &str) -> PathBuf {
    let minimal = minimal_tmux(root);
    let bin = root.join("composer-tmux");
    fs::write(
        &bin,
        r#"#!/usr/bin/env sh
root=${0%/*}
case "$1" in
  show-environment)
    while [ "$#" -ge 4 ]; do
      case "$4" in
        AGENT_SESSION_ID) printf '%s\n' 'AGENT_SESSION_ID=beta' ;;
        AGENT_SESSION_STATE_DIR) printf 'AGENT_SESSION_STATE_DIR=%s\n' "$root" ;;
        AGENT_SESSION_RUNTIME_ID) printf 'AGENT_SESSION_RUNTIME_ID='; cat "$root/pane-runtime" ;;
        *) exit 1 ;;
      esac
      shift 4
      [ "$#" -eq 0 ] || shift
    done ;;
  capture-pane)
    if [ -f "$root/busy-pane" ]; then exec cat "$root/busy-pane"; fi
    printf '› '
    cat "$root/composer" || exit 1
    printf '\n\n  status\n'
    if [ -f "$root/draft-after-capture" ]; then
      mv "$root/draft-after-capture" "$root/composer"
    fi ;;
  send-keys|load-buffer|paste-buffer|delete-buffer)
    touch "$root/terminal-write"
    exit 1 ;;
  *) exec "$root/tmux" "$@" ;;
esac
"#,
    )
    .unwrap();
    fs::write(root.join("composer"), "").unwrap();
    fs::write(root.join("pane-runtime"), launch).unwrap();
    fs::set_permissions(&bin, fs::metadata(minimal).unwrap().permissions()).unwrap();
    bin
}

pub(super) fn path(root: &Path, id: &str) -> PathBuf {
    root.join("codex-home/sessions").join(format!("{id}.jsonl"))
}

pub(super) fn bind(context: &CliContext, id: &str, root: &Path, provider: &str) -> SessionRecord {
    let mut record = load_session_record(context, id).unwrap();
    record.provider_resume = Some(
        serde_json::from_value(json!({"provider":"codex","session_id":provider,
        "captured_at":"2026-01-01T00:00:00Z","capture_method":"fixture","resume_args":[]}))
        .unwrap(),
    );
    record.runtime.as_mut().unwrap().extra.insert(
        "agent_profile_provider_config_dir".into(),
        json!(root.join("codex-home")),
    );
    crate::write_session_record(context, &record).unwrap();
    transcript(root, &record);
    record
}

fn transcript(root: &Path, record: &SessionRecord) {
    write_transcript(&path(root, &record.id), record);
}

fn write_transcript(transcript: &Path, record: &SessionRecord) {
    let provider = &record.provider_resume.as_ref().unwrap().session_id;
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(transcript, format!("{}\n", json!({"type":"session_meta","timestamp":"2026-01-01T00:00:00Z",
        "payload":{"id":provider,"cwd":record.cwd,"source":"cli","timestamp":"2026-01-01T00:00:00Z"}}))).unwrap();
}

pub(super) fn append(path: &Path, text: &str, client: &str, turn: &str) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file,"{}",json!({"type":"response_item","timestamp":"2030-01-01T00:00:01Z","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":text}],
        "internal_chat_message_metadata_passthrough":{"turn_id":turn,"content_item_kinds":["user.text"]}}})).unwrap();
    writeln!(file,"{}",json!({"type":"event_msg","timestamp":"2030-01-01T00:00:01Z","payload":{"type":"user_message","client_id":client,"message":text}})).unwrap();
}

pub(crate) struct Wake {
    pub(super) state: Arc<ServeState>,
    pub(crate) commands: tokio::sync::mpsc::Receiver<codex_app_server::ControlCommand>,
    pub(crate) writes: Vec<String>,
    pub(super) first_rollout: Option<PathBuf>,
}

impl Wake {
    pub(crate) async fn queue(context: &CliContext) -> Self {
        let root = &context.state_dir;
        seed_session_with_runtime(root, "alpha", "codex", "hs-alpha");
        let alpha = load_session_record(context, "alpha").unwrap();
        let sender = provision_ready_coordination_fixture(context, &alpha);
        let mut record = load_session_record(context, "beta").unwrap();
        let runtime = record.runtime.as_mut().unwrap();
        let launch_id = runtime.launch_id.clone();
        runtime.extra.insert(
            "agent_profile_provider_config_dir".into(),
            json!(root.join("codex-home")),
        );
        crate::write_session_record(context, &record).unwrap();
        provision_ready_coordination_fixture(context, &record);
        let state = state(root, Some(TOKEN), composer_tmux(root, &launch_id));
        let (handle, commands) = codex_app_server::control_channel();
        state
            .codex_controls
            .lock()
            .unwrap()
            .insert(record.id, CodexControlEntry { launch_id, handle });
        let wake = Self {
            state,
            commands,
            writes: Vec::new(),
            first_rollout: None,
        };
        wake.idle();
        send_notification_fixture(&wake.state, &sender, "resume-wake").await;
        wake
    }

    pub(crate) fn idle(&self) {
        let context = &self.state.context;
        let record = load_session_record(context, "beta").unwrap();
        transcript(&context.state_dir, &record);
        let thread = record.provider_resume.unwrap().session_id;
        let launch = record.runtime.unwrap().launch_id;
        for kind in ["turn_started", "turn_completed"] {
            activity::ingest_event(context, "beta", serde_json::from_value(json!({
                "schema_version":activity::TURN_EVENT_VERSION,"event_id":format!("{thread}-{kind}"),"runtime_id":launch,
                "provider":"codex","provider_session_id":thread,"provider_turn_id":format!("{thread}-turn"),
                "kind":kind,"confidence":"authoritative"
            })).unwrap()).unwrap();
        }
    }

    pub(crate) fn drain(&self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(drain_coordination_notifications(self.state.clone()))
    }

    pub(crate) fn receipt(&self) -> Value {
        notification_fixture(&self.state.context.state_dir)
    }

    pub(crate) fn context(&self) -> &CliContext {
        &self.state.context
    }

    pub(crate) fn append(&self, text: &str, client: &str) {
        let root = &self.state.context.state_dir;
        let existing = path(root, "beta");
        let target = if let Some(rollout) = &self.first_rollout {
            // The provider creates its first rollout only after the native write.
            let record = load_session_record(self.context(), "beta").unwrap();
            write_transcript(rollout, &record);
            rollout
        } else {
            &existing
        };
        append(target, text, client, "wake-turn");
    }
}
