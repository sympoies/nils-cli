//! Read-only previews. No runtime context, authenticated grants or writer receipts.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use nils_common::cli_contract::OutputFormat;
use nils_common::lifecycle::*;
use serde::Deserialize;
use serde_json::{Value as Json, json, value::RawValue};

pub(crate) const COMMAND: &str = "lifecycle-decide";
const MAX_BYTES: u64 = 1_048_576;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Read agent-session.lifecycle-decide.v1 from stdin (1–256 items, at most 1 MiB).
    #[arg(long, required = true)]
    batch_stdin: bool,
    /// Return correlated decisions and item errors. Each input requires as_of in Unix seconds.
    #[arg(long, value_parser = ["json"])]
    format: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    schema_version: String,
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    correlation_id: String,
    // Decode separately so malformed inputs cannot discard unrelated results.
    input: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    as_of: i64,
    actor: Identity,
    intent: Intent,
    policy: PreviewPolicy,
    facts: Observations,
    candidate: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewPolicy {
    revision: Revision,
    max_age_seconds: u32,
    idle_seconds: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observations {
    action: Action,
    target: Identity,
    samples: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    identity: Identity,
    field: Field,
    unit: Unit,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    value: Option<i64>,
    missing: Option<Missing>,
    observed_at: i64,
    source: String,
    revision: Revision,
    retry_at: Option<i64>,
}

fn identifier(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

fn identity(id: &Identity) -> bool {
    identifier(&id.machine) && identifier(&id.session_id) && identifier(&id.incarnation)
}

fn valid_action(action: &Action) -> bool {
    match action {
        Action::Start { work_id } => identifier(work_id),
        Action::Transfer { successor, work_id } => identity(successor) && identifier(work_id),
        Action::Resume { conversation_id } => identifier(conversation_id),
        Action::SwitchAccount { binding_id } => identifier(binding_id),
        Action::Send { message_id } | Action::Wake { message_id } => identifier(message_id),
        Action::Submit { event_id } => identifier(event_id),
        Action::Assign {
            repository,
            number,
            head,
            reviewer,
            ..
        } => {
            repository.split('/').all(identifier)
                && *number > 0
                && identifier(head)
                && identity(reviewer)
        }
        Action::Close | Action::Restart | Action::Reset | Action::Compact => true,
    }
}

// The required fields belong to the versioned operation, never to the sample set.
// Evaluate only the first boundary. Advancing a plan requires writer readback.
fn stage(intent: &Intent, policy: &PreviewPolicy) -> Option<Stage> {
    use Field::*;
    use Obligation::*;
    use Rule::*;

    let mut checks = BTreeMap::new();
    let idle = matches!(intent.action, Action::Close) && intent.mode != Mode::Manual;
    if policy.revision != Revision(1) || idle != policy.idle_seconds.is_some() {
        return None;
    }
    if let Some(seconds) = policy.idle_seconds {
        checks.insert(LastProgress, IdleFor(seconds));
    }
    let step = match &intent.action {
        Action::Close => {
            for field in [
                Unread,
                Working,
                Uncommitted,
                Unpushed,
                OpenPullRequests,
                Outstanding(Child),
                Outstanding(Work),
                Outstanding(Review),
                Outstanding(Delivery),
                Outstanding(Job),
                Outstanding(Ownership),
            ] {
                checks.insert(field, Equals(0));
            }
            Step::Freeze
        }
        Action::Start { .. } => {
            checks.extend([(Slots, AtLeast(1)), (Outstanding(Work), Equals(0))]);
            Step::Reserve
        }
        Action::Transfer { .. } => {
            checks.extend([
                (ParentRevision, AtLeast(0)),
                (RouteRevision, AtLeast(0)),
                (Outstanding(Job), Equals(0)),
            ]);
            Step::Reparent
        }
        Action::Restart => {
            checks.extend([
                (Working, Equals(0)),
                (Outstanding(Job), Equals(0)),
                (ConversationAvailable, Equals(1)),
            ]);
            Step::Restart
        }
        Action::Resume { .. } | Action::SwitchAccount { .. } | Action::Reset | Action::Compact => {
            checks.extend([
                (Working, Equals(0)),
                (Outstanding(Job), Equals(0)),
                (ConversationAvailable, Equals(1)),
                (ShortQuota, AtLeast(1)),
                (WeeklyQuota, AtLeast(1)),
            ]);
            match intent.action {
                Action::Resume { .. } => Step::Resume,
                Action::SwitchAccount { .. } => Step::SelectAccount,
                Action::Reset => {
                    checks.extend([(Unread, Equals(0)), (Outstanding(Work), Equals(0))]);
                    Step::Reset
                }
                _ => Step::Compact,
            }
        }
        Action::Send { .. } => {
            checks.extend([(RouteRevision, AtLeast(0)), (MessagePersisted, Equals(0))]);
            Step::Deliver
        }
        Action::Wake { .. } => {
            checks.extend([
                (MessagePersisted, Equals(1)),
                (Unread, AtLeast(1)),
                (Working, Equals(0)),
            ]);
            Step::Wake
        }
        Action::Submit { .. } => {
            checks.extend([(InputLength, Equals(0)), (Working, Equals(0))]);
            Step::Submit
        }
        Action::Assign { generation, .. } => {
            checks.extend([
                (AssignmentGeneration, Equals((*generation).try_into().ok()?)),
                (LedgerRevision, AtLeast(0)),
            ]);
            Step::Assign
        }
    };
    Some(Stage { step, checks })
}

fn evaluate(input: &RawValue) -> Result<Decision, &'static str> {
    let Input {
        as_of,
        actor,
        intent,
        facts,
        policy,
        candidate,
    } = serde_json::from_str(input.get()).map_err(|_| "invalid-input")?;
    if !identity(&actor)
        || !identity(&intent.target)
        || !identity(&facts.target)
        || !identifier(&intent.request_id)
        || !identifier(&intent.reason_code)
        || !valid_action(&intent.action)
        || !valid_action(&facts.action)
        || candidate.as_ref().is_some_and(|id| {
            id.len() != 43
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
    {
        return Err("invalid-input");
    }
    let step = stage(&intent, &policy).ok_or("invalid-policy")?;
    let mut samples = BTreeMap::new();
    for row in facts.samples {
        if !identity(&row.identity)
            || !identifier(&row.source)
            || row.unit != row.field.unit()
            || row.value.is_some() == row.missing.is_some()
        {
            return Err("invalid-sample");
        }
        let sample = Sample {
            value: row.value,
            missing: row.missing,
            observed_at: row.observed_at,
            source: row.source,
            revision: row.revision,
            retry_at: row.retry_at,
        };
        if samples.insert((row.identity, row.field), sample).is_some() {
            return Err("duplicate-sample");
        }
    }
    let facts = Facts {
        action: facts.action,
        target: facts.target,
        samples,
    };
    let policy = Policy {
        actor: actor.clone(),
        intent: intent.clone(),
        revision: policy.revision,
        max_age_seconds: policy.max_age_seconds,
        steps: vec![step],
        exceptions: vec![],
    };
    let prior = Prior {
        candidate,
        receipt: None,
    };
    Ok(decide(&intent, &actor, &facts, &policy, &prior, as_of))
}

fn read_batch() -> Option<Batch> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let batch: Batch = serde_json::from_slice(&bytes).ok()?;
    let mut ids = BTreeSet::new();
    if batch.schema_version != "agent-session.lifecycle-decide.v1"
        || !(1..=256).contains(&batch.items.len())
        || batch
            .items
            .iter()
            .any(|item| !identifier(&item.correlation_id) || !ids.insert(&item.correlation_id))
    {
        return None;
    }
    Some(batch)
}

pub(crate) fn run() -> i32 {
    let Some(batch) = read_batch() else {
        return crate::render_error(
            COMMAND,
            OutputFormat::Json,
            crate::CliError::usage(
                "invalid-lifecycle-batch",
                "Expected agent-session.lifecycle-decide.v1 with 1–256 unique items within 1 MiB",
                None,
            ),
        );
    };
    let results: Vec<Json> = batch
        .items
        .into_iter()
        .map(|item| {
            let id = item.correlation_id;
            match evaluate(&item.input) {
                Ok(decision) => json!({"correlation_id": id, "decision": decision}),
                Err(code) => json!({"correlation_id": id, "error": {"code": code}}),
            }
        })
        .collect();
    crate::print_json(&crate::Envelope::success(
        crate::schema_version_for(crate::SCHEMA, COMMAND, 1),
        json!({"results": results}),
    ))
}
