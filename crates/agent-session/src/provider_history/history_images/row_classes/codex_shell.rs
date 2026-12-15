//! One completed user shell execution occupies one physical cursor position.
use super::*;

pub(super) fn project(
    session: &HistorySession,
    value: &Value,
    offset: u64,
    parts: bool,
) -> Option<[HistoryMessage; 2]> {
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
    let (command, _) = classes::bounded_text(script);
    let (stdout, stdout_cut) = classes::bounded_text(
        execution["stdout"]
            .as_str()
            .or_else(|| execution["aggregated_output"].as_str())
            .unwrap_or_default(),
    );
    let (stderr, stderr_cut) =
        classes::bounded_text(execution["stderr"].as_str().unwrap_or_default());
    let row = |index, shell| HistoryMessage {
        id: format!("{}-{offset}.{index}", session.id),
        paging_offset: offset,
        role: "user".into(),
        text: classes::shell_command::display_text(&shell),
        row_class: Some(RowClass::ShellCommand),
        shell_command: Some(shell),
        timestamp: projected_timestamp(value),
        parts: parts.then(Vec::new),
        ..Default::default()
    };
    Some([
        row(0, ShellCommand::Input { command }),
        row(
            1,
            ShellCommand::Output {
                stdout,
                stderr,
                truncated: stdout_cut || stderr_cut,
            },
        ),
    ])
}
