use super::*;
use crate::glance::ReadCache;
use crate::tmux_inventory::serve::{Snapshot, live_identity};

pub(super) struct Mutation(pub(super) Arc<ReadCache>);

impl Drop for Mutation {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

pub(super) fn admit(
    cache: &ReadCache,
    tmux: &Path,
    record: &SessionRecord,
) -> Result<(), CliError> {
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
    let snapshot = cache
        .snapshot(tmux)
        .filter(|snapshot| Snapshot::fresh_for_admission(snapshot))
        .ok_or_else(unavailable)?;
    let cached = snapshot.managed(&record.tmux_session);
    if cached.is_some_and(|identity| !identity.matches_runtime(&expected)) {
        return Err(mismatch());
    }
    // A newly visible pane can be absent in a successful warm inventory.
    let live = live_identity(tmux, record).ok_or_else(unavailable)?;
    let matches = match cached {
        Some(identity) => identity == &live,
        None => live.matches_runtime(&expected),
    };
    if !matches {
        return Err(mismatch());
    }
    Ok(())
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
    let args = crate::send::unguarded_args(
        id,
        body.text,
        keys,
        body.allow_blocked,
        state.tmux_bin.clone(),
    );
    let cache = state.tmux_cache.clone();
    let tmux = state.tmux_bin.clone();
    match tokio::task::spawn_blocking(move || {
        let record = load_session_record(&context, &args.id)?;
        admit(&cache, &tmux, &record)?;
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
