//! Ledger participants are opaque session digests. Only the native writer can
//! authenticate the caller, the supervisor incarnation and retirement evidence.
use super::*;
use serde::ser::SerializeStruct;

fn digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HandoffIdentity(String);

impl HandoffIdentity {
    pub fn new(value: &str) -> Option<Self> {
        digest(value).then(|| Self(value.into()))
    }
}

impl Serialize for HandoffIdentity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut id = serializer.serialize_struct("HandoffIdentity", 5)?;
        id.serialize_field("session_digest", &self.0)?;
        id.serialize_field("machine", &None::<String>)?;
        id.serialize_field("machine_missing", &Missing::Absent)?;
        id.serialize_field("incarnation", &None::<String>)?;
        id.serialize_field("incarnation_missing", &Missing::Absent)?;
        id.end()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum HandoffOperation {
    Assign,
    Surrender,
    Recover,
}

impl HandoffOperation {
    pub fn step(self) -> Step {
        match self {
            Self::Assign => Step::Assign,
            Self::Surrender => Step::Surrender,
            Self::Recover => Step::Recover,
        }
    }
}

/// The intent's request_id is the digest of the entire proposed ledger record,
/// including base scope, author, policy, reason and any retirement attestation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HandoffAction {
    pub operation: HandoffOperation,
    pub repository: String,
    pub number: u64,
    pub head: String,
    pub predecessor: Option<String>,
    pub coordinator: HandoffIdentity,
    pub reviewer: HandoffIdentity,
}

impl DecisionAction<HandoffIdentity> for HandoffAction {
    fn valid(
        &self,
        actor: &HandoffIdentity,
        target: &HandoffIdentity,
        policy: &Policy<HandoffIdentity, Self>,
    ) -> bool {
        let [stage] = policy.steps.as_slice() else {
            return false;
        };
        let owner = match self.operation {
            HandoffOperation::Surrender => &self.reviewer,
            HandoffOperation::Assign | HandoffOperation::Recover => &self.coordinator,
        };
        actor == owner
            && target == &self.reviewer
            && self.coordinator != self.reviewer
            && !self.repository.is_empty()
            && self.number > 0
            && self.head.len() == 40
            && self.head.bytes().all(|c| c.is_ascii_hexdigit())
            && self.predecessor.as_deref().is_none_or(digest)
            && digest(&policy.intent.request_id)
            && stage.step == self.operation.step()
            && policy.exceptions.is_empty()
            && [Field::AssignmentGeneration, Field::LedgerRevision]
                .iter()
                .all(|f| matches!(stage.checks.get(f), Some(Rule::Equals(n)) if *n >= 0))
    }

    fn identity(id: &HandoffIdentity) -> Value {
        Value::Digest(id.0.clone())
    }
}
