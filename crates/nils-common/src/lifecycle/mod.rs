//! Pure lifecycle decisions shared by session and forge adapters.
//!
//! Adapters authenticate actors, select authoritative facts and policy for the
//! target, and enforce conditional writes. A candidate digest grants no rights.
//! Times are Unix seconds. Strings are opaque identifiers or codes only.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
mod evaluate;
mod handoff;
pub use evaluate::{DecisionAction, decide};
pub use handoff::{HandoffAction, HandoffIdentity, HandoffOperation};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub machine: String,
    pub session_id: String,
    pub created_at: i64,
    pub incarnation: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Revision(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Mode {
    Manual,
    Automatic,
    Forced,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Intent<I = Identity, A = Action> {
    pub request_id: String,
    pub action: A,
    pub mode: Mode,
    pub target: I,
    pub reason_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    Start {
        work_id: String,
    },
    Transfer {
        successor: Identity,
        work_id: String,
    },
    ClearParent,
    Close,
    Restart,
    Resume {
        conversation_id: String,
    },
    SwitchAccount {
        binding_id: String,
    },
    Reset,
    Compact,
    Send {
        message_id: String,
    },
    Wake {
        message_id: String,
    },
    Submit {
        event_id: String,
    },
    Assign {
        repository: String,
        number: u64,
        head: String,
        generation: u64,
        reviewer: Identity,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Step {
    Reserve,
    Launch,
    Reparent,
    Transfer,
    Freeze,
    Delete,
    Finalize,
    Restart,
    Resume,
    SelectAccount,
    Reset,
    Compact,
    Deliver,
    Wake,
    Submit,
    Assign,
    Surrender,
    Recover,
    RecordAcceptance,
    Notify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub enum Obligation {
    Child,
    Work,
    Review,
    Delivery,
    Job,
    Ownership,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub enum Field {
    Unread,
    LastProgress,
    Working,
    Uncommitted,
    Unpushed,
    OpenPullRequests,
    Outstanding(Obligation),
    Removed,
    Slots,
    BackgroundProcesses,
    InputLength,
    ShortQuota,
    WeeklyQuota,
    WeeklyPercent,
    ShortPercent,
    ConversationAvailable,
    AssignmentGeneration,
    ParentRevision,
    RouteRevision,
    LedgerRevision,
    MessagePersisted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Unit {
    Messages,
    UnixSeconds,
    Flag,
    Files,
    Commits,
    PullRequests,
    Count,
    Characters,
    Tokens,
    Percent,
    Generation,
    Revision,
}

impl Field {
    pub fn unit(self) -> Unit {
        match self {
            Self::Unread => Unit::Messages,
            Self::LastProgress => Unit::UnixSeconds,
            Self::Working
            | Self::Removed
            | Self::ConversationAvailable
            | Self::MessagePersisted => Unit::Flag,
            Self::Uncommitted => Unit::Files,
            Self::Unpushed => Unit::Commits,
            Self::OpenPullRequests => Unit::PullRequests,
            Self::Outstanding(_) | Self::Slots | Self::BackgroundProcesses => Unit::Count,
            Self::InputLength => Unit::Characters,
            Self::ShortQuota | Self::WeeklyQuota => Unit::Tokens,
            Self::ShortPercent | Self::WeeklyPercent => Unit::Percent,
            Self::AssignmentGeneration => Unit::Generation,
            Self::ParentRevision | Self::RouteRevision | Self::LedgerRevision => Unit::Revision,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Missing {
    Absent,
    Offline,
    RateLimited,
    Stale,
    Invalid,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub value: Option<i64>,
    pub missing: Option<Missing>,
    pub observed_at: i64,
    pub source: String,
    pub revision: Revision,
    pub retry_at: Option<i64>,
}

/// Samples must be collected for this action, including its resource keys.
pub struct Facts<I = Identity, A = Action> {
    pub action: A,
    pub target: I,
    pub samples: BTreeMap<(I, Field), Sample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Rule {
    AtMost(i64),
    AtLeast(i64),
    Equals(i64),
    IdleFor(u32),
}

#[derive(Clone, Debug, Serialize)]
pub struct Stage {
    pub step: Step,
    #[serde(serialize_with = "serialize_checks")]
    pub checks: BTreeMap<Field, Rule>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Exception<I = Identity, A = Action> {
    pub actor: I,
    pub intent: Intent<I, A>,
    pub step: Step,
    pub field: Field,
    pub reason_code: String,
    pub expires_at: i64,
    pub used: bool,
}

/// Trusted action plan. Each stage declares all evidence needed at its write boundary.
#[derive(Clone, Debug, Serialize)]
pub struct Policy<I = Identity, A = Action> {
    pub actor: I,
    pub intent: Intent<I, A>,
    pub revision: Revision,
    pub max_age_seconds: u32,
    pub steps: Vec<Stage>,
    pub exceptions: Vec<Exception<I, A>>,
}

/// A confirmed prefix comes only from authoritative readback, never write intent.
#[derive(Clone, Debug, Serialize)]
pub struct Receipt<I = Identity, A = Action> {
    pub actor: I,
    pub intent: Intent<I, A>,
    pub confirmed: Vec<Step>,
    pub uncertain: Option<Step>,
}

pub struct Prior<I = Identity, A = Action> {
    pub candidate: Option<String>,
    pub receipt: Option<Receipt<I, A>>,
}

impl<I, A> Default for Prior<I, A> {
    fn default() -> Self {
        Self {
            candidate: None,
            receipt: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Outcome {
    Eligible,
    Complete,
    Denied,
    EvidenceNeeded,
    Changed,
    Reconcile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Next {
    Execute(Step),
    Done,
    ResolveBlocker,
    RefreshEvidence,
    Recompute,
    ReadBack,
}

#[derive(Clone, Debug, Serialize)]
pub struct Evidence {
    pub field: Field,
    pub value: Option<i64>,
    pub unit: Unit,
    pub missing: Option<Missing>,
    pub source: Option<String>,
    pub revision: Option<Revision>,
    pub observed_at: Option<i64>,
    pub retry_at: Option<i64>,
    pub exempt: bool,
}

#[derive(Clone, Debug, Serialize)]
pub enum ReasonCode {
    Identity,
    RequestConflict,
    InvalidPlan,
    Uncertain,
    Missing,
    Blocked,
    CandidateChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Quantity(i64),
    Identity(Identity),
    Digest(String),
    Steps(Vec<Step>),
}

#[derive(Clone, Debug, Serialize)]
pub struct Reason {
    pub code: ReasonCode,
    pub field: Option<Field>,
    pub actual: Option<Value>,
    pub required: Option<Value>,
    pub unit: Option<Unit>,
    pub source: Option<String>,
    pub observed_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Versions {
    pub policy: Revision,
    pub sources: Vec<(Field, Revision)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision<I = Identity> {
    pub actor: I,
    pub target: I,
    pub decision_id: String,
    pub outcome: Outcome,
    pub step: Option<Step>,
    pub reasons: Vec<Reason>,
    pub evidence: Vec<Evidence>,
    pub expected_versions: Versions,
    pub next: Next,
    pub retry_at: Option<i64>,
}

fn serialize_checks<S: serde::Serializer>(
    checks: &BTreeMap<Field, Rule>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(checks.iter())
}
