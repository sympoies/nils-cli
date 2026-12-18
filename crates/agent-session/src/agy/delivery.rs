//! The restricted provider gets a session-scoped delivery tool, not host shell.

mod runner;

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as SyncMutex};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use uuid::Uuid;

use crate::{CliContext, CliError, SessionRecord, launch_env::LaunchEnv};

use super::{LaunchProfile, control::Binding};
use runner::Runner;

const LIMIT: usize = 32 * 1024;
const TOOL_NAME: &str = "delivery";
const PATH: &str = "/mcp";

pub(super) fn unverified() -> CliError {
    CliError::data(
        "agy-delivery-context-unverified",
        "the dispatched agy worktree has no verified delivery execution context",
        None,
    )
}

pub(super) fn unsupported() -> CliError {
    CliError::data(
        "agy-delivery-provider-mcp-unsupported",
        "the dispatched agy provider did not advertise HTTP MCP support",
        None,
    )
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Commit {
        message: String,
    },
    Push {},
    PrCreate {
        title: String,
        body: String,
    },
    PrUpdate {
        title: Option<String>,
        body: Option<String>,
    },
    PrComment {
        body: String,
    },
}

impl Operation {
    fn name(&self) -> &'static str {
        match self {
            Self::Commit { .. } => "commit",
            Self::Push {} => "push",
            Self::PrCreate { .. } => "pr_create",
            Self::PrUpdate { .. } => "pr_update",
            Self::PrComment { .. } => "pr_comment",
        }
    }
}

struct Session {
    name: String,
    authority: String,
    authorization: String,
    turn: AtomicU64,
    advertised: AtomicBool,
    grant: SyncMutex<Option<(u64, Operation)>>,
    busy: Arc<Mutex<()>>,
    audit: PathBuf,
    id: String,
    runner: Runner,
}

pub(super) struct Server {
    session: Arc<Session>,
    task: JoinHandle<()>,
}

impl Server {
    pub(super) async fn start(
        context: &CliContext,
        record: &SessionRecord,
        binding: &Binding,
        workspace: &Path,
        home: &Path,
        launch_env: &LaunchEnv,
    ) -> Option<Self> {
        if binding.profile != LaunchProfile::Restricted {
            return None;
        }
        let principal = launch_env.get(nils_common::forge_identity::PRINCIPAL_ENV)?;
        let evidence = launch_env
            .get("AGENT_RUNTIME_TEST_FIRST_EVIDENCE_DIR")
            .map(Path::new);
        let runner = Runner::bind(
            context, record, binding, workspace, home, principal, evidence,
        )?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .ok()?;
        let authority = listener.local_addr().ok()?.to_string();
        let session = Arc::new(Session {
            name: format!("nils-delivery-{}", Uuid::new_v4().simple()),
            authority,
            authorization: format!("Bearer {}", Uuid::new_v4()),
            turn: AtomicU64::new(0),
            advertised: AtomicBool::new(false),
            grant: SyncMutex::new(None),
            busy: Arc::new(Mutex::new(())),
            audit: context
                .state_dir
                .join("agy-approvals")
                .join(format!("{}.delivery.jsonl", record.id)),
            id: record.id.clone(),
            runner,
        });
        let router = Router::new()
            .route(PATH, post(handle))
            .layer(DefaultBodyLimit::max(LIMIT))
            .route_layer(middleware::from_fn_with_state(session.clone(), authorize))
            .with_state(session.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Some(Self { session, task })
    }

    pub(super) fn registration(&self) -> Value {
        self.session.advertised.store(true, Ordering::Release);
        json!({
            "type": "http",
            "name": self.session.name,
            "url": format!("http://{}{PATH}", self.session.authority),
            "headers": [{"name": "Authorization", "value": self.session.authorization}],
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.session.name
    }

    pub(super) fn advertised(&self) -> bool {
        self.session.advertised.load(Ordering::Acquire)
    }

    pub(super) fn matches(&self, call: &Value) -> bool {
        call["name"] == format!("mcp_{}_{TOOL_NAME}", self.name())
    }

    pub(super) fn set_turn(&self, turn: Option<u64>) {
        let turn = turn.unwrap_or_default();
        if self.session.turn.swap(turn, Ordering::AcqRel) != turn
            && let Ok(mut grant) = self.session.grant.lock()
        {
            *grant = None;
        }
    }

    /// Antigravity ACP 1.5.26+ exposes the eagerly registered tool by name.
    /// The provider adds toolSummary to the permission envelope.
    pub(super) fn grant(&self, call: &Value, record: impl FnOnce() -> bool) -> bool {
        let turn = self.session.turn.load(Ordering::Acquire);
        if turn == 0
            || !self.session.advertised.load(Ordering::Acquire)
            || call["kind"] != "other"
            || call
                .get("args")
                .is_some_and(|args| args != &call["rawInput"])
        {
            return false;
        }
        let Some(mut input) = call["rawInput"].as_object().cloned() else {
            return false;
        };
        if input
            .remove("toolSummary")
            .is_some_and(|summary| !summary.is_string())
        {
            return false;
        }
        let Ok(operation) = serde_json::from_value::<Operation>(Value::Object(input)) else {
            return false;
        };
        let Ok(mut grant) = self.session.grant.lock() else {
            return false;
        };
        if grant.is_some() || !record() {
            return false;
        }
        *grant = Some((turn, operation));
        true
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.set_turn(None);
        self.task.abort();
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RpcRequest {
    jsonrpc: RpcVersion,
    id: Option<RpcId>,
    method: String,
    params: Option<RpcParams>,
}

#[derive(Deserialize, Serialize)]
enum RpcVersion {
    #[serde(rename = "2.0")]
    V2,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum RpcId {
    Text(String),
    Signed(i64),
    Unsigned(u64),
}

/// Only the closed ToolCall schema can represent a delivery operation.
/// Other JSON parameters allow MCP negotiation and are never executable.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum RpcParams {
    Call(ToolCall),
    Other(Value),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ToolCall {
    name: String,
    arguments: Operation,
    #[serde(rename = "_meta")]
    _meta: Option<Value>,
}

async fn authorize(State(session): State<Arc<Session>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let local_origin = format!("http://{}", session.authority);
    if header(header::HOST) != Some(session.authority.as_str())
        || headers
            .get_all(header::ORIGIN)
            .iter()
            .any(|value| value.as_bytes() != local_origin.as_bytes())
        || !header(header::AUTHORIZATION)
            .is_some_and(|value| crate::serve::constant_time_eq(value, &session.authorization))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

async fn handle(
    State(session): State<Arc<Session>>,
    body: Result<Json<RpcRequest>, JsonRejection>,
) -> Response {
    let request = match body {
        Ok(Json(request)) => request,
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        }
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if request.method == "notifications/initialized" && request.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let Some(id) = request.id.as_ref() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let result = match request.method.as_str() {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "nils-delivery", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [tool()]}),
        "tools/call" => {
            let Ok(encoded) = serde_json::to_vec(&request) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            execute(session, request.params, &encoded).await
        }
        _ => return Json(json!({
            "jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not available"},
        })).into_response(),
    };
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Deliver from the dispatched worktree. Commit staged changes with message, push the branch, create a draft PR with title and body, update that PR with title or body, or comment on it with body.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "operation": {"type": "string", "enum": ["commit", "push", "pr_create", "pr_update", "pr_comment"]},
                "message": {"type": "string"},
                "title": {"type": "string"},
                "body": {"type": "string"},
            },
            "required": ["operation"],
            "additionalProperties": false,
        },
    })
}

async fn execute(session: Arc<Session>, params: Option<RpcParams>, encoded: &[u8]) -> Value {
    let turn = session.turn.load(Ordering::Acquire);
    let digest = Sha256::digest(encoded)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let attempt = Uuid::new_v4();
    let Some(RpcParams::Call(ToolCall { arguments, .. })) =
        params.filter(|params| matches!(params, RpcParams::Call(call) if call.name == TOOL_NAME))
    else {
        return session.refuse(attempt, &digest, None, "unexpected-input");
    };
    let name = Some(arguments.name());
    if turn == 0 {
        return session.refuse(attempt, &digest, name, "outside-active-turn");
    }
    if !session.grant.lock().is_ok_and(|mut grant| {
        if grant
            .as_ref()
            .is_some_and(|(bound, operation)| *bound == turn && operation == &arguments)
        {
            grant.take();
            true
        } else {
            false
        }
    }) {
        return session.refuse(attempt, &digest, name, "delivery-permission-unverified");
    }
    let Ok(guard) = session.busy.clone().try_lock_owned() else {
        return session.refuse(attempt, &digest, name, "delivery-busy");
    };
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let prepared = match session.runner.prepare(&arguments) {
            Ok(prepared) => prepared,
            Err(reason) => return session.refuse(attempt, &digest, name, reason),
        };
        if session.turn.load(Ordering::Acquire) != turn {
            return session.refuse(attempt, &digest, name, "outside-active-turn");
        }
        if session
            .record(attempt, &digest, name, "admitted", None, None)
            .is_err()
        {
            return tool_result("audit-unavailable", true);
        }
        if session.turn.load(Ordering::Acquire) != turn {
            return session.refuse(attempt, &digest, name, "outside-active-turn");
        }
        let result = prepared.run();
        let (event, status) = match &result {
            Ok(result) => ("exit", Some(result.status)),
            Err(_) => ("outcome-unknown", None),
        };
        if session
            .record(attempt, &digest, name, event, None, status)
            .is_err()
        {
            return tool_result(
                "outcome-unknown; verify operation state before retrying",
                true,
            );
        }
        runner::result(result, &arguments)
    })
    .await
    .unwrap_or_else(|_| {
        tool_result(
            "outcome-unknown; verify operation state before retrying",
            true,
        )
    })
}

fn tool_result(message: &str, error: bool) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": error})
}

impl Session {
    fn refuse(&self, attempt: Uuid, digest: &str, name: Option<&str>, reason: &str) -> Value {
        let reason = if self
            .record(attempt, digest, name, "refused", Some(reason), None)
            .is_ok()
        {
            reason
        } else {
            "audit-unavailable"
        };
        tool_result(reason, true)
    }

    fn record(
        &self,
        attempt: Uuid,
        digest: &str,
        name: Option<&str>,
        event: &str,
        reason: Option<&str>,
        status: Option<ExitStatus>,
    ) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.audit)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut bytes = serde_json::to_vec(&json!({
            "schema_version": "agent-session.agy-delivery.v1",
            "at_epoch": crate::coordination::now_epoch(),
            "session_id": self.id,
            "attempt_id": attempt.to_string(),
            "request_sha256": digest,
            "operation": name,
            "event": event,
            "reason": reason,
            "sandboxed": status.map(|_| false),
            "exit_code": status.and_then(|status| status.code()),
            "exit_signal": status.and_then(|status| status.signal()),
        }))?;
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        file.sync_data()
    }
}
