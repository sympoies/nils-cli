//! The last refused permission request, read from the private approval audit.
//! Only its time, kind, reason and refused field name are shown.

use serde::Serialize;
use serde_json::Value;

use crate::{CliContext, SessionRecord};

#[derive(Debug, Serialize)]
pub(crate) struct LastDenial {
    at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused_field: Option<String>,
}

impl LastDenial {
    pub(crate) fn for_record(context: &CliContext, record: &SessionRecord) -> Option<Self> {
        if !super::is_ours(record) {
            return None;
        }
        let audit =
            std::fs::read_to_string(super::approval::audit_path(context, &record.id)).ok()?;
        let row = audit
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|row| row["decision"] == "deny")?;
        let text = |key: &str| row[key].as_str().map(str::to_owned);
        Some(Self {
            at: crate::coordination::timestamp(row["at_epoch"].as_i64()?),
            kind: text("tool_kind"),
            reason: text("reason")?,
            refused_field: text("refused_field"),
        })
    }

    /// One line for the text form of `glance`.
    pub(crate) fn text(&self) -> String {
        let kind = self.kind.as_deref().unwrap_or("unknown");
        let field = self
            .refused_field
            .as_ref()
            .map(|field| format!(" (field {field})"))
            .unwrap_or_default();
        format!("last denial: {} {kind} {}{field}\n", self.at, self.reason)
    }
}
