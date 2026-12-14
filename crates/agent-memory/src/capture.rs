//! Map provider hook and notify payloads to archive rows.

use serde_json::Value;

use crate::row::Row;

/// Session facts the payload does not carry.
#[derive(Clone, Debug, Default)]
pub struct SessionContext {
    pub role: Option<String>,
    pub session_id: String,
    pub host: String,
    pub account: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub fn claude_hook(
    _ctx: &SessionContext,
    _event: &str,
    _payload: &Value,
    _now_ms: i64,
) -> Vec<Row> {
    Vec::new()
}

pub fn codex_hook(_ctx: &SessionContext, _event: &str, _payload: &Value, _now_ms: i64) -> Vec<Row> {
    Vec::new()
}

pub fn codex_notify(_ctx: &SessionContext, _payload: &Value, _now_ms: i64) -> Vec<Row> {
    Vec::new()
}
