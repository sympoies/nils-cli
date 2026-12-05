use super::*;

pub(super) struct AttachInput<'a> {
    pub(super) context: &'a CliContext,
    pub(super) tmux: &'a Path,
    pub(super) cache: Arc<crate::glance::ReadCache>,
}

pub(super) async fn handle_input(
    source: AttachInput<'_>,
    record: &crate::SessionRecord,
    target: &str,
    frame: &str,
    initial_repaint_pending: &mut bool,
    resize_lock: &tokio::sync::Mutex<()>,
) -> Result<(), CliError> {
    let Ok(value) = serde_json::from_str::<Value>(frame) else {
        return Ok(());
    };

    if let Some(resize) = value.get("resize") {
        let cols = resize.get("cols").and_then(Value::as_u64);
        let rows = resize.get("rows").and_then(Value::as_u64);
        if let (Some(cols), Some(rows)) = (cols, rows) {
            let force_repaint = std::mem::take(initial_repaint_pending);
            // Concurrent attach clients share one tmux pane. Keep each resize
            // sequence atomic; the last completed client resize wins.
            let _guard = resize_lock.lock().await;
            resize_pane(source.tmux, target, cols, rows, force_repaint).await;
        }
        return Ok(());
    }

    let mut text = value
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut keys: Vec<SpecialKey> = value
        .get("keys")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(SpecialKey::from_name)
                .collect()
        })
        .unwrap_or_default();
    if let Some(key) = value
        .get("key")
        .and_then(Value::as_str)
        .and_then(SpecialKey::from_name)
    {
        keys.push(key);
    }
    // Older clients classify modified arrows as text. An exact key frame must
    // pass through tmux's key encoder, which honors the pane's keyboard mode;
    // pasting its escape bytes prints them literally in enhanced TUIs.
    // Embedded and bracketed-paste sequences remain literal text.
    if text.as_deref() == Some("\u{1b}[1;2D") {
        text = None;
        keys.insert(0, SpecialKey::ShiftLeft);
    }
    if text.is_none() && keys.is_empty() {
        return Ok(());
    }

    let context = source.context.clone();
    let tmux = source.tmux.to_path_buf();
    let cache = source.cache;
    let record = record.clone();
    let id = record.id.clone();
    tokio::task::spawn_blocking(move || {
        let _mutation = tmux_cache::Mutation(cache);
        send_input_serialized(&context, &record, text.as_deref(), &keys, &tmux)
    })
    .await
    .map_err(|_| {
        CliError::runtime(
            "attach-input-worker-failed",
            "the terminal input worker failed",
            Some(json!({ "id": id })),
        )
    })?
}
