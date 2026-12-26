//! Closed argument shape of the `runtime_kit_governed_commit` tool.

use serde_json::Value;

pub(crate) fn tool_arguments(raw: &[u8]) -> Option<serde_json::Map<String, Value>> {
    serde_json::from_slice::<Value>(raw)
        .ok()?
        .get("tool")?
        .get("arguments")?
        .as_object()
        .cloned()
}

fn bounded_governed_line(value: &Value, max_bytes: usize) -> bool {
    value.as_str().is_some_and(|value| {
        !value.is_empty()
            && value == value.trim()
            && !value
                .bytes()
                .any(|byte| matches!(byte, b'\0' | b'\n' | b'\r'))
            && value.len() <= max_bytes
    })
}

pub(crate) fn governed_commit_arguments_valid(raw: &[u8]) -> bool {
    let Some(arguments) = tool_arguments(raw) else {
        return false;
    };
    let expected_keys: &[&str] = if arguments.contains_key("scope") {
        &["body_bullets", "expected_head", "scope", "subject", "type"]
    } else {
        &["body_bullets", "expected_head", "subject", "type"]
    };
    if arguments.len() != expected_keys.len()
        || !expected_keys.iter().all(|key| arguments.contains_key(*key))
    {
        return false;
    }
    let valid_type = arguments
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|value| {
            matches!(
                value,
                "build"
                    | "chore"
                    | "ci"
                    | "docs"
                    | "feat"
                    | "fix"
                    | "perf"
                    | "refactor"
                    | "revert"
                    | "style"
                    | "test"
            )
        });
    let valid_scope = arguments.get("scope").is_none_or(|value| {
        value.as_str().is_some_and(|scope| {
            !scope.is_empty()
                && scope.len() <= 49
                && scope.bytes().enumerate().all(|(index, byte)| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || (index > 0 && matches!(byte, b'.' | b'_' | b'/' | b'-'))
                })
        })
    });
    let valid_bullets = arguments
        .get("body_bullets")
        .and_then(Value::as_array)
        .is_some_and(|bullets| {
            !bullets.is_empty()
                && bullets.len() <= 20
                && bullets
                    .iter()
                    .all(|bullet| bounded_governed_line(bullet, 500))
        });
    let valid_head = arguments
        .get("expected_head")
        .and_then(Value::as_str)
        .is_some_and(|head| {
            matches!(head.len(), 40 | 64)
                && head
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        });
    valid_type
        && valid_scope
        && bounded_governed_line(arguments.get("subject").unwrap_or(&Value::Null), 100)
        && valid_bullets
        && valid_head
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::governed_commit_arguments_valid;

    fn arguments() -> Value {
        json!({
            "type": "fix",
            "subject": "keep the contract",
            "body_bullets": ["Keep the contract."],
            "expected_head": "a".repeat(40),
        })
    }

    fn with(key: &str, value: Value) -> Value {
        let mut arguments = arguments();
        arguments[key] = value;
        arguments
    }

    fn without(key: &str) -> Value {
        let mut arguments = arguments();
        arguments
            .as_object_mut()
            .expect("arguments object")
            .remove(key);
        arguments
    }

    fn valid(arguments: Value) -> bool {
        let raw = json!({ "tool": { "arguments": arguments } });
        governed_commit_arguments_valid(&serde_json::to_vec(&raw).expect("payload"))
    }

    #[test]
    fn accepts_the_closed_argument_shape_up_to_its_bounds() {
        for arguments in [
            arguments(),
            with("scope", json!("agent-hook/core_v1.2")),
            with("scope", json!("s".repeat(49))),
            with("subject", json!("s".repeat(100))),
            with("body_bullets", json!(vec!["b".repeat(500); 20])),
            with("expected_head", json!("0123456789abcdef".repeat(4))),
        ] {
            assert!(valid(arguments.clone()), "rejected {arguments}");
        }
    }

    #[test]
    fn rejects_anything_outside_the_closed_argument_shape() {
        for arguments in [
            json!([]),
            with("extra", json!(true)),
            without("type"),
            without("subject"),
            without("body_bullets"),
            without("expected_head"),
            with("type", json!("feature")),
            with("scope", json!("")),
            with("scope", json!("Core")),
            with("scope", json!("-core")),
            with("scope", json!("s".repeat(50))),
            with("scope", Value::Null),
            with("subject", json!("")),
            with("subject", json!(" padded")),
            with("subject", json!("two\nlines")),
            with("subject", json!("s".repeat(101))),
            with("body_bullets", json!([])),
            with("body_bullets", json!(vec!["b"; 21])),
            with("body_bullets", json!(["b".repeat(501)])),
            with("body_bullets", json!([1])),
            with("expected_head", json!("a".repeat(39))),
            with("expected_head", json!("A".repeat(40))),
        ] {
            assert!(!valid(arguments.clone()), "accepted {arguments}");
        }
    }

    #[test]
    fn rejects_a_payload_without_tool_arguments() {
        for raw in [&b"not json"[..], b"{}", br#"{"tool":{}}"#] {
            assert!(!governed_commit_arguments_valid(raw));
        }
    }
}
