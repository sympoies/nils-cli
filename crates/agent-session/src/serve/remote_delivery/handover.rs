//! Private participant ingress. The release router never installs this
//! router. Activation must first supply a verified installation and owner.
use crate::coordination::{
    self,
    handover::{
        Identity,
        participant::{Observation, Operation, Participant, State as Decision},
    },
    remote::Config,
};
use crate::{CliContext, CliError};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
mod wire;
use wire::{Binding, Step};
mod audit;
mod origin;
mod scan;

#[derive(PartialEq)]
struct Snapshot {
    observation: Observation,
    selectable: BTreeMap<String, u64>,
}

struct Receiver {
    context: CliContext,
    tmux: PathBuf,
    machine: String,
    owner: String,
    bearer: String,
    relay: Option<Config>,
    observed: Mutex<BTreeMap<String, (Instant, Snapshot)>>,
    origins: Mutex<BTreeMap<uuid::Uuid, Origin>>,
}

struct Origin {
    digest: String,
    caller: Identity,
    deadline: Instant,
    credential_digest: String,
}

#[derive(Debug)]
struct Failure {
    status: u16,
    code: &'static str,
    message: &'static str,
    cause: Option<&'static str>,
    revision: Option<u64>,
    audited: bool,
    unpublished: bool,
}

impl Failure {
    fn new(status: u16, code: &'static str) -> Self {
        Self {
            status,
            code,
            message: "Handover request refused",
            cause: None,
            revision: None,
            audited: false,
            unpublished: false,
        }
    }
    fn invalid(status: u16) -> Self {
        Self::new(status, "handover-invalid")
    }
    fn owner() -> Self {
        Self::new(403, "handover-owner-mismatch")
    }
    fn unauthorized() -> Self {
        Self::new(401, "coordination-unauthorized")
    }
    fn unavailable() -> Self {
        Self::new(503, "handover-evidence-unavailable")
    }
    fn evidence(cause: &'static str) -> Self {
        Self {
            cause: Some(cause),
            ..Self::unavailable()
        }
    }
    fn value(&self, machine: &str) -> Value {
        let details = self.cause.map_or_else(
            || {
                self.revision
                    .map_or_else(|| json!({}), |n| json!({"current_revision":n}))
            },
            |cause| json!({"machine":machine,"cause":cause}),
        );
        json!({"ok":false,"error":{"code":self.code,"message":self.message,"details":details}})
    }
    fn local(error: CliError, op: &Operation, machine: &str) -> Self {
        let (status, code) = match error.code() {
            "coordination-unauthorized" => return Self::unauthorized(),
            "coordination-lock-timeout" => (503, "coordination-lock-timeout"),
            "session-record-lock-timeout" => (503, "session-record-lock-timeout"),
            "handover-owner-mismatch" => return Self::owner(),
            "coordination-unavailable" => (503, "coordination-unavailable"),
            "handover-role-invalid" => (403, "handover-role-invalid"),
            "lineage-set-parent-forbidden" => (403, "lineage-set-parent-forbidden"),
            "role-requires-root" => (400, "role-requires-root"),
            "session-incarnation-conflict" => (409, "session-incarnation-conflict"),
            "session-state-mismatch" => (409, "session-state-mismatch"),
            "session-status-unknown" => (503, "session-status-unknown"),
            "session-termination-in-progress" => (409, "session-termination-in-progress"),
            "handover-binding-conflict" => (409, "handover-binding-conflict"),
            "handover-order-invalid" => (409, "handover-order-invalid"),
            "handover-reconcile-required" => (409, "handover-reconcile-required"),
            "lineage-revision-conflict" => {
                return Self {
                    revision: error.details().and_then(|v| v["current_revision"].as_u64()),
                    ..Self::new(409, "lineage-revision-conflict")
                };
            }
            "handover-evidence-unavailable"
                if error
                    .details()
                    .is_some_and(|v| v["cause"] == "limit-exceeded") =>
            {
                return Self::evidence("limit-exceeded");
            }
            "lifecycle-changed" => (409, "lifecycle-changed"),
            "handover-evidence-unavailable"
                if error
                    .details()
                    .is_some_and(|d| d["cause"] == "endpoint-unsettled") =>
            {
                let mut failure = Self::evidence("endpoint-unsettled");
                let p = "Resolve any pending resume. Resume the predecessor successfully and stop it again.";
                let s = "Resolve any pending resume and verify the successor is running with a matching ready broker.";
                if op.source.machine == machine && error.message() == p {
                    failure.message = p;
                }
                if op.destination.machine == machine && error.message() == s {
                    failure.message = s;
                }
                return failure;
            }
            "handover-evidence-unavailable"
                if error.message()
                    == "Launch evidence is missing. Both sessions remain locked. Nothing was deleted. Manual reactivation is unavailable." =>
            {
                return Self {
                    message: "Launch evidence is missing. Both sessions remain locked. Nothing was deleted. Manual reactivation is unavailable.",
                    ..Self::evidence("missing-evidence")
                };
            }
            _ => return Self::evidence("missing-evidence"),
        };
        Self::new(status, code)
    }
}

fn header<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut it = headers.get_all(key).iter();
    let one = it.next()?.to_str().ok()?;
    it.next().is_none().then_some(one)
}

fn respond(result: Result<Vec<u8>, Failure>, machine: &str) -> Response {
    let (status, bytes) = match result {
        Ok(bytes) => (StatusCode::OK, bytes),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            e.value(machine).to_string().into_bytes(),
        ),
    };
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        bytes,
    )
        .into_response()
}

fn encode(data: Value, scan: bool) -> Result<Vec<u8>, Failure> {
    let bytes =
        serde_json::to_vec(&json!({"ok":true,"data":data})).map_err(|_| Failure::unavailable())?;
    if bytes.len() > wire::RESPONSE {
        return Err(Failure::evidence(if scan {
            "incomplete-scan"
        } else {
            "limit-exceeded"
        }));
    }
    Ok(bytes)
}

fn router(state: Arc<Receiver>) -> Router {
    Router::new()
        .route("/coordination/handover/transfer/v1", post(transfer))
        .route("/coordination/handover/parent/v1", post(parent))
        .with_state(state)
}

async fn transfer(State(state): State<Arc<Receiver>>, request: Request) -> Response {
    handle(state, "transfer", request).await
}
async fn parent(State(state): State<Arc<Receiver>>, request: Request) -> Response {
    handle(state, "parent", request).await
}

async fn handle(state: Arc<Receiver>, route: &'static str, request: Request) -> Response {
    let start = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let result = receive(state.clone(), route, request, start).await;
        if let Err(e) = &result
            && !e.audited
            && state.relay.is_some()
        {
            let receiver = state.clone();
            let code = e.code;
            tokio::task::spawn_blocking(move || audit::denied(&receiver, route, code))
                .await
                .map_err(|_| Failure::unavailable())?
                .map_err(|_| Failure::unavailable())?;
        }
        result
    })
    .await
    .unwrap_or_else(|_| Err(Failure::unavailable()));
    respond(result, &state.machine)
}

async fn receive(
    state: Arc<Receiver>,
    route: &'static str,
    request: Request,
    start: Instant,
) -> Result<Vec<u8>, Failure> {
    let config = state.relay.as_ref().ok_or_else(Failure::unavailable)?;
    let (parts, body) = request.into_parts();
    let h = &parts.headers;
    if config.machine != state.machine
        || state.bearer.is_empty()
        || config.ingress_token.is_empty()
        || config.token.is_empty()
        || config.ingress_token == config.token
        || config.ingress_token == state.bearer
        || config.token == state.bearer
        || !header(h, "authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|v| super::constant_time_eq(v, &state.bearer))
        || !header(h, wire::RELAY)
            .is_some_and(|v| super::constant_time_eq(v, &config.ingress_token))
    {
        return Err(Failure::owner());
    }
    if parts.uri.path() != format!("/coordination/handover/{route}/v1")
        || parts.uri.query().is_some()
        || h.contains_key(header::CONTENT_ENCODING)
        || header(h, "content-type") != Some("application/json")
        || h.contains_key(wire::CALLER_HEADER)
    {
        return Err(Failure::invalid(400));
    }
    let encoded = header(h, wire::HEADER).ok_or_else(Failure::owner)?;
    if encoded.len() > wire::BINDING {
        return Err(Failure::invalid(431));
    }
    let bytes = axum::body::to_bytes(body, wire::INTERNAL)
        .await
        .map_err(|_| Failure::invalid(413))?;
    let binding = Binding::decode(encoded, &state, route, &bytes)?;
    tokio::task::spawn_blocking(move || state.dispatch(binding, &bytes, start))
        .await
        .map_err(|_| Failure::unavailable())?
}

fn mail_limit(n: usize) -> Result<(), Failure> {
    if n > 256 {
        Err(Failure::evidence("limit-exceeded"))
    } else {
        Ok(())
    }
}

impl Receiver {
    fn dispatch(&self, b: Binding, bytes: &[u8], start: Instant) -> Result<Vec<u8>, Failure> {
        let request = wire::internal(bytes, &b)?;
        audit::consume(&self.context, &b)?;
        // Serialize readback with intent through finish. Otherwise inspect
        // could mistake a live writer's staged decision for a lost one.
        // Applied scans independently serialize admission through finish.
        // The audit file lock is never held while taking native locks.
        let gate = match request.step {
            Step::Observe if request.scan && request.apply => Some("handover-scan.lock"),
            Step::Observe => None,
            _ => Some("handover-mutation.lock"),
        };
        let _guard = gate
            .map(|name| coordination::lock_private_store(&self.context, name))
            .transpose()
            .map_err(|e| Failure::local(e, &request.op, &self.machine))?;
        let result = self.handle_bound(&b, &request, start);
        audit::finish(self, &b, &request, &result)?;
        if !b.fresh() || start.elapsed() >= Duration::from_secs(15) {
            return Err(Failure {
                audited: true,
                ..Failure::owner()
            });
        }
        result.map_err(|e| Failure { audited: true, ..e })
    }

    fn handle_bound(
        &self,
        b: &Binding,
        r: &wire::Request,
        start: Instant,
    ) -> Result<Vec<u8>, Failure> {
        let op = &r.op;
        let checking = matches!(r.step, Step::Prepare | Step::Observe);
        let token = if checking { self.credential(op)? } else { None };
        let current = || {
            b.fresh()
                && start.elapsed() < Duration::from_secs(15)
                && (!checking || self.active(op, token.as_deref()))
        };
        if !current() {
            return Err(Failure::owner());
        }
        let participant =
            Participant::relay(&self.context, &self.tmux, self.machine.clone(), &current);
        #[cfg(test)]
        let participant = participant.with_boot_disabled();
        let local = |e| Failure {
            unpublished: !participant.published(),
            ..Failure::local(e, op, &self.machine)
        };
        let mut data = json!({"effect_id":op.effect_id,"nonce":b.nonce});
        if !checking {
            if !matches!(r.step, Step::Inspect) {
                audit::intent(self, b, r)?;
            }
            let decision = match r.step {
                Step::Inspect => participant.inspect(op),
                Step::Abort => participant.decide(op, Decision::Aborted),
                Step::Commit => participant.decide(op, Decision::Committed),
                _ => unreachable!(),
            }
            .map_err(local)?;
            data["state"] = json!(decision);
            if matches!(decision, Decision::Committed | Decision::Aborted) {
                self.observed
                    .lock()
                    .map_err(|_| Failure::unavailable())?
                    .remove(&op.effect_id);
            }
            return encode(data, false);
        }
        let preparing = matches!(r.step, Step::Prepare);
        data["handover_stage"] = json!("forward");
        data["children"] = json!([]);
        data["runtimes"] = json!([]);
        if r.scan {
            if r.apply {
                audit::check_scan(self, r)?;
            }
            data["children"] = json!(scan::children(self, op)?);
            data["scan_complete"] = json!(true);
            if !op.owns(&self.machine) {
                data["state"] = json!("observed");
                return encode(data, true);
            }
        }
        if !op.owns(&self.machine) {
            return Err(Failure::owner());
        }
        participant
            .check_bases(op, r.predecessor_base.as_ref(), r.successor_base.as_ref())
            .map_err(local)?;
        let observation = participant.observe(op, token.as_deref()).map_err(local)?;
        data["runtimes"] = json!(observation.runtimes);
        for runtime in data["runtimes"]
            .as_array_mut()
            .ok_or_else(Failure::unavailable)?
        {
            runtime
                .as_object_mut()
                .ok_or_else(Failure::unavailable)?
                .remove("carry_sequence");
        }
        if let Some(history) = &observation.predecessor_resumes {
            data["predecessor_resumes"] = json!(history);
        }
        if let Some(history) = &observation.successor_resumes {
            data["successor_resumes"] = json!(history);
        }
        if op.child.is_some() {
            data["lifecycle_enforced"] = json!(observation.lifecycle_enforced);
        } else if op.source.machine == self.machine && !preparing && !r.scan {
            let mail = participant.mail(op).map_err(local)?;
            mail_limit(
                mail["messages"]
                    .as_array()
                    .ok_or_else(Failure::unavailable)?
                    .len(),
            )?;
            for key in ["messages", "remaining_unread", "other_incarnation_unread"] {
                data[key] = mail[key].clone();
            }
        }
        data["state"] = json!(if preparing { "prepared" } else { "observed" });
        let selectable = data["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["state"] == "eligible")
            .filter_map(|m| {
                Some((
                    m["source_message_id"].as_str()?.to_owned(),
                    m["source_revision"].as_u64()?,
                ))
            })
            .collect();
        let response = encode(data, r.scan)?;
        if !current() {
            return Err(Failure::owner());
        }
        if r.scan {
            return Ok(response);
        }
        let prior = {
            let mut map = self.observed.lock().map_err(|_| Failure::unavailable())?;
            map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(120));
            if !preparing {
                let snapshot = Snapshot {
                    observation,
                    selectable,
                };
                if map.len() >= 256 && !map.contains_key(&op.effect_id) {
                    return Err(Failure::evidence("limit-exceeded"));
                }
                if map
                    .get(&op.effect_id)
                    .is_some_and(|(_, old)| old != &snapshot)
                {
                    return Err(Failure::new(409, "lifecycle-changed"));
                }
                map.insert(op.effect_id.clone(), (Instant::now(), snapshot));
                return Ok(response);
            }
            let (_, snapshot) = map
                .get(&op.effect_id)
                .ok_or_else(|| Failure::evidence("missing-evidence"))?;
            if let Some(row) = &op.row
                && snapshot.selectable.get(&row.source_message_id) != Some(&row.source_revision)
            {
                return Err(Failure::new(409, "lifecycle-changed"));
            }
            snapshot.observation.clone()
        };
        audit::intent(self, b, r)?;
        let decision = participant
            .prepare(op, &prior, token.as_deref())
            .map_err(local)?;
        if decision != Decision::Prepared {
            return encode(
                json!({"nonce":b.nonce,"effect_id":op.effect_id,"state":decision}),
                false,
            );
        }
        Ok(response)
    }
}

#[cfg(test)]
impl Receiver {
    fn fixture(context: CliContext, tmux: PathBuf, machine: &str, relay: Option<Config>) -> Self {
        Self {
            context,
            tmux,
            machine: machine.into(),
            owner: "principal".into(),
            bearer: uuid::Uuid::now_v7().to_string(),
            relay,
            observed: Mutex::default(),
            origins: Mutex::default(),
        }
    }
}

#[cfg(test)]
pub(crate) fn without_relay(root: &std::path::Path, machine: &str) -> Router {
    router(Arc::new(Receiver::fixture(
        CliContext {
            state_dir: root.into(),
            host: Some(machine.into()),
        },
        "unused".into(),
        machine,
        None,
    )))
}
#[cfg(test)]
mod tests;
