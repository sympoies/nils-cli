//! Private, bounded operation receipts. An admitted operation is never submitted twice.
use std::io;

use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use serde_json::{Value, json};

use super::super::{
    coordination_root, digest_bytes, lock_private_store, read_private_file, store_corrupt,
    store_unavailable,
};
use super::{RESULT_SCHEMA, attestation, client, read_json};
use crate::{CliContext, CliError};

pub(super) const PREFIX: &str = "console-start-";
pub(super) const MAX_OPERATIONS: usize = 1024;
pub(super) const MAX_RECEIPT_BYTES: u64 = 16 * 1024;

pub(super) fn valid_id(value: &str) -> bool {
    super::retention::timestamp_ms(value).is_some()
}

fn invalid(code: &str, message: &str) -> CliError {
    CliError::usage(code, message, None)
}

pub(super) fn not_found() -> CliError {
    invalid(
        "console-start-operation-not-found",
        "no start receipt exists for this caller and operation",
    )
}

pub(super) fn conflict() -> CliError {
    invalid(
        "console-start-operation-conflict",
        "operation id is already bound to another start request",
    )
}

/// Compare requested and reported switches without retaining keys or values.
fn launch_env_digest(session: &Value) -> Option<String> {
    let values: crate::launch_env::LaunchEnv =
        serde_json::from_value(session.get("launch_env")?.clone()).ok()?;
    (!values.is_empty()).then(|| crate::launch_env::digest(&values))
}

/// Who starts an operation: the receipt namespace, and what a new receipt records about the starter.
pub(super) struct Origin<'a> {
    key: String,
    created_at: &'a str,
    no_parent: bool,
    extra: Value,
}
impl<'a> Origin<'a> {
    pub(super) fn session(
        caller: &str,
        incarnation: &str,
        caller_created_at: &'a str,
        no_parent: bool,
    ) -> Self {
        Self {
            key: format!("{caller}\n{incarnation}"),
            created_at: caller_created_at,
            no_parent,
            extra: json!({}),
        }
    }

    /// An admitted service starts a Console-owned root. The key omits the
    /// service generation so a reconcile survives a generation rotation.
    pub(super) fn service(machine: &str, service: &str, generation: &str, owner: &str) -> Self {
        Self {
            key: format!("service\n{machine}\n{service}"),
            created_at: "",
            no_parent: true,
            extra: json!({
                "principal": {"kind":"service","machine":machine,"service_id":service,"service_generation":generation},
                "owner": owner
            }),
        }
    }

    pub(super) fn set_identity(&mut self, identity: Value) {
        self.extra["identity"] = identity;
    }

    pub(super) fn bind_attestation(
        &mut self,
        id: &str,
        session: &serde_json::Map<String, Value>,
    ) -> Result<(), CliError> {
        let launch = serde_json::to_vec(session).map_err(|_| attestation::invalid_body())?;
        self.extra["attested_session_id"] = json!(id);
        self.extra["attested_launch_hash"] = json!(digest_bytes(&launch));
        Ok(())
    }

    fn name(&self, operation: &str) -> String {
        format!(
            "{PREFIX}{}",
            digest_bytes(format!("{}\n{operation}", self.key).as_bytes())
        )
    }
}

/// The read-only identity a reconcile scan asks the aggregator about.
pub(super) enum Scope<'a> {
    Session {
        caller: &'a str,
        incarnation: &'a str,
    },
    Service {
        id: &'a str,
        generation: &'a str,
        owner: &'a str,
    },
}

pub(super) struct Receipt {
    name: String,
    value: Value,
}
impl Receipt {
    /// Whether a receipt for this operation is already stored.
    pub(super) fn exists(
        context: &CliContext,
        origin: &Origin,
        operation: &str,
    ) -> Result<bool, CliError> {
        let _lock = lock_private_store(context, "console-start-operations.lock")?;
        coordination_root(context)?
            .join(format!("{}.json", origin.name(operation)))
            .try_exists()
            .map_err(|_| store_unavailable())
    }

    pub(super) fn value(&self) -> &Value {
        &self.value
    }

    pub(super) fn is_attested(&self) -> bool {
        self.value["attested_session_id"].is_string()
    }

    pub(super) fn pending_attestation(&self) -> bool {
        self.is_attested() && self.value["state"] == "ambiguous"
    }

    pub(super) fn begin(
        context: &CliContext,
        origin: &Origin,
        operation: &str,
        body: &Value,
        machine: &str,
    ) -> Result<(Self, bool), CliError> {
        let name = origin.name(operation);
        let _lock = lock_private_store(context, "console-start-operations.lock")?;
        let root = coordination_root(context)?;
        let path = root.join(format!("{name}.json"));
        let mut submission = body.clone();
        submission
            .as_object_mut()
            .ok_or_else(super::invalid)?
            .remove("operation_id");
        let fingerprint =
            digest_bytes(&serde_json::to_vec(&submission).map_err(|_| super::invalid())?);
        match read_private_file(&path, MAX_RECEIPT_BYTES) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| store_corrupt())?;
                if value["schema_version"] != "agent-session.console-start-operation.v1" {
                    return Err(store_corrupt());
                }
                if body["reconcile"] != true
                    && (value["request_hash"] != fingerprint
                        || (value["attested_session_id"].is_string()
                            && (value["machine"] != machine
                                || value["attested_launch_hash"]
                                    != origin.extra["attested_launch_hash"])))
                {
                    return Err(conflict());
                }
                let mut receipt = Self { name, value };
                if body["reconcile"] != true
                    && receipt.pending_attestation()
                    && receipt.value["attested_retry_started"] != true
                {
                    // A subsequent attempt may dispatch before the first reply is saved.
                    receipt.value["attested_retry_started"] = json!(true);
                    receipt.save(context)?;
                }
                Ok((receipt, false))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let started_ms =
                    super::retention::timestamp_ms(operation).ok_or_else(super::invalid)?;
                if body["reconcile"] == true {
                    super::retention::require_live_id(&root, started_ms)?;
                    return Err(not_found());
                }
                super::retention::admit(&root, started_ms)?;
                let mut value = json!({
                    "schema_version":"agent-session.console-start-operation.v1",
                    "request_hash":fingerprint,"machine":machine,"state":"ambiguous",
                    "no_parent":origin.no_parent,"safe_to_retry":false,
                    "caller_created_at":origin.created_at,"operation_started_at_ms":started_ms
                });
                if let Some(digest) = launch_env_digest(&body["session"]) {
                    value["launch_env_digest"] = json!(digest);
                }
                if let Some(mode) = body["session"]["session_mode"].as_str() {
                    value["session_mode"] = json!(mode);
                }
                if let (Some(value), Some(extra)) =
                    (value.as_object_mut(), origin.extra.as_object())
                {
                    value.extend(extra.clone());
                }
                let receipt = Self { name, value };
                receipt.save(context)?;
                Ok((receipt, true))
            }
            Err(_) => Err(store_unavailable()),
        }
    }

    fn save(&self, context: &CliContext) -> Result<(), CliError> {
        let path = coordination_root(context)?.join(format!("{}.json", self.name));
        let bytes = serde_json::to_vec(&self.value).map_err(|_| store_unavailable())?;
        if bytes.len() as u64 > MAX_RECEIPT_BYTES {
            return Err(store_unavailable());
        }
        write_atomic(&path, &bytes, SECRET_FILE_MODE).map_err(|_| store_unavailable())
    }

    pub(super) fn finish(
        &mut self,
        context: &CliContext,
        result: &Result<Value, CliError>,
    ) -> Result<(), CliError> {
        let _lock = lock_private_store(context, "console-start-operations.lock")?;
        let path = coordination_root(context)?.join(format!("{}.json", self.name));
        // Pruning publishes its rejection fence before removing the reservation.
        // Serialize with that removal so a late response cannot consume a reclaimed slot.
        if !path.try_exists().map_err(|_| store_unavailable())? {
            return Ok(());
        }
        if self.pending_attestation()
            && let Err(error) = result
        {
            let status = crate::serve::error_response::status_for(error);
            if self.value["attested_retry_started"] == true
                || attestation::refusal(status, error.code()).is_none()
            {
                return Ok(());
            }
            let current: Value = serde_json::from_slice(
                &read_private_file(&path, MAX_RECEIPT_BYTES).map_err(|_| store_unavailable())?,
            )
            .map_err(|_| store_corrupt())?;
            if current["state"] == "ambiguous" && current["attested_retry_started"] != true {
                self.value["state"] = json!("refused");
                self.value["failure"] = json!({"code":error.code(), "status":status.as_u16()});
                return self.save(context);
            }
            return Ok(());
        }
        if let Err(error) = result
            && let Some(failure) = super::super::resume_preflight::forward_refusal(
                &json!({"code":error.code(),"details":error.details(),"hint":error.0.hint}),
            )
        {
            self.value["state"] = json!("not_created");
            self.value["safe_to_retry"] = json!(false);
            self.value["failure"] = json!({"code":failure.code(),"details":failure.details()});
            if failure.code() == "resume-history-missing"
                && let Some(hint) = failure.0.hint
            {
                self.value["failure"]["hint"] = json!(hint);
            }
            return self.save(context);
        }
        if let Err(error) = result
            && let Some(failure) = crate::admission::forward_refusal(
                &json!({"code":error.code(),"details":error.details()}),
            )
        {
            self.value["state"] = json!("not_created");
            self.value["safe_to_retry"] = json!(true);
            self.value["failure"] = json!({"code":failure.code(),"details":failure.details()});
            return self.save(context);
        }
        if let Err(error) = result
            && let Some(failure) = super::start_failure::receipt(error)
        {
            self.value["state"] = json!("start_failed");
            self.value["safe_to_retry"] = failure["safe_to_retry"].clone();
            self.value["session"] = json!({"id":failure["session_id"]});
            self.value["failure"] = failure;
            return self.save(context);
        }
        let created = match result {
            Ok(value) => Some(value["session"].clone()),
            Err(error) => error
                .details()
                .and_then(|details| details.get("created_session_id"))
                .map(|id| json!({"id":id})),
        };
        let attested_id = self.value["attested_session_id"].as_str();
        if let Some(created) =
            created.filter(|session| attested_id.is_some() || identifier(&session["id"]).is_some())
        {
            let mut session = json!({"id":created["id"]});
            // Persist metadata only; never prompts, launch env values, or arbitrary upstream details.
            for key in ["agent", "session_incarnation", "title_mode", "session_mode"] {
                if let Some(text) = identifier(&created[key]) {
                    session[key] = json!(text);
                }
            }
            if let Some(revision) = created["display_revision"].as_u64() {
                session["display_revision"] = json!(revision);
            }
            if let Some(id) = attested_id {
                if !attestation::confirms(&created, id) {
                    return Err(store_corrupt());
                }
                session["role"] = created["role"].clone();
                let context = &created["lineage"]["forge_context"];
                session["lineage"] = json!({"forge_context": {
                    "initiator": context["initiator"],
                    "role": context["role"],
                    "attested_role": context["attested_role"],
                }});
            }
            self.value["session"] = session;
            self.value["state"] = json!("created");
            if let Ok(value) = result
                && crate::start_resume::valid_stop_gaps(&value["stop_gaps"])
            {
                self.value["stop_gaps"] = value["stop_gaps"].clone();
            }
            if let Err(error) = result {
                self.value["failure_code"] = json!(error.code());
            } else if let Some(requested) = self.value["launch_env_digest"].as_str()
                && launch_env_digest(&created).as_deref() != Some(requested)
            {
                self.value["failure_code"] = json!("launch-env-unconfirmed");
            } else if let Some(requested) = self.value["session_mode"].as_str()
                && created["session_mode"].as_str() != Some(requested)
            {
                self.value["failure_code"] = json!("session-mode-unconfirmed");
            }
        } else if let Err(error) = result
            && (error
                .details()
                .is_some_and(|d| d["recovery"]["safe_to_retry"] == true)
                || matches!(error.0.exit_code, 64 | 65))
        {
            self.value["state"] = json!("not_created");
            self.value["safe_to_retry"] = json!(true);
        }
        self.save(context)
    }

    pub(super) fn reconcile(
        &self,
        config: &super::Config,
        scope: &Scope,
    ) -> Result<Value, CliError> {
        if self.is_attested() && self.value["state"] == "refused" {
            let failure = &self.value["failure"];
            let status = failure["status"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .and_then(|value| reqwest::StatusCode::from_u16(value).ok());
            let refusal = status
                .zip(failure["code"].as_str())
                .and_then(|(status, code)| attestation::refusal(status, code));
            return Err(refusal.unwrap_or_else(store_corrupt));
        }
        if let Some(error) = super::super::resume_preflight::forward_refusal(&self.value["failure"])
        {
            return Err(error);
        }
        let mut result = json!({"schema_version":RESULT_SCHEMA,"machine":self.value["machine"],
            "reconciliation":{"state":self.value["state"],"safe_to_retry":self.value["safe_to_retry"]}});
        if self.value["state"] == "not_created"
            && crate::admission::forward_refusal(&self.value["failure"]).is_some()
        {
            result["failure"] = self.value["failure"].clone();
        }
        if self.value["state"] == "start_failed" {
            result["session"] = self.value["session"].clone();
            result["failure"] = self.value["failure"].clone();
            return Ok(result);
        }
        if self.value["state"] == "created" {
            if let Some(id) = self.value["attested_session_id"].as_str()
                && !attestation::confirms(&self.value["session"], id)
            {
                return Err(attestation::unavailable());
            }
            result["session"] = self.value["session"].clone();
            if crate::start_resume::valid_stop_gaps(&self.value["stop_gaps"]) {
                result["stop_gaps"] = self.value["stop_gaps"].clone();
            }
            if let Some(digest) = self.value["launch_env_digest"].as_str() {
                result["launch_env_digest"] = json!(digest);
            }
            if let Some(code) = self.value["failure_code"].as_str() {
                result["reconciliation"]["state"] = json!(super::created_with_errors::OUTCOME);
                result["reconciliation"]["failure_code"] = json!(code);
            }
            return Ok(result);
        }
        if self.value["state"] != "ambiguous" || self.pending_attestation() {
            return Ok(result);
        }
        // One bounded read, never another POST create. Candidate identity is not adoption proof.
        let mut url = reqwest::Url::parse(&format!("{}/api/coordination/board/v1", config.url))
            .map_err(|_| store_unavailable())?;
        {
            let mut query = url.query_pairs_mut();
            match scope {
                Scope::Session {
                    caller,
                    incarnation,
                } => query
                    .append_pair("source_session_id", caller)
                    .append_pair("source_incarnation", incarnation),
                Scope::Service {
                    id,
                    generation,
                    owner,
                } => query
                    .append_pair("source_service_id", id)
                    .append_pair("source_service_generation", generation)
                    .append_pair("owner", owner),
            };
            query.append_pair(
                "machine",
                self.value["machine"].as_str().unwrap_or_default(),
            );
        }
        let response = client()?
            .get(url)
            .timeout(std::time::Duration::from_secs(5))
            .bearer_auth(&config.token)
            .send();
        let board = response
            .ok()
            .filter(|response| response.status().is_success())
            .and_then(read_json);
        let mut candidates = Vec::new();
        if let Some(board) = &board
            && board["schema_version"] == "agent-session.board-view.v1"
            && let Some(records) = board["records"].as_array()
        {
            for record in records.iter().take(1024) {
                let parent = &record["lineage"]["parent"];
                let ours = match scope {
                    Scope::Session { caller, .. } => {
                        let matches_parent = parent["session_id"] == *caller
                            && parent["machine"] == config.machine
                            && parent["session_created_at"] == self.value["caller_created_at"];
                        matches_parent || self.value["no_parent"] == true && parent.is_null()
                    }
                    Scope::Service { owner, .. } => {
                        record["lineage"].is_object()
                            && parent.is_null()
                            && record["console_owner"] == *owner
                    }
                };
                if record["machine"] != self.value["machine"] || !ours {
                    continue;
                }
                if let Some(id) = identifier(&record["session_id"]) {
                    candidates.push(json!({"session_id":id,"machine":record["machine"]}));
                }
                if candidates.len() == 64 {
                    break;
                }
            }
        }
        result["reconciliation"]["candidates"] = json!(candidates);
        result["reconciliation"]["candidate_scan"] =
            json!(
                if board.as_ref().is_some_and(|board| board["schema_version"]
                    == "agent-session.board-view.v1"
                    && board["records"].is_array())
                {
                    "observed"
                } else {
                    "unavailable"
                }
            );
        result["reconciliation"]["next_action"] = json!("inspect_console_before_retry");
        Ok(result)
    }
}

fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.is_empty()
            && text.len() <= 128
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_completion_cannot_resurrect_a_pruned_receipt() {
        let root = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: root.path().to_path_buf(),
            host: None,
        };
        let operation = uuid::Uuid::now_v7().to_string();
        let (mut receipt, submitted) = Receipt::begin(
            &context,
            &Origin::session("caller", "launch", "2030-01-01T00:00:00Z", false),
            &operation,
            &json!({"session":{"agent":"claude"}}),
            "target",
        )
        .unwrap();
        assert!(submitted);
        let directory = coordination_root(&context).unwrap();
        let path = directory.join(format!("{}.json", receipt.name));
        // Model pruning after the operation's admission window expires while its response is pending.
        let cutoff = super::super::retention::timestamp_ms(&operation).unwrap();
        write_atomic(
            &directory.join("console-start-expiry-watermark"),
            &serde_json::to_vec(&cutoff).unwrap(),
            SECRET_FILE_MODE,
        )
        .unwrap();
        std::fs::remove_file(&path).unwrap();
        receipt
            .finish(&context, &Ok(json!({"session":{"id":"created-child"}})))
            .unwrap();
        assert!(
            !path.exists(),
            "a late result must not recreate an evicted receipt and exceed capacity"
        );
    }
}
