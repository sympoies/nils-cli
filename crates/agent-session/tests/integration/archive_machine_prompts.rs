//! Prompts that Claude Code writes itself, in live capture and in reconcile.

use pretty_assertions::assert_eq;
use serde_json::json;

use super::archive_commands::{Host, text};

/// A debug build waits for the row, also after the limit of the hook.
const WAIT: (&str, &str) = ("NILS_AGENT_SESSION_TEST_WAIT_FOR_ARCHIVE", "1");

const MACHINE: [&str; 7] = [
    "<task-notification>\n<task-id>t</task-id>",
    "<cross-session-message from=\"a\">",
    "<agent-message from=\"a\">",
    "<system-reminder>",
    "<bash-input>",
    "<local-command-stdout>",
    "<command-name>",
];

#[test]
fn a_machine_prompt_writes_only_the_answer_of_its_turn() {
    let host = Host::new();
    host.record("one", "claude", Some("builder"), "prov");
    host.live(&["one"]);
    let typed = "what does <task-notification> mean?";
    let prompts: Vec<_> = MACHINE
        .iter()
        .map(|prompt| format!("\n {prompt} MACHINE"))
        .chain([typed.to_owned()])
        .collect();
    let answers: Vec<_> = (1..=prompts.len()).map(|n| format!("answer {n}")).collect();
    let mut transcript = Vec::new();
    for (n, (prompt, answer)) in prompts.iter().zip(&answers).enumerate() {
        let turn = format!("p-{}", n + 1);
        let ask = json!({"hook_event_name": "UserPromptSubmit", "session_id": "prov",
            "prompt_id": turn, "prompt": prompt});
        let stop = json!({"hook_event_name": "Stop", "session_id": "prov",
            "prompt_id": turn, "last_assistant_message": answer});
        host.hook("one", &ask, true, &[WAIT]);
        host.hook("one", &stop, true, &[WAIT]);
        transcript.extend([("ask", prompt.as_str()), ("say", answer.as_str())]);
    }

    let mut expected: Vec<_> = answers
        .iter()
        .map(|answer| text("builder", "final", answer))
        .collect();
    expected.insert(MACHINE.len(), text("builder", "human", typed));
    assert_eq!(host.texts(), expected);
    assert_eq!(host.spooled(), 0);

    host.transcript("prov", &transcript);
    host.live(&[]);
    assert_eq!(host.reconcile(&[])["written"], 0);
}
