//! Owned permission-hook timeout and handler identity for setup reconciliation.
use super::*;

/// Claude permission relay expires at 540s, before this provider hook deadline.
pub fn dispatch_timeout_seconds(product: Product, event: &str) -> i64 {
    if product == Product::Claude && event == "PermissionRequest" {
        600
    } else {
        DISPATCH_TIMEOUT_SECONDS
    }
}

pub(super) fn owned_json_handler(handler: &Value, product: Product) -> bool {
    handler.as_object().is_some_and(|object| object.len() == 3)
        && handler.get("type").and_then(Value::as_str) == Some("command")
        && handler.get("command").and_then(Value::as_str)
            == Some(dispatch_command(product).as_str())
        && handler.get("timeout").and_then(Value::as_i64).is_some()
}

pub(super) fn stale_timeout(handler: &Value, product: Product, event: &str) -> bool {
    handler.get("timeout").and_then(Value::as_i64) != Some(dispatch_timeout_seconds(product, event))
}

// Hash the entire quoted Claude command emitted at 4610d61d, including dispatch arguments.
const OBSOLETE_CLAUDE_COMMANDS: &[&str] =
    &["sha256:3f8ea77caa9f6e0dce80a3cb6c2d14d42d3dd1980fec0662ee6668f1259eb062"];

pub(super) fn prior_owned_json_handler(handler: &Value, product: Product, event: &str) -> bool {
    if handler.as_object().is_none_or(|object| object.len() != 3)
        || handler.get("type").and_then(Value::as_str) != Some("command")
    {
        return false;
    }
    let Some(command) = handler.get("command").and_then(Value::as_str) else {
        return false;
    };
    let timeout = handler.get("timeout").and_then(Value::as_i64);
    if command == format!("agent-hook dispatch --product {}", product.as_str()) {
        return matches!(
            timeout,
            Some(PRIOR_DISPATCH_TIMEOUT_SECONDS | DISPATCH_TIMEOUT_SECONDS)
        );
    }
    product == Product::Claude
        && timeout == Some(dispatch_timeout_seconds(product, event))
        && OBSOLETE_CLAUDE_COMMANDS.contains(&digest(command.as_bytes()).as_str())
}
