//! The archive row and its validation.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cls {
    Human,
    Peer,
    Notice,
    Final,
}

impl Cls {
    pub fn as_str(self) -> &'static str {
        match self {
            Cls::Human => "human",
            Cls::Peer => "peer",
            Cls::Notice => "notice",
            Cls::Final => "final",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    User,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub kind: String,
    pub msg_id: Option<String>,
}

/// An image stored by reference only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub sha256: String,
    pub mime: String,
    pub bytes: u64,
}

/// One archive row. `text` is raw until the writer redacts it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub v: u8,
    pub id: String,
    pub ts: String,
    pub turn_id: String,
    pub role: String,
    pub session_id: String,
    pub provider_session_id: Option<String>,
    pub provider_msg_id: Option<String>,
    pub host: String,
    pub harness: String,
    pub speaker: Speaker,
    pub who: Option<String>,
    pub cls: Cls,
    pub source: Source,
    pub text: String,
    pub capture: String,
    pub redactions: u32,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<Image>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// The turn had not ended when its transcript was read for the last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete: Option<bool>,
    /// The import or reconcile run that added the row from a transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
}

const AGENT_KEYS: [&str; 4] = ["model", "effort", "account", "stop_reason"];

impl Row {
    pub(crate) fn attributed(&self) -> bool {
        self.cls == Cls::Human && self.source.kind != "terminal"
    }

    /// Hash raw text before redaction. Only the prepared row may reach disk.
    pub(crate) fn prepare(&mut self) {
        self.role = sanitize_role(&self.role);
        // Scrub actual image data URIs but keep ordinary prose that names
        // the scheme, including code examples with just a MIME prefix.
        if self.text.contains(':') {
            static IMAGE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let pattern = IMAGE.get_or_init(|| {
                regex::Regex::new(r#"(?i)data:image/[a-z0-9.+_-]+(?:;[^,\s"'<>]*)?,[^\s"'<>)\]]+"#)
                    .expect("image data URI pattern")
            });
            let text = pattern.replace_all(&self.text, |_: &regex::Captures<'_>| {
                self.redactions += 1;
                "[redacted]"
            });
            if let std::borrow::Cow::Owned(text) = text {
                self.text = text;
            }
        }
        let masked = crate::redaction::credentials(&self.text);
        self.redactions += masked.replacements as u32;
        self.text = masked.value;
        const LIMIT: usize = 1 << 20;
        if self.text.len() > LIMIT {
            self.text.truncate(self.text.floor_char_boundary(LIMIT));
            self.truncated = Some(true);
        }
    }

    pub(crate) fn valid_target(&self) -> bool {
        !self.host.is_empty()
            && !self.host.contains(['/', '\\', '\0'])
            && valid_ts(&self.ts)
            && is_hex(&self.id, 64)
            && !self.turn_id.contains('|')
            && !self
                .provider_session_id
                .as_deref()
                .unwrap_or(&self.session_id)
                .contains('|')
            && (!matches!(self.cls, Cls::Peer | Cls::Notice)
                || self
                    .source
                    .msg_id
                    .as_deref()
                    .is_some_and(|s| !s.is_empty() && !s.contains('|')))
    }
}

/// The role of a row whose session has none.
pub const UNASSIGNED: &str = "_unassigned";

/// A role used as one path component: anything that could leave the archive
/// directory becomes `_unassigned`.
pub fn sanitize_role(role: &str) -> String {
    let bad = role.is_empty() || role == "." || role == ".." || role.contains(['/', '\\', '\0']);
    if bad { UNASSIGNED.into() } else { role.into() }
}

/// UTC RFC 3339 with exactly three fractional digits and a `Z` suffix.
fn valid_ts(ts: &str) -> bool {
    let bytes = ts.as_bytes();
    let shape = bytes.len() == 24
        && bytes[10] == b'T'
        && bytes[19] == b'.'
        && bytes[23] == b'Z'
        && bytes[..10].iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        && bytes[11..19].iter().enumerate().all(|(i, b)| {
            if i == 2 || i == 5 {
                *b == b':'
            } else {
                b.is_ascii_digit()
            }
        })
        && bytes[20..23].iter().all(u8::is_ascii_digit);
    shape && ts.parse::<jiff::Timestamp>().is_ok()
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Check a parsed row against the spec's required fields and rules.
pub fn validate(row: &Value) -> Result<(), Vec<String>> {
    let Some(object) = row.as_object() else {
        return Err(vec!["row is not an object".into()]);
    };
    let mut errors = Vec::new();
    let mut need = |key: &str, ok: &dyn Fn(&Value) -> bool, what: &str| match object.get(key) {
        None => errors.push(format!("missing required field `{key}`")),
        Some(value) if !ok(value) => errors.push(format!("`{key}` must be {what}")),
        Some(_) => {}
    };
    let string = |v: &Value| v.is_string();
    let nullable = |v: &Value| v.is_string() || v.is_null();
    need("v", &|v| v == 1, "1");
    need(
        "id",
        &|v| v.as_str().is_some_and(|s| is_hex(s, 64)),
        "64 lowercase hex",
    );
    need(
        "ts",
        &|v| v.as_str().is_some_and(valid_ts),
        "UTC RFC 3339 with milliseconds and a Z suffix",
    );
    for key in ["turn_id", "role", "session_id", "host", "text"] {
        need(key, &string, "a string");
    }
    for key in ["provider_session_id", "provider_msg_id", "who"] {
        need(key, &nullable, "a string or null");
    }
    need(
        "harness",
        &|v| matches!(v.as_str(), Some("claude" | "codex" | "agy")),
        "claude, codex or agy",
    );
    need(
        "speaker",
        &|v| matches!(v.as_str(), Some("user" | "agent")),
        "user or agent",
    );
    need(
        "cls",
        &|v| matches!(v.as_str(), Some("human" | "peer" | "notice" | "final")),
        "human, peer, notice or final",
    );
    need(
        "capture",
        &|v| matches!(v.as_str(), Some("hook" | "bridge" | "reconcile" | "import")),
        "hook, bridge, reconcile or import",
    );
    need("redactions", &|v| v.is_u64(), "a non-negative integer");
    need(
        "source",
        &|v| {
            v.as_object().is_some_and(|source| {
                source.get("kind").is_some_and(Value::is_string)
                    && source.get("msg_id").is_some_and(nullable)
            })
        },
        "an object with kind and msg_id",
    );
    if object.get("speaker").and_then(Value::as_str) == Some("agent") {
        for key in AGENT_KEYS {
            if !object.get(key).is_some_and(nullable) {
                errors.push(format!("agent row requires `{key}` (string or null)"));
            }
        }
    }
    // The dedup key of a peer or notice row is built from `source.msg_id`.
    if matches!(
        object.get("cls").and_then(Value::as_str),
        Some("peer" | "notice")
    ) && !object
        .get("source")
        .and_then(|source| source.get("msg_id"))
        .is_some_and(Value::is_string)
    {
        errors.push("peer and notice rows require a string `source.msg_id`".into());
    }
    if let Some(images) = object.get("images") {
        errors.extend(image_errors(images));
    }
    for key in ["truncated", "incomplete"] {
        if object.get(key).is_some_and(|v| !v.is_boolean()) {
            errors.push(format!("`{key}` must be a boolean"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn image_errors(images: &Value) -> Vec<String> {
    let Some(list) = images.as_array() else {
        return vec!["`images` must be a list".into()];
    };
    let mut errors = Vec::new();
    for image in list {
        let Some(map) = image.as_object() else {
            errors.push("image must be an object".into());
            continue;
        };
        let extra: Vec<&String> = map
            .keys()
            .filter(|key| !["sha256", "mime", "bytes"].contains(&key.as_str()))
            .collect();
        if !extra.is_empty() {
            errors.push(format!(
                "image carries inline data or unknown keys: {extra:?}"
            ));
        }
        if !map
            .get("sha256")
            .and_then(Value::as_str)
            .is_some_and(|s| is_hex(s, 64))
        {
            errors.push("image sha256 must be 64 lowercase hex".into());
        }
        if !map.get("mime").is_some_and(Value::is_string)
            || !map.get("bytes").is_some_and(Value::is_u64)
        {
            errors.push("image needs a string mime and an integer bytes".into());
        }
    }
    errors
}
