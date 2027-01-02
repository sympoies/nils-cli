//! Run the unchanged native composer assertions through the real transaction,
//! with fixture budgets independent of the shipped observation/hold caps.
use clap::Parser;
use nils_common::cli_contract::{Envelope, EnvelopeError, schema_version_for};
use pretty_assertions::assert_eq;
use std::time::Duration;

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/guarded_send/fixture.rs"
));

#[path = "../../../tests/guarded_send/native_composer.rs"]
mod native_composer;
#[path = "../../../tests/guarded_send/tmux_model.rs"]
mod tmux_model;

mod cleanup_budget;
mod retained_claims;

#[test]
fn clear_initial_prompt_submits_one_verified_collapsed_paste() {
    let _budget = Budget::enter();
    for (agent, marker) in [
        ("claude", "collapse-paste"),
        ("codex", "codex-collapse-paste"),
    ] {
        let fixture = Fixture::new(agent);
        let root = fixture.root();
        fs::write(root.join(marker), "").unwrap();
        let context = crate::CliContext {
            state_dir: root.join("state"),
            host: None,
        };
        let record = crate::load_session_record(&context, "guarded").unwrap();
        let text = "x".repeat(1100);
        crate::send::input::send_conversation_input_unlocked(
            &context,
            &record,
            Some(&text),
            &[crate::SpecialKey::Enter],
            &root.join("tmux"),
            None,
            (crate::PasteMode::Bracketed, None),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("submissions"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        assert!(
            fixture
                .calls()
                .iter()
                .any(|call| call.last().is_some_and(|key| key == "Right"))
        );
    }
}

struct Budget {
    _scope: crate::send::test_budget::Scope,
    retry: Duration,
}

impl Budget {
    fn enter() -> Self {
        Self {
            // The model still performs every real subprocess/state transition.
            // Give the fixture scheduling room without changing production caps.
            _scope: crate::send::test_budget::Scope::enter(Duration::from_secs(120)),
            retry: super::super::TEST_RETRY_WINDOW.replace(Duration::ZERO),
        }
    }
}

impl Drop for Budget {
    fn drop(&mut self) {
        super::super::TEST_RETRY_WINDOW.set(self.retry);
    }
}

fn run_fixture(root: &Path, args: &[&str]) -> CmdOutput {
    let _budget = Budget::enter();
    let cli = crate::cli::Cli::try_parse_from(
        std::iter::once("agent-session").chain(args.iter().copied()),
    )
    .unwrap();
    let crate::cli::Command::Send(args) = cli.command else {
        panic!("transaction fixture requires send arguments");
    };
    let context = crate::CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let schema = schema_version_for(crate::SCHEMA, crate::SEND_COMMAND, 1);
    let (code, value) = match crate::send::send_to_session(&context, args) {
        Ok(result) => (
            0,
            serde_json::to_value(Envelope::success(schema, result)).unwrap(),
        ),
        Err(error) => {
            let error = error.into_inner();
            let envelope: Envelope<()> = Envelope::failure(
                schema,
                EnvelopeError {
                    code: error.code,
                    message: error.message,
                    details: error.details,
                    hint: error.hint,
                },
            );
            (error.exit_code, serde_json::to_value(envelope).unwrap())
        }
    };
    CmdOutput {
        code,
        stdout: serde_json::to_vec(&value).unwrap(),
        stderr: Vec::new(),
    }
}
