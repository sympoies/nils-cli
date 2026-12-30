//! One completed user shell execution occupies one physical cursor position.
use super::*;

fn execution(value: &Value) -> Option<(&Value, &str)> {
    if value["type"] != "event_msg" {
        return None;
    }
    let payload = &value["payload"];
    let execution = match payload["type"].as_str()? {
        // Codex 0.120 execution events include separate stdout and stderr.
        "exec_command_end" => payload,
        "item_completed" if payload["item"]["type"] == "CommandExecution" => &payload["item"],
        _ => return None,
    };
    if execution["source"] != "user_shell" {
        return None;
    }
    // Codex wraps the typed command in shell argv, with the script last.
    let script = execution["command"].as_array()?.last()?.as_str()?;
    Some((execution, script))
}

// Codex 0.120 also records a context message immediately after the execution.
// Read across page boundaries only for an exact, unclassified shell wrapper.
fn companion(session: &HistorySession, value: &Value, offset: u64) -> Option<Projection> {
    let payload = &value["payload"];
    if payload["type"] != "message"
        || payload["role"] != "user"
        || payload
            .pointer("/internal_chat_message_metadata_passthrough/content_item_kinds")
            .is_some()
    {
        return None;
    }
    let [part] = payload["content"].as_array()?.as_slice() else {
        return None;
    };
    if part["type"] != "input_text" {
        return None;
    }
    let body = part["text"]
        .as_str()?
        .strip_prefix("<user_shell_command>\n<command>\n")?
        .strip_suffix("\n</result>\n</user_shell_command>")?;
    let start = offset.saturating_sub(MAX_LINE_BYTES as u64 + 1);
    let mut file = fs::File::open(&session.transcript_path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![0; (offset - start) as usize];
    file.read_exact(&mut bytes).ok()?;
    let line = bytes.strip_suffix(b"\n")?.rsplit(|b| *b == b'\n').next()?;
    let previous: Value = serde_json::from_slice(line).ok()?;
    let (_, script) = execution(&previous)?;
    body.strip_prefix(script)?
        .strip_prefix("\n</command>\n<result>\nExit code: ")?;
    Some(Projection::Hidden)
}

pub(super) fn project(
    session: &HistorySession,
    value: &Value,
    offset: u64,
    parts: bool,
) -> Option<Projection> {
    if value["type"] == "response_item" {
        return companion(session, value, offset);
    }
    let (execution, script) = execution(value)?;
    let (command, _) = classes::bounded_text(script);
    let stdout = execution["stdout"].as_str().unwrap_or_default();
    let stderr = execution["stderr"].as_str().unwrap_or_default();
    // Extended rollouts can clear both strings while retaining the aggregate.
    let stdout = if stdout.is_empty() && stderr.is_empty() {
        execution["aggregated_output"].as_str().unwrap_or_default()
    } else {
        stdout
    };
    let (stdout, stdout_cut) = classes::bounded_text(stdout);
    let (stderr, stderr_cut) = classes::bounded_text(stderr);
    let row = |index, shell| HistoryMessage {
        id: format!("{}-{offset}.{index}", session.id),
        paging_offset: offset,
        author: Some(Author::shell(&shell)),
        role: "user".into(),
        text: classes::shell_command::display_text(&shell),
        row_class: Some(RowClass::ShellCommand),
        shell_command: Some(shell),
        timestamp: projected_timestamp(value),
        parts: parts.then(Vec::new),
        ..Default::default()
    };
    Some(Projection::ShellPair(Box::new([
        row(0, ShellCommand::Input { command }),
        row(
            1,
            ShellCommand::Output {
                stdout,
                stderr,
                truncated: stdout_cut || stderr_cut,
            },
        ),
    ])))
}
