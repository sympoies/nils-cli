//! Bridge managed session identity to the archive without changing activity state.
use crate::{
    CliContext, SessionRecord, cli::AgentKind, load_session_record, session_model::ModelSettings,
};
use agent_memory::{Archive, ArchiveConfig, Cls, SessionContext, capture};
use serde_json::Value;
use std::io::Write;

/// The host label of every row and month file this host writes.
pub(crate) fn host() -> String {
    crate::short_hostname().unwrap_or_else(|| "unknown".into())
}

fn session(record: &SessionRecord) -> SessionContext {
    let settings = ModelSettings::for_record(record);
    SessionContext {
        role: record.role.clone(),
        session_id: record.id.clone(),
        host: host(),
        account: match record.agent.as_str() {
            "claude" => crate::claude_account::applied_identity(record).map(|a| a.0),
            "codex" => crate::codex_account::selected_account(record),
            _ => None,
        },
        model: settings.model,
        effort: settings.reasoning_effort,
    }
}

// A blocked filesystem must not consume the activity or notification deadline.
// The writer's normal lock and spool budgets fit inside this outer limit.
fn best_effort(work: impl FnOnce() + Send + 'static) {
    // In-process session tests use synthetic state and must not archive it
    // through an inherited operator configuration.
    #[cfg(test)]
    if nils_test_support::hermetic::is_ambient("AGENT_SESSION_ARCHIVE_DIR") {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    if std::thread::Builder::new()
        .spawn(move || {
            work();
            let _ = tx.send(());
        })
        .is_ok()
    {
        // Integration tests that inspect the completed archive run the
        // debug CLI in a child process. Keep that child alive until the
        // writer finishes, including when the role filter rejects a row.
        #[cfg(debug_assertions)]
        if std::env::var("NILS_AGENT_SESSION_TEST_WAIT_FOR_ARCHIVE").as_deref() == Ok("1") {
            rx.recv().expect("archive writer exited without finishing");
            return;
        }
        let _ = rx.recv_timeout(std::time::Duration::from_millis(150));
    }
}

// Activity deliberately projects identifiers. Keep only the latest private
// provider binding outside the activity journal for opt-in mailbox capture.
#[derive(serde::Deserialize, serde::Serialize)]
struct ArchiveTurn {
    runtime: String,
    provider_session_id: Option<String>,
    turn_id: String,
}

const TURN_FILE: &str = "archive-turn.json";

impl ArchiveTurn {
    /// Replace the file without a sync, which could use up the time that is
    /// left for the month. After a power loss the file can be missing or
    /// empty, and mail then has no turn id.
    fn save(&self, session: &std::path::Path) -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(session)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.persist(session.join(TURN_FILE))?;
        Ok(())
    }
}

pub(crate) fn observe(
    context: &CliContext,
    id: &str,
    runtime: &str,
    agent: AgentKind,
    event: &str,
    raw: &Value,
) {
    if !matches!(
        event,
        "UserPromptSubmit" | "Stop" | "Interrupt" | "agent-turn-complete"
    ) {
        return;
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let (context, id, runtime, event, raw) = (
        context.clone(),
        id.to_owned(),
        runtime.to_owned(),
        event.to_owned(),
        raw.clone(),
    );
    best_effort(move || {
        let config = ArchiveConfig::from_env();
        if !(config.user
            || config.final_answer
            || config.notice
            || config.mail_in
            || config.mail_out)
        {
            return;
        }
        let Ok(record) = load_session_record(&context, &id) else {
            return;
        };
        let role = record.role.as_deref().unwrap_or_default();
        if !config.archives(role)
            || record.agent != agent.as_str()
            || record
                .runtime
                .as_ref()
                .is_none_or(|r| r.launch_id != runtime)
        {
            return;
        }
        let provider = if event == "agent-turn-complete" {
            raw["thread-id"].as_str()
        } else {
            raw["session_id"].as_str()
        };
        if !crate::activity::state_view::archive_provider_matches(
            &context, &record, agent, provider,
        ) {
            return;
        }
        let ctx = session(&record);
        let mut rows = match agent {
            AgentKind::Claude => capture::claude_hook(&ctx, &event, &raw, now),
            AgentKind::Codex if event == "agent-turn-complete" => {
                capture::codex_notify(&ctx, &raw, now)
            }
            AgentKind::Codex => capture::codex_hook(&ctx, &event, &raw, now),
            _ => return,
        };
        let archive = Archive::new(config);
        for row in &mut rows {
            if row.cls != Cls::Human {
                continue;
            }
            let notice = crate::notice::parse_notice(&row.text);
            let enabled = if notice.is_some() {
                archive.config.notice
            } else {
                archive.config.user
            };
            let origin = if enabled {
                crate::send::input_origin::for_archive(&context, &id, &runtime, row)
            } else {
                None
            };
            if let Some(notice) = notice {
                let (id, body) = (
                    notice.metadata.id().map(str::to_owned),
                    notice.body.to_owned(),
                );
                capture::notice(row, id.as_deref(), &body);
            }
            if let Some(origin) = origin {
                origin.apply(row);
            }
        }
        let turn = rows
            .last()
            .filter(|row| {
                archive.config.enabled(row) || archive.config.mail_in || archive.config.mail_out
            })
            .map(|row| ArchiveTurn {
                runtime,
                provider_session_id: row.provider_session_id.clone(),
                turn_id: row.turn_id.clone(),
            });
        // The transcript readers skip such a prompt too. Its turn stays the one
        // that mail joins, and its answer is stored.
        rows.retain(|row| {
            row.cls != Cls::Human
                || agent != AgentKind::Claude
                || !agent_memory::transcript_import::is_machine_prompt(&row.text)
        });
        // The month scan can outlast this helper, so the turn that mail joins
        // is saved before it. The rows come first: storage can block on
        // replacing the turn file, and a row that is not saved is lost.
        archive.append_turn(rows, || {
            if let Some(turn) = turn {
                let _ = turn.save(&crate::session_dir(&context, &id));
            }
        });
    });
}

pub(crate) fn mail(context: &CliContext, id: &str, msg_id: &str, sender: Option<&str>, body: &str) {
    let (context, id, msg_id, sender, body) = (
        context.clone(),
        id.to_owned(),
        msg_id.to_owned(),
        sender.map(str::to_owned),
        body.to_owned(),
    );
    best_effort(move || {
        let config = ArchiveConfig::from_env();
        if !(if sender.is_some() {
            config.mail_in
        } else {
            config.mail_out
        }) {
            return;
        }
        let Ok(record) = load_session_record(&context, &id) else {
            return;
        };
        let Some(agent @ (AgentKind::Claude | AgentKind::Codex)) =
            AgentKind::from_name(&record.agent)
        else {
            return;
        };
        let path = crate::session_dir(&context, &id).join(TURN_FILE);
        let turn = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ArchiveTurn>(&bytes).ok())
            .filter(|t| {
                record
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.launch_id == t.runtime)
                    && crate::activity::state_view::archive_provider_matches(
                        &context,
                        &record,
                        agent,
                        t.provider_session_id.as_deref(),
                    )
            });
        let provider = record
            .provider_resume
            .as_ref()
            .map(|p| p.session_id.as_str())
            .or_else(|| turn.as_ref()?.provider_session_id.as_deref());
        Archive::new(config).append(capture::mail(
            &session(&record),
            agent.as_str(),
            provider,
            turn.as_ref().map(|t| t.turn_id.as_str()),
            &msg_id,
            sender.as_deref(),
            &body,
        ));
    });
}

/// A private agent-hook projection has its own size limit. It never updates
/// the activity journal or diagnostics, even when malformed.
pub(crate) fn receive(context: &CliContext, agent: AgentKind) {
    use std::io::Read;
    const MAX: u64 = 1 << 20;
    let mut bytes = Vec::new();
    if let Some((id, runtime)) = crate::activity::provider_hook_runtime_from_env()
        && std::io::stdin()
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .is_ok()
        && bytes.len() as u64 <= MAX
        && let Ok(raw) = serde_json::from_slice::<Value>(&bytes)
        && let Some(event) = raw["hook_event_name"].as_str()
    {
        observe(context, &id, &runtime, agent, event, &raw);
    }
}

pub(crate) fn notify(context: &CliContext, id: &str, runtime: &str, payload: &str) {
    if let Ok(value) = serde_json::from_str(payload) {
        observe(
            context,
            id,
            runtime,
            AgentKind::Codex,
            "agent-turn-complete",
            &value,
        );
    }
}
