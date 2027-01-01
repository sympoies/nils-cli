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
        && (timeout == Some(DISPATCH_TIMEOUT_SECONDS)
            || timeout == Some(dispatch_timeout_seconds(product, event)))
        && OBSOLETE_CLAUDE_COMMANDS.contains(&digest(command.as_bytes()).as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn permission_check_survives_post_replace_failure_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let group = HookGroup {
            event: "PermissionRequest".into(),
            matcher: None,
        };
        let mut current = json!({});
        append_json_group(&mut current, Product::Claude, &group).unwrap();
        let mut original = current.clone();
        let prior = include_str!("../../tests/fixtures/claude-selector-4610d61d.txt");
        original["hooks"]["PermissionRequest"]
            .as_array_mut()
            .unwrap()
            .push(json!({"hooks":[{"type":"command", "command":prior, "timeout":60}]}));
        let original = serde_json::to_vec(&original).unwrap();
        fs::write(&path, &original).unwrap();
        let policy = LoadedPolicy {
            config: serde_json::from_value(json!({
                "schema_version": crate::model::CONFIG_VERSION,
                "policy":{"path":"policy.toml","digest":"test"}
            }))
            .unwrap(),
            bundle: serde_json::from_value(json!({
                "schema_version": crate::model::POLICY_VERSION,
                "bundle_id":"test","version":"1","rules":[]
            }))
            .unwrap(),
            config_digest: String::new(),
            policy_digest: String::new(),
            config_path: dir.path().join("config.toml"),
        };
        let plan = build_json_plan(
            Product::Claude,
            SetupAction::Apply,
            path.clone(),
            Some(original.clone()),
            vec![group],
            &policy,
        )
        .unwrap();
        let error = apply_transaction(&plan.files, |file| {
            apply_candidate(file)?;
            let installed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(installed, current);
            Err(HookError::runtime(
                "provider-config-write-failed",
                "simulated failure after replacement",
            ))
        })
        .unwrap_err();
        assert_eq!(error.code, "provider-config-write-failed");
        assert_eq!(fs::read(path).unwrap(), original);
    }
}
