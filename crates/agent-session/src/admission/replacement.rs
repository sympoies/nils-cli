//! The admission lock protects one replaceable claim per state root.
//! The claim is evidence of a pair, never evidence of liveness.
use super::*;
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};

const CLAIM: &str = "coordination/session-replacement.json";
const MAX_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    old: Slot,
    candidate: Slot,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Slot {
    id: String,
    directory: (u64, u64),
    launch: Option<String>,
}

impl Slot {
    pub(super) fn observe(
        entry: &fs::DirEntry,
        id: &str,
        record: Option<&SessionRecord>,
    ) -> Result<Self, CliError> {
        let metadata = entry.metadata().map_err(|_| state_error())?;
        Ok(Self {
            id: id.to_owned(),
            directory: (metadata.dev(), metadata.ino()),
            launch: record.map(|record| {
                record.runtime.as_ref().map_or_else(
                    || record.created_at.clone(),
                    |runtime| runtime.launch_id.clone(),
                )
            }),
        })
    }

    // A busy directory can be observed before its first record. Once both
    // observations have a launch identity, a resumed runtime is a new slot.
    fn occupied(&self, slots: &[Self]) -> bool {
        slots.iter().any(|slot| {
            self.id == slot.id
                && self.directory == slot.directory
                && (self.launch.is_none() || slot.launch.is_none() || self.launch == slot.launch)
        })
    }

    pub(super) fn publish(
        self,
        context: &CliContext,
        id: &str,
        launch: &str,
        storage: &PrivateSessionDirGuard,
    ) -> Result<(), CliError> {
        let metadata = storage
            .session_directory
            .metadata()
            .map_err(|_| state_error())?;
        let candidate = Self {
            id: id.to_owned(),
            directory: (metadata.dev(), metadata.ino()),
            launch: Some(launch.to_owned()),
        };
        let bytes = serde_json::to_vec(&Claim {
            old: self,
            candidate,
        })
        .map_err(|_| state_error())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(state_error());
        }
        write_atomic(&context.state_dir.join(CLAIM), &bytes, SECRET_FILE_MODE)
            .map_err(|_| state_error())
    }
}

/// Only an otherwise eligible create at the limit needs to consult the
/// claim. A missing participant (including a dead creator with no record)
/// makes it stale. The next grant atomically supersedes it without a sweep.
pub(super) fn eligible(
    context: &CliContext,
    id: &str,
    slots: Vec<Slot>,
) -> Result<Option<Slot>, CliError> {
    let Some(index) = slots.iter().position(|slot| slot.id == id) else {
        return Ok(None);
    };
    match coordination::read_private_file(&context.state_dir.join(CLAIM), MAX_BYTES) {
        Ok(bytes) => {
            let claim: Claim = serde_json::from_slice(&bytes).map_err(|_| state_error())?;
            if claim.candidate.launch.is_none()
                || claim.old.id == claim.candidate.id
                || validate_id(&claim.old.id).is_err()
                || validate_id(&claim.candidate.id).is_err()
            {
                return Err(state_error());
            }
            if claim.old.occupied(&slots) && claim.candidate.occupied(&slots) {
                return Ok(None);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(state_error()),
    }
    Ok(slots.into_iter().nth(index))
}
