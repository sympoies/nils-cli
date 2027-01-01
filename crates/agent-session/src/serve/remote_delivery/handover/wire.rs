//! The relay binds the receiver, origin and exact internal POST bytes.
use super::*;
use crate::coordination::handover::{
    Identity,
    participant::{Child, Operation, Row},
};
use crate::serve::strict_json::Unique;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;

pub(super) const CLIENT: usize = 64 * 1024;
pub(super) const INTERNAL: usize = 256 * 1024;
pub(super) const RESPONSE: usize = 1024 * 1024;
pub(super) const CALLER: usize = 2048;
pub(super) const BINDING: usize = 8192;
pub(super) const HEADER: &str = "x-agent-session-handover-binding";
pub(super) const CALLER_HEADER: &str = "x-agent-session-handover-caller";
pub(super) const RELAY: &str = "x-agent-session-relay-token";

pub(super) fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| {
        id.get_version_num() == 7
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == value
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub caller: Identity,
    pub owner: String,
    pub machine: String,
    pub op: String,
    pub body_sha256: String,
    pub nonce: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl Binding {
    pub fn decode(
        encoded: &str,
        receiver: &Receiver,
        route: &str,
        bytes: &[u8],
    ) -> Result<Self, Failure> {
        if encoded.len() > BINDING {
            return Err(Failure::invalid(431));
        }
        let data = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| Failure::owner())?;
        let Unique(value) = serde_json::from_slice(&data).map_err(|_| Failure::owner())?;
        if !value.is_object() || !value["caller"].is_object() {
            return Err(Failure::owner());
        }
        let b: Self = serde_json::from_value(value).map_err(|_| Failure::owner())?;
        if b.owner != receiver.owner
            || b.owner.trim().is_empty()
            || b.machine != receiver.machine
            || b.op != route
            || b.body_sha256 != crate::coordination::digest_bytes(bytes)
            || !uuid(&b.nonce)
            || !b.caller.valid()
            || !b.fresh()
        {
            return Err(Failure::owner());
        }
        Ok(b)
    }
    pub fn fresh(&self) -> bool {
        let now = crate::coordination::now_epoch();
        self.issued_at <= now
            && self.expires_at > now
            && self.expires_at.saturating_sub(self.issued_at) <= 15
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Client {
    schema_version: String,
    handover_id: String,
    request_id: String,
    direction: String,
    source: Identity,
    destination: Identity,
    apply: Option<bool>,
    #[serde(rename = "final")]
    final_pass: Option<bool>,
    child: Option<Identity>,
    runtime_generation: Option<u64>,
    if_revision: Option<u64>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Step {
    Observe,
    Prepare,
    Commit,
    Abort,
    Inspect,
}
impl Step {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Prepare => "prepare",
            Self::Commit => "commit",
            Self::Abort => "abort",
            Self::Inspect => "inspect",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Internal {
    request: Value,
    step: Step,
    effect_id: String,
    predecessor_base: Option<Identity>,
    successor_base: Option<Identity>,
    source_message_id: Option<String>,
    source_revision: Option<u64>,
    scan: Option<bool>,
}

pub(super) struct Request {
    pub op: Operation,
    pub step: Step,
    pub scan: bool,
    pub apply: bool,
    pub predecessor_base: Option<Identity>,
    pub successor_base: Option<Identity>,
}

fn invalid() -> Failure {
    Failure::invalid(400)
}

fn object(bytes: &[u8]) -> Result<Value, Failure> {
    let Unique(data) = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if data.as_object().is_none_or(|o| {
        o.values().any(Value::is_null)
            || [
                "source",
                "destination",
                "child",
                "predecessor_base",
                "successor_base",
            ]
            .iter()
            .any(|key| o.get(*key).is_some_and(|v| !v.is_object()))
    }) {
        return Err(invalid());
    }
    Ok(data)
}

pub(super) fn client(
    bytes: &[u8],
    route: &str,
    caller: &Identity,
    owner: &str,
) -> Result<(Operation, bool), Failure> {
    if bytes.len() > CLIENT {
        return Err(Failure::invalid(413));
    }
    let value = object(bytes)?;
    let digest =
        crate::coordination::digest_bytes(&serde_json::to_vec(&value).map_err(|_| invalid())?);
    let c: Client = serde_json::from_value(value).map_err(|_| invalid())?;
    if c.schema_version != "agent-session.domain-handover.v1"
        || !uuid(&c.handover_id)
        || !uuid(&c.request_id)
        || !c.source.valid()
        || !c.destination.valid()
        || c.source.machine == c.destination.machine
            && c.source.session_id == c.destination.session_id
    {
        return Err(invalid());
    }
    if c.direction == "rollback" && c.final_pass == Some(true) {
        return Err(invalid());
    }
    if c.direction == "rollback" {
        return Err(Failure::new(503, "handover-rollback-unavailable"));
    }
    if c.direction != "forward" {
        return Err(invalid());
    }
    let child = match (
        route,
        c.apply,
        c.final_pass,
        c.child,
        c.runtime_generation,
        c.if_revision,
    ) {
        ("parent", None, None, Some(identity), Some(g), Some(n)) if g > 0 && identity.valid() => {
            Some(Child {
                identity,
                runtime_generation: g,
                if_revision: n,
            })
        }
        ("transfer", Some(_), Some(_), None, None, None) => None,
        _ => return Err(invalid()),
    };
    Ok((
        Operation {
            caller: caller.clone(),
            owner: owner.into(),
            handover_id: c.handover_id,
            request_id: c.request_id,
            source: c.source,
            destination: c.destination,
            digest,
            child,
            effect_id: String::new(),
            row: None,
        },
        c.apply.unwrap_or(true),
    ))
}

pub(super) fn internal(bytes: &[u8], binding: &Binding) -> Result<Request, Failure> {
    let body: Internal = serde_json::from_value(object(bytes)?).map_err(|_| invalid())?;
    let (mut op, apply) = client(
        &serde_json::to_vec(&body.request).map_err(|_| invalid())?,
        &binding.op,
        &binding.caller,
        &binding.owner,
    )?;
    if !uuid(&body.effect_id) {
        return Err(invalid());
    }
    op.effect_id = body.effect_id;
    let local_source = op.source.machine == binding.machine;
    let local_destination = op.destination.machine == binding.machine;
    let checking = matches!(body.step, Step::Observe | Step::Prepare);
    let scan = body.scan.unwrap_or(false);
    if (checking && local_source) != body.predecessor_base.is_some()
        || (checking && local_destination) != body.successor_base.is_some()
        || !apply && !matches!(body.step, Step::Observe)
        || body.scan.is_some()
            && (!scan || op.child.is_some() || !matches!(body.step, Step::Observe))
    {
        return Err(invalid());
    }
    match (body.source_message_id, body.source_revision) {
        (None, None) => {}
        (Some(source_message_id), Some(source_revision))
            if local_source
                && matches!(body.step, Step::Prepare)
                && op.child.is_none()
                && uuid::Uuid::parse_str(&source_message_id)
                    .is_ok_and(|id| id.to_string() == source_message_id) =>
        {
            op.row = Some(Row {
                source_message_id,
                source_revision,
            });
        }
        _ => return Err(invalid()),
    }
    if !scan && !op.owns(&binding.machine) {
        return Err(Failure::owner());
    }
    Ok(Request {
        op,
        step: body.step,
        scan,
        apply,
        predecessor_base: body.predecessor_base,
        successor_base: body.successor_base,
    })
}
