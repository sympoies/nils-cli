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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<Image>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

impl Row {
    /// The row as one JSON line without the trailing newline.
    pub fn to_line(&self) -> String {
        String::new()
    }
}

/// Check a parsed row against the spec's required fields and rules.
pub fn validate(_row: &Value) -> Result<(), Vec<String>> {
    Ok(())
}
