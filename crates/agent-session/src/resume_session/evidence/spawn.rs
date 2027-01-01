//! The exclusive native spawn path.
use super::*;

/// tmux prints these only when `new-session` created no pane process: the
/// name was taken, the window or its process could not be created, or the
/// request never reached a server. Any other failure proves nothing.
const NOT_CREATED: [&str; 3] = [
    "duplicate session: ",
    "create window failed: ",
    "error connecting to ",
];

/// Consume the not-spawned marker durably, then invoke tmux, then save what
/// it returned. A launch without a saved attempt runs as before.
pub(crate) fn launch(
    state_dir: &Path,
    record: &SessionRecord,
    spawn: impl FnOnce() -> Result<TmuxRuntimeIdentity, CliError>,
) -> Result<TmuxRuntimeIdentity, CliError> {
    consume(state_dir, record)?;
    reached(Boundary::SpawnConsumed);
    let result = spawn();
    reached(Boundary::Spawned);
    save_result(state_dir, record, &result);
    reached(Boundary::SpawnSaved);
    result
}

fn consume(state_dir: &Path, record: &SessionRecord) -> Result<(), CliError> {
    let binding = crate::coordination::handover::participant::binding(state_dir, &record.id)?;
    let required = binding.is_some();
    let (mut ledger, launch_id) = match recorded(state_dir, record) {
        Ok(Some(saved)) => saved,
        _ if required => return Err(unavailable(&record.id)),
        Ok(None) => return Ok(()),
        Err(_) => return store::invalidate(state_dir, &record.id),
    };
    let Some(attempt) = ledger.attempt_mut(&launch_id) else {
        return if required {
            Err(unavailable(&record.id))
        } else {
            Ok(())
        };
    };
    if attempt.handover_id != binding || Position::of(record).as_ref() != Some(&attempt.to) {
        return Err(unavailable(&record.id));
    }
    if attempt.launch != Launch::NotSpawned || attempt.settlement.is_some() {
        return Err(CliError::runtime(
            "resume-evidence-conflict",
            "this launch was already spawned or settled",
            Some(json!({ "id": record.id })),
        ));
    }
    attempt.launch = Launch::Consumed;
    // An unconsumed marker must not survive the launch it denies.
    if store::save(state_dir, &mut ledger).is_err() {
        if required {
            return Err(unavailable(&record.id));
        }
        store::invalidate(state_dir, &record.id)?;
    }
    Ok(())
}

fn save_result(
    state_dir: &Path,
    record: &SessionRecord,
    result: &Result<TmuxRuntimeIdentity, CliError>,
) {
    let Ok(Some((mut ledger, launch_id))) = recorded(state_dir, record) else {
        return;
    };
    let Some(attempt) = ledger.attempt_mut(&launch_id) else {
        return;
    };
    match result {
        Ok(identity) => {
            attempt.launch = Launch::Launched;
            attempt.runtime_identity = serde_json::to_value(identity).ok();
        }
        Err(error) if created_nothing(error) => attempt.launch = Launch::NotCreated,
        Err(_) => return,
    }
    // Without this save the attempt stays consumed, which proves nothing.
    let _ = store::save(state_dir, &mut ledger);
}

fn recorded(state_dir: &Path, record: &SessionRecord) -> io::Result<Option<(Ledger, String)>> {
    let ledger = store::load(state_dir, &record.id)?.filter(|ledger| ledger.describes(record));
    let launch_id = Position::of(record).map(|position| position.session_incarnation);
    Ok(ledger.zip(launch_id))
}

fn created_nothing(error: &CliError) -> bool {
    error.code() == "command-failed"
        && error
            .message()
            .strip_prefix("tmux new-session failed: ")
            .is_some_and(|text| {
                !text.contains('\n') && NOT_CREATED.iter().any(|known| text.starts_with(known))
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn only_a_definitive_tmux_refusal_proves_that_nothing_was_created() {
        for (code, text, expected) in [
            ("command-failed", "duplicate session: as-x", true),
            ("command-failed", "create window failed: fork failed", true),
            (
                "command-failed",
                "error connecting to /run/x (Permission denied)",
                true,
            ),
            ("command-failed", "server exited unexpectedly", false),
            ("command-failed", "lost server", false),
            (
                "command-failed",
                "duplicate session: as-x\nlost server",
                false,
            ),
            ("command-failed", "warning: duplicate session: x", false),
            ("command-timeout", "duplicate session: as-x", false),
        ] {
            let error = CliError::runtime(code, format!("tmux new-session failed: {text}"), None);
            assert_eq!(created_nothing(&error), expected, "{code} {text}");
        }
        let bare = CliError::runtime(
            "command-failed",
            "tmux new-session failed with status exit status: 1",
            None,
        );
        assert_eq!(created_nothing(&bare), false);
    }
}
