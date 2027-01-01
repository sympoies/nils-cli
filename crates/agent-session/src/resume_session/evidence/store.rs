//! The private evidence file beside `session.json`. Session deletion removes
//! it with the directory.
use super::*;

const FILE: &str = "resume-evidence.json";
pub(super) const SCHEMA: &str = "agent-session.resume-evidence.v1";
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_SETTLED: usize = 32;

#[cfg(test)]
thread_local! {
    static FAIL_SAVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Fail the nth save from now, as a full disk would.
#[cfg(test)]
pub(in crate::resume_session) fn fail_save_on_nth_call(call: usize) {
    FAIL_SAVE.set(call);
}

fn path(state_dir: &Path, session_id: &str) -> PathBuf {
    state_dir.join("sessions").join(session_id).join(FILE)
}

pub(super) fn missing(state_dir: &Path, session_id: &str) -> bool {
    fs::symlink_metadata(path(state_dir, session_id))
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// Only a missing file means there is no saved evidence.
pub(super) fn load(state_dir: &Path, session_id: &str) -> io::Result<Option<Ledger>> {
    let bytes = match coordination::read_private_file(&path(state_dir, session_id), MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let ledger: Ledger = serde_json::from_slice(&bytes)?;
    if ledger.schema_version != SCHEMA {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(ledger))
}

pub(super) fn save(state_dir: &Path, ledger: &mut Ledger) -> io::Result<()> {
    #[cfg(test)]
    match FAIL_SAVE.get() {
        0 => {}
        1 => {
            FAIL_SAVE.set(0);
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        calls => FAIL_SAVE.set(calls - 1),
    }
    while settled(ledger) > MAX_SETTLED && drop_oldest_settled(ledger) {}
    let mut bytes = serde_json::to_vec(ledger)?;
    while bytes.len() as u64 > MAX_BYTES {
        if !drop_oldest_settled(ledger) {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        bytes = serde_json::to_vec(ledger)?;
    }
    write_atomic(
        &path(state_dir, &ledger.session_id),
        &bytes,
        SECRET_FILE_MODE,
    )
    .map_err(io::Error::other)
}

fn settled(ledger: &Ledger) -> usize {
    ledger.attempts.len() - ledger.pending()
}

/// A pending attempt reads its result from the one after it, so that one
/// stays. Attempts that belong to a handover stay too.
fn drop_oldest_settled(ledger: &mut Ledger) -> bool {
    let removable = (0..ledger.attempts.len().saturating_sub(1)).find(|index| {
        let attempt = &ledger.attempts[*index];
        attempt.settlement.is_some()
            && attempt.handover_id.is_none()
            && index
                .checked_sub(1)
                .is_none_or(|before| ledger.attempts[before].settlement.is_some())
    });
    removable
        .map(|index| ledger.attempts.remove(index))
        .is_some()
}

/// A failed read cannot prove removal. Check the directory entry itself.
pub(super) fn invalidate(state_dir: &Path, session_id: &str) -> Result<(), CliError> {
    if let Err(error) = fs::remove_file(path(state_dir, session_id))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(unavailable(session_id));
    }
    if !missing(state_dir, session_id) {
        return Err(unavailable(session_id));
    }
    Ok(())
}
