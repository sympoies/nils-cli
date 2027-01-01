//! What the bridge proved about one claimed prompt, kept after the sender
//! stopped waiting.
//!
//! The durable claim of the attempt holds a fresh random token next to the
//! identity of its session, launch and conversation. The token travels with
//! the prompt in the same request. The bridge alone writes the file it names:
//! once before the prompt, and once more with the first conclusive evidence.
//! It names the launch and the conversation that the bridge served, so a
//! reader never relies on the token alone. It holds no text or key.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::turn::SendRefusal;
use crate::send_guard::key;
use crate::{CliContext, CliError, SessionRecord, session_dir};

/// A bridge that stays up across an upgrade rejects unknown request fields,
/// so each launch publishes that it accepts a token.
pub(crate) const CAPABILITY: &str = "agy_delivery_v1";
const SCHEMA: &str = "agent-session.send-delivery.v1";
const LIMIT: u64 = 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Proof {
    /// The prompt may have been written. Nothing else is known.
    Bound,
    ProviderWork,
    /// The matching terminal response arrived without provider work.
    NoProviderWork,
    /// Like `NoProviderWork`, after only a quota error.
    QuotaExhausted {
        /// Epoch seconds, when agy names a reset.
        resets_at: Option<i64>,
    },
}

impl Proof {
    pub(super) fn without_work(refusal: SendRefusal) -> Option<Self> {
        match refusal {
            SendRefusal::NoProviderWork => Some(Self::NoProviderWork),
            SendRefusal::QuotaExhausted { resets_at } => Some(Self::QuotaExhausted { resets_at }),
            _ => None,
        }
    }

    /// Why the turn of the prompt ended without provider work.
    pub(crate) fn code(self) -> Option<&'static str> {
        match self {
            Self::Bound | Self::ProviderWork => None,
            Self::NoProviderWork => Some(crate::agy::runtime::BRIDGE.no_work),
            Self::QuotaExhausted { .. } => Some(crate::agy::QUOTA_EXHAUSTED),
        }
    }

    pub(crate) fn resets_at(self) -> Option<String> {
        match self {
            Self::QuotaExhausted { resets_at } => resets_at.and_then(crate::agy::epoch_text),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema_version: String,
    launch_id: String,
    conversation_id: String,
    proof: Proof,
}

/// Whether the bridge of this launch keeps proof for a token.
pub(crate) fn supported(record: &SessionRecord) -> bool {
    super::for_record(record).is_some()
        && super::control::Binding::from_record(record).is_ok_and(|binding| {
            crate::runtime_extra_string(record, CAPABILITY) == Some(binding.launch_id.as_str())
        })
}

pub(crate) fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The token arrives over the control socket. Only the exact form of
/// [`new_token`] can name a file.
fn path(context: &CliContext, id: &str, token: &str) -> Option<PathBuf> {
    uuid::Uuid::parse_str(token)
        .is_ok_and(|parsed| parsed.simple().to_string() == token)
        .then(|| session_dir(context, id).join(format!("send-delivery-{token}.json")))
}

/// The proof for `token`, which the caller read from a claim that matches the
/// identity of `record`. The bridge must have served the same launch and
/// conversation. Missing, damaged or conflicting evidence proves nothing.
pub(crate) fn read(context: &CliContext, record: &SessionRecord, token: &str) -> Option<Proof> {
    let bytes = key::read_private(&path(context, &record.id, token)?, LIMIT)?;
    let stored: Stored = serde_json::from_slice(&bytes).ok()?;
    (stored.schema_version == SCHEMA
        && stored.launch_id == record.runtime.as_ref()?.launch_id
        && stored.conversation_id == record.provider_resume.as_ref()?.session_id)
        .then_some(stored.proof)
}

/// A prompt whose sender asked for durable proof, before the bridge writes it.
pub(crate) struct Delivery {
    path: PathBuf,
    launch: String,
    conversation: String,
}

impl Delivery {
    pub(crate) fn new(
        context: &CliContext,
        id: &str,
        token: &str,
        launch: &str,
        conversation: &str,
    ) -> Option<Self> {
        Some(Self {
            path: path(context, id, token)?,
            launch: launch.to_owned(),
            conversation: conversation.to_owned(),
        })
    }

    /// Consume the token before the prompt is written. A refusal wrote no
    /// prompt. A clear that ran after the control check replaced the
    /// conversation that the sender named.
    pub(crate) fn bind(self, conversation: &str) -> Result<Writer, SendRefusal> {
        if self.conversation != conversation {
            return Err(SendRefusal::TargetChanged);
        }
        let writer = Writer {
            path: self.path,
            stored: Stored {
                schema_version: SCHEMA.into(),
                launch_id: self.launch,
                conversation_id: self.conversation,
                proof: Proof::Bound,
            },
        };
        writer.create().map_err(|_| SendRefusal::Unavailable)?;
        Ok(writer)
    }
}

/// Seals the proof of the active prompt. Sealing consumes the writer, so the
/// first conclusive evidence is final.
pub(crate) struct Writer {
    path: PathBuf,
    stored: Stored,
}

impl Writer {
    fn encode(&self) -> Result<Vec<u8>, CliError> {
        serde_json::to_vec(&self.stored).map_err(|error| key::persistence_error(error.into()))
    }

    fn create(&self) -> Result<(), CliError> {
        let bytes = self.encode()?;
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&self.path)
            .and_then(|mut file| {
                file.write_all(&bytes)?;
                file.sync_all()
            })
            .map_err(key::persistence_error)?;
        key::sync_parent(&self.path)
    }

    /// A proof that cannot be stored leaves the attempt unresolved.
    pub(super) fn seal(mut self, proof: Proof) {
        self.stored.proof = proof;
        let _ = self
            .encode()
            .and_then(|bytes| crate::write_private_file(&self.path, &bytes))
            .and_then(|()| key::sync_parent(&self.path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const LAUNCH: &str = "fixture-launch";
    const SERVED: &str = "served";

    fn fixture() -> (
        nils_test_support::tempdir::ScopedTempDir,
        CliContext,
        SessionRecord,
    ) {
        let root = nils_test_support::tempdir::ScopedTempDir::new();
        let context = CliContext {
            state_dir: root.path().join("state"),
            host: None,
        };
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version": "agent-session.session.v1", "id": "fixture",
            "agent": "agy", "mode": "interactive", "cwd": "/workspace",
            "tmux_session": "fixture", "created_at": "2000-01-01T00:00:00Z",
            "updated_at": "2000-01-01T00:00:00Z",
            "runtime": {"kind": "tmux", "tmux_session": "fixture", "generation": 1,
                "launch_id": LAUNCH, "started_at": "2000-01-01T00:00:00Z"},
            "provider_resume": {"provider": "agy", "session_id": SERVED,
                "capture_method": "agy-acp-session-new", "resume_args": [],
                "captured_at": "2000-01-01T00:00:00Z"}
        }))
        .unwrap();
        fs::create_dir_all(session_dir(&context, &record.id)).unwrap();
        (root, context, record)
    }

    fn delivery(context: &CliContext, token: &str) -> Option<Delivery> {
        Delivery::new(context, "fixture", token, LAUNCH, SERVED)
    }

    #[test]
    fn a_token_is_used_once_and_keeps_its_proof() {
        let (_root, context, record) = fixture();
        let token = new_token();
        assert_eq!(read(&context, &record, &token), None);
        let writer = delivery(&context, &token).unwrap().bind(SERVED).unwrap();
        assert_eq!(read(&context, &record, &token), Some(Proof::Bound));
        let again = delivery(&context, &token).unwrap().bind(SERVED);
        assert_eq!(again.err(), Some(SendRefusal::Unavailable));
        writer.seal(Proof::ProviderWork);
        assert_eq!(read(&context, &record, &token), Some(Proof::ProviderWork));
        let file = path(&context, &record.id, &token).unwrap();
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(read(&context, &record, &new_token()), None);
    }

    #[test]
    fn a_reader_requires_the_launch_and_the_conversation_of_the_bridge() {
        let (_root, context, record) = fixture();
        let token = new_token();
        let writer = delivery(&context, &token).unwrap().bind(SERVED).unwrap();
        writer.seal(Proof::ProviderWork);
        let mut launch = record.clone();
        launch.runtime.as_mut().unwrap().launch_id = "other".into();
        let mut conversation = record.clone();
        conversation.provider_resume.as_mut().unwrap().session_id = "other".into();
        for other in [launch, conversation] {
            assert_eq!(read(&context, &other, &token), None);
        }
    }

    #[test]
    fn a_replaced_conversation_or_a_malformed_token_binds_nothing() {
        let (_root, context, record) = fixture();
        let token = new_token();
        let cleared = delivery(&context, &token).unwrap().bind("cleared");
        assert_eq!(cleared.err(), Some(SendRefusal::TargetChanged));
        assert_eq!(read(&context, &record, &token), None);
        for token in [
            "",
            "../claim",
            "0123456789ABCDEF0123456789ABCDEF",
            "01234567-89ab-cdef-0123-456789abcdef",
        ] {
            assert!(delivery(&context, token).is_none(), "{token}");
        }
    }

    #[test]
    fn damaged_linked_or_unknown_evidence_proves_nothing() {
        let (root, context, record) = fixture();
        let token = new_token();
        let writer = delivery(&context, &token).unwrap().bind(SERVED).unwrap();
        writer.seal(Proof::ProviderWork);
        let file = path(&context, &record.id, &token).unwrap();
        let valid = fs::read_to_string(&file).unwrap();
        for damaged in [
            valid[..valid.len() / 2].to_owned(),
            valid.replace(SCHEMA, "agent-session.send-delivery.v9"),
            valid.replace("provider_work", "confirmed"),
            valid.clone() + &" ".repeat(LIMIT as usize),
        ] {
            fs::write(&file, damaged).unwrap();
            assert_eq!(read(&context, &record, &token), None);
        }
        let elsewhere = root.path().join("elsewhere");
        fs::write(&elsewhere, &valid).unwrap();
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(elsewhere, &file).unwrap();
        assert_eq!(read(&context, &record, &token), None);
    }
}
