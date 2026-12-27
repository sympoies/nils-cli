use super::*;
use crate::glance::ReadCache;
use crate::tmux_inventory::serve::live_identity;

pub(super) struct Mutation(pub(super) Arc<ReadCache>);

impl Drop for Mutation {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

/// Admit input from the exact live pane identity. The shared inventory is a
/// read cache and never gates a write.
pub(super) fn admit(tmux: &Path, record: &SessionRecord) -> Result<(), CliError> {
    use crate::persisted_tmux_runtime_identity;

    let details = || {
        Some(json!({
            "id": record.id, "guard": "identity", "stage": "admission", "atomic": false,
            "pasted": false, "submitted": false, "safe_to_retry": true,
        }))
    };
    let unavailable = || {
        CliError::runtime(
            "send-identity-unobservable",
            "pane runtime identity cannot be observed",
            details(),
        )
    };
    let mismatch = || {
        CliError::runtime(
            "send-identity-mismatch",
            "pane runtime identity does not match the session",
            details(),
        )
    };
    let Some(expected) = persisted_tmux_runtime_identity(record).map_err(|_| unavailable())? else {
        // Sessions with no recorded tmux identity rely on their existing
        // provider and live input guards.
        return Ok(());
    };
    let live = live_identity(tmux, record).ok_or_else(unavailable)?;
    if !live.matches_runtime(&expected) {
        return Err(mismatch());
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub(super) struct SendBody {
    #[serde(default)]
    telegram_message_id: structured_prompt::ConsoleOrigin,
    text: Option<String>,
    #[serde(default)]
    keys: Vec<String>,
    /// Opt in to dialog text; Claude approvals use per-session admission.
    #[serde(default)]
    allow_blocked: bool,
}

pub(super) async fn send_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    Json(body): Json<SendBody>,
) -> Response {
    if let Some(resp) = deny_unauthorized(&state, &headers) {
        return resp;
    }
    if body.keys.len() > MAX_SEND_KEYS {
        return envelope_err(CliError::usage(
            "too-many-keys",
            format!("send accepts at most {MAX_SEND_KEYS} keys per request"),
            Some(json!({ "limit": MAX_SEND_KEYS })),
        ));
    }
    let mut keys = Vec::with_capacity(MAX_SEND_KEYS);
    for name in &body.keys {
        match SpecialKey::from_name(name) {
            Some(key) => keys.push(key),
            None => {
                return envelope_err(CliError::usage(
                    "invalid-key",
                    format!("unknown key: {name}"),
                    None,
                ));
            }
        }
    }
    let context = state.context.clone();
    let origin = match body.telegram_message_id.get() {
        Ok(origin) => origin,
        Err(error) => return envelope_err(error),
    };
    let mut args = crate::send::unguarded_args(
        id,
        body.text,
        keys,
        body.allow_blocked,
        state.tmux_bin.clone(),
    );
    args.origin = Some(origin);
    let cache = state.tmux_cache.clone();
    let tmux = state.tmux_bin.clone();
    match tokio::task::spawn_blocking(move || {
        let record = load_session_record(&context, &args.id)?;
        admit(&tmux, &record)?;
        let _mutation = Mutation(cache);
        crate::send_to_session(&context, args)
    })
    .await
    {
        Ok(Ok(sent)) => envelope_ok(json!({ "machine": state.machine, "sent": sent })),
        Ok(Err(err)) => envelope_err(err),
        Err(_) => join_err(),
    }
}
