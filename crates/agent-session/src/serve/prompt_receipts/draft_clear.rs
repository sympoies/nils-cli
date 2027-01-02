//! A live edit has no prompt history, acknowledgement or Enter recovery.
use super::*;
use crate::send_guard::{Admission, GuardArgs, key::input_digest};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::serve) struct ClearBody {
    expected_session_incarnation: String,
    request_id: String,
    expected_draft_sha256: String,
    keys: [String; 1],
}

pub(in crate::serve) async fn submit(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<ClearBody>, JsonRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let bad = |code| status_json(StatusCode::BAD_REQUEST, code, "invalid draft clear request");
    let Ok(Json(body)) = body else {
        return bad("invalid-json-body");
    };
    if !valid_incarnation(&body.expected_session_incarnation) {
        return bad("invalid-session-incarnation");
    }
    if !valid_request_id(&body.request_id) {
        return bad("invalid-request-id");
    }
    let hash = &body.expected_draft_sha256;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return bad("invalid-draft-sha256");
    }
    if body.keys[0] != "backspace" {
        return bad("invalid-key");
    }
    match tokio::task::spawn_blocking(move || execute(&state, &id, body)).await {
        Ok(Ok(response)) => response,
        Ok(Err(err)) => envelope_err(err),
        Err(_) => join_err(),
    }
}

#[derive(Deserialize, Serialize)]
enum Edit {
    Cleared,
    Refused(String),
    Unknown(Option<bool>),
}

impl Edit {
    fn response(&self, id: &str, body: &ClearBody) -> Response {
        let (outcome, code, empty, status) = match self {
            Self::Cleared => ("cleared", "cleared", Some(true), StatusCode::OK),
            Self::Refused(code) => {
                let empty =
                    matches!(code.as_str(), "draft-changed" | "draft-too-long").then_some(false);
                ("refused", code.as_str(), empty, StatusCode::CONFLICT)
            }
            Self::Unknown(empty) => (
                "unknown",
                "draft-clear-outcome-unknown",
                *empty,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        };
        let receipt = json!({"session_id":id, "session_incarnation":body.expected_session_incarnation,
            "request_id":body.request_id,"outcome":outcome,"code":code,"composer_empty":empty});
        if status == StatusCode::OK {
            return envelope_ok(json!({"receipt":receipt}));
        }
        let message = if status == StatusCode::CONFLICT {
            "draft clear refused before input"
        } else {
            "draft clear outcome is unknown. Inspect the composer before any new attempt"
        };
        (
            status,
            Json(json!({"schema_version":serve_schema(),"ok":false,
            "error":{"code":code,"message":message,"details":{"receipt":receipt}}})),
        )
            .into_response()
    }
}

fn execute(state: &ServeState, alias: &str, body: ClearBody) -> Result<Response, CliError> {
    let context = &state.context;
    let id = load_session_record(context, alias)?.id;
    let lock = crate::acquire_session_record_lock(context, &id)?;
    let mut manual = crate::ManualInputSection::new(lock);
    let key = store::digest(&(&body.expected_session_incarnation, &body.request_id));
    let claim = session_dir(context, &id).join(format!("draft-clear-{key}.json"));
    let result = claim.with_extension("result.json");
    let fingerprint = store::digest(&body);
    // Publish an immutable claim before even cursor navigation. Only its
    // creator may edit. A claim without a result survives a process exit.
    let edit = match store::persist_once(&claim, &fingerprint) {
        Ok(true) => {
            let edit = edit_locked(state, &id, &body, &mut manual)
                .unwrap_or_else(|err| Edit::Refused(err.code().to_owned()));
            if matches!(store::persist_once(&result, &edit), Ok(true)) {
                edit
            } else {
                Edit::Unknown(None)
            }
        }
        Ok(false) => match store::read_json::<String>(&claim) {
            Some(previous) if previous == fingerprint => {
                store::read_json(&result).unwrap_or(Edit::Unknown(None))
            }
            Some(_) => {
                return Ok(status_json(
                    StatusCode::CONFLICT,
                    "request-id-conflict",
                    "request_id was already used with another payload",
                ));
            }
            None => Edit::Unknown(None),
        },
        Err(_) => Edit::Unknown(None),
    };
    Ok(edit.response(&id, &body))
}

fn edit_locked(
    state: &ServeState,
    id: &str,
    body: &ClearBody,
    manual: &mut crate::ManualInputSection,
) -> Result<Edit, CliError> {
    let context = &state.context;
    let record = load_session_record(context, id)?;
    let expected = &body.expected_session_incarnation;
    let actual = record.runtime.as_ref().map(|r| r.launch_id.as_str());
    if actual != Some(expected.as_str()) {
        return Err(structured_prompt_incarnation_conflict(id, expected, actual));
    }
    if !matches!(record.agent.as_str(), "claude" | "codex")
        || crate::structured_runtime::for_record(&record).is_some()
    {
        return Ok(Edit::Refused("send-guard-unsupported".into()));
    }
    let tmux = &state.tmux_bin;
    let admission = Admission {
        context,
        record: &record,
        tmux_bin: tmux,
        stopped_idle: &Default::default(),
        args: &GuardArgs {
            expect_runtime: Some(expected.clone()),
            require_idle: true,
            ..Default::default()
        },
        verify_composer: false,
        deadline: Instant::now() + crate::send_submit::HOLD_BUDGET,
    };
    let keys = &[SpecialKey::Backspace];
    let authorize = || {
        crate::restart::ensure_not_fenced(context, &record)?;
        crate::conversation::ensure_input_available(context, &record)?;
        crate::auth_incident::recovery::ensure_input_allowed(context, &record)?;
        activity::refuse_if_blocked(
            context,
            &record,
            "resolve the pending request before editing",
        )?;
        cli::permission::refuse_terminal(context, &record, None, keys)?;
        codex_app_server::ensure_manual_input_capability(context, &record)?;
        if crate::live_status(tmux, &record.tmux_session) != "running" {
            return Err(CliError::runtime(
                "session-not-running",
                "session is not running",
                None,
            ));
        }
        tmux_cache::admit(tmux, &record)
    };
    authorize()?;
    admission
        .check_preserving_draft("admission")
        .map_err(|err| {
            if err.code() == "send-composer-unobservable" {
                CliError::runtime(
                    "composer-unobservable",
                    "cannot observe the live draft",
                    None,
                )
            } else {
                err
            }
        })?;
    let text = admission.read_draft()?;
    if text.is_empty() {
        return Ok(Edit::Cleared);
    }
    if input_digest(&text) != body.expected_draft_sha256 {
        return Ok(Edit::Refused("draft-changed".into()));
    }
    if text.chars().count() > MAX_SEND_KEYS {
        return Ok(Edit::Refused("draft-too-long".into()));
    }
    if crate::send_submit::cleanup_cursor_cells(&text).is_none() {
        return Ok(Edit::Refused("composer-unobservable".into()));
    }
    manual.arm(context, &record)?;
    let fence = match cli::permission::input_admission(context, &record, tmux, None, keys)? {
        Some(lock) => lock,
        None => activity::pending::probe_lock(context, id)?.ok_or_else(|| {
            CliError::runtime(
                "send-provider-event-pending",
                "provider event ingestion is pending",
                None,
            )
        })?,
    };
    let _ingress = activity::pending::hold(context, id, fence);
    let _mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    let edit = admission.clear_live_draft(&text, Some(&authorize))?;
    Ok(if edit.cleared {
        Edit::Cleared
    } else {
        Edit::Unknown(edit.composer_empty)
    })
}
