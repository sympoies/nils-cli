//! Claude shell-escape (`!cmd`) rows. See
//! `docs/specs/history-row-classes-v1.md` ("Claude shell-escape rows").
use serde::{Deserialize, Serialize};

const INPUT_OPEN: &str = "<bash-input>";
const INPUT_CLOSE: &str = "</bash-input>";
const STDOUT_OPEN: &str = "<bash-stdout>";
const STDOUT_CLOSE: &str = "</bash-stdout>";
const STDERR_CLOSE: &str = "</bash-stderr>";
const SEPARATOR: &str = "</bash-stdout><bash-stderr>";

/// The closed `shell_command` object. `phase` tells the input row from the output row.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub(crate) enum ShellCommand {
    Input {
        command: String,
    },
    Output {
        stdout: String,
        stderr: String,
        truncated: bool,
    },
}

/// Match the complete input before display truncation. Receipt comparisons
/// need the original command, including all whitespace.
pub(crate) fn input_command(text: &str) -> Option<&str> {
    let command = text.strip_prefix(INPUT_OPEN)?.strip_suffix(INPUT_CLOSE)?;
    (!command.is_empty() && !command.contains(INPUT_OPEN) && !command.contains(INPUT_CLOSE))
        .then_some(command)
}

/// Recognize one exact Claude shell-escape form in the complete logical row text.
/// Anything else, and every other provider, is `None` and keeps its prior behavior.
pub(crate) fn parse(provider: &str, text: &str) -> Option<ShellCommand> {
    if provider != "claude" {
        return None;
    }
    if let Some(command) = input_command(text) {
        return Some(ShellCommand::Input {
            command: super::bounded_text(command).0,
        });
    }
    let body = text.strip_prefix(STDOUT_OPEN)?.strip_suffix(STDERR_CLOSE)?;
    if body.matches(SEPARATOR).count() != 1 {
        return None;
    }
    let (stdout, stderr) = body.split_once(SEPARATOR)?;
    if stdout.contains(STDOUT_CLOSE) || stderr.contains(STDERR_CLOSE) {
        return None;
    }
    let (stdout, stdout_cut) = super::bounded_text(stdout);
    let (stderr, stderr_cut) = super::bounded_text(stderr);
    Some(ShellCommand::Output {
        stdout,
        stderr,
        truncated: stdout_cut || stderr_cut,
    })
}

/// Row `text`: the bounded command on an input row and empty on an output row, so
/// output is sent once, in the object.
pub(crate) fn display_text(shell: &ShellCommand) -> String {
    match shell {
        ShellCommand::Input { command } => command.clone(),
        ShellCommand::Output { .. } => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn parse_accepts_only_the_exact_claude_forms() {
        let input = |command: &str| ShellCommand::Input {
            command: command.into(),
        };
        let output = |stdout: &str, stderr: &str| ShellCommand::Output {
            stdout: stdout.into(),
            stderr: stderr.into(),
            truncated: false,
        };
        let accepted = [
            ("<bash-input>ls -la</bash-input>", input("ls -la")),
            ("<bash-input>  a\nb  </bash-input>", input("  a\nb  ")),
            (
                "<bash-stdout></bash-stdout><bash-stderr></bash-stderr>",
                output("", ""),
            ),
            (
                "<bash-stdout>a\n</bash-stdout><bash-stderr>b\n</bash-stderr>",
                output("a\n", "b\n"),
            ),
            (
                "<bash-stdout></bash-stdout><bash-stderr>boom</bash-stderr>",
                output("", "boom"),
            ),
            (
                "<bash-stdout><b>x</b><bash-input>y</bash-input></bash-stdout><bash-stderr></bash-stderr>",
                output("<b>x</b><bash-input>y</bash-input>", ""),
            ),
        ];
        for (text, expected) in accepted {
            assert_eq!(parse("claude", text), Some(expected), "{text}");
            assert_eq!(parse("codex", text), None, "{text}");
        }
        let rejected = [
            "",
            "<bash-input></bash-input>",
            "<bash-input>ls",
            "x<bash-input>ls</bash-input>",
            "<bash-input>ls</bash-input>x",
            "<bash-input>a<bash-input>b</bash-input>",
            "<bash-input>a</bash-input>b</bash-input>",
            "<bash-stdout>out</bash-stdout>",
            "<bash-stderr>err</bash-stderr><bash-stdout>out</bash-stdout>",
            "<bash-stdout>a</bash-stdout> <bash-stderr>b</bash-stderr>",
            "<bash-stdout>a</bash-stdout><bash-stderr>b</bash-stderr>\n",
            "<bash-stdout>a</bash-stdout><bash-stderr>b</bash-stdout><bash-stderr>c</bash-stderr>",
            "<bash-stdout>a</bash-stdout>b</bash-stdout><bash-stderr>c</bash-stderr>",
            "<bash-stdout>a</bash-stdout><bash-stderr>b</bash-stderr>c</bash-stderr>",
        ];
        for text in rejected {
            assert_eq!(parse("claude", text), None, "{text:?}");
        }
    }

    #[test]
    fn serde_matches_the_frozen_shape() {
        assert_eq!(
            serde_json::to_value(ShellCommand::Input {
                command: "ls".into()
            })
            .unwrap(),
            json!({"phase":"input","command":"ls"})
        );
        assert_eq!(
            serde_json::to_value(ShellCommand::Output {
                stdout: "o".into(),
                stderr: "e".into(),
                truncated: true,
            })
            .unwrap(),
            json!({"phase":"output","stdout":"o","stderr":"e","truncated":true})
        );
    }

    #[test]
    fn display_text_is_the_command_then_empty() {
        let input = parse("claude", "<bash-input>ls</bash-input>").unwrap();
        assert_eq!(display_text(&input), "ls");
        let output = parse(
            "claude",
            "<bash-stdout>o</bash-stdout><bash-stderr></bash-stderr>",
        )
        .unwrap();
        assert_eq!(display_text(&output), "");
    }
}
