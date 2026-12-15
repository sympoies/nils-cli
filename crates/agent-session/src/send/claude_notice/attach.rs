//! Why a Claude launch did not attach the native notice module, and the typed
//! refusal a notice reports for it. The record is diagnostic only: attachment is
//! decided at launch and nothing here grants delivery.
mod unavailable;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::runtime;
use super::version::{SUPPORTED_MAX, SUPPORTED_MIN, Version};
use crate::{CliContext, CliError, SessionRecord};

const SCHEMA: &str = "agent-session.claude-notice-attach.v1";
const STATE: &str = "not-attached";
const STATE_ATTACHED: &str = "attached";
const STATE_MOUNTED_NOT_READY: &str = "mounted-not-ready";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Reason {
    HostRuleDisabled,
    ProviderVersionUnsupported,
    ProviderVersionUnreadable,
    /// A reason this build does not name, kept verbatim from the record. An
    /// older build may have recorded a reason since renamed (#4277): the
    /// record still states not-attached and reports what it recorded, and the
    /// reason is a launch/configuration absence like `HostRuleDisabled`, not
    /// a version problem.
    Unrecognized(String),
}

impl Reason {
    fn as_str(&self) -> &str {
        match self {
            Self::HostRuleDisabled => "host-rule-disabled",
            Self::ProviderVersionUnsupported => "provider-version-unsupported",
            Self::ProviderVersionUnreadable => "provider-version-unreadable",
            Self::Unrecognized(text) => text,
        }
    }

    fn parse(text: &str) -> Self {
        [
            Self::HostRuleDisabled,
            Self::ProviderVersionUnsupported,
            Self::ProviderVersionUnreadable,
        ]
        .into_iter()
        .find(|reason| reason.as_str() == text)
        .unwrap_or_else(|| Self::Unrecognized(text.to_owned()))
    }

    fn version_related(&self) -> bool {
        !matches!(self, Self::HostRuleDisabled | Self::Unrecognized(_))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Status {
    schema_version: String,
    state: String,
    reason: String,
    provider_version: Option<String>,
    supported_min: String,
    supported_max: String,
}

/// Best effort: a missing diagnostic must never fail a launch.
pub(crate) fn record(
    state: &Path,
    session: &SessionRecord,
    reason: Reason,
    provider_version: Option<&Version>,
) {
    let write = || -> Result<(), CliError> {
        let dir = runtime::module_dir(state, session)?;
        runtime::private_dir(dir.parent().ok_or_else(runtime::unavailable)?)?;
        runtime::private_dir(&dir)?;
        let status = Status {
            schema_version: SCHEMA.into(),
            state: STATE.into(),
            reason: reason.as_str().into(),
            provider_version: provider_version.map(Version::to_string),
            supported_min: SUPPORTED_MIN.to_string(),
            supported_max: SUPPORTED_MAX.to_string(),
        };
        runtime::write_new(
            &dir.join("attach.json"),
            &serde_json::to_vec(&status).map_err(|_| runtime::unavailable())?,
        )
    };
    let _ = write();
}

struct Recorded {
    reason: Reason,
    provider_version: Option<Version>,
    supported_min: Version,
    supported_max: Version,
}

fn read(context: &CliContext, session: &SessionRecord) -> Option<Recorded> {
    let dir = runtime::module_dir(&context.state_dir, session).ok()?;
    if !runtime::existing_private_dir(&dir) {
        return None;
    }
    let status: Status =
        serde_json::from_slice(&runtime::private_read(&dir.join("attach.json"), 4096).ok()?)
            .ok()?;
    let reason = Reason::parse(&status.reason);
    let provider_version = match status.provider_version.as_deref() {
        Some(text) => Some(Version::parse(text)?),
        None => None,
    };
    if status.schema_version != SCHEMA || status.state != STATE {
        return None;
    }
    Some(Recorded {
        reason,
        provider_version,
        supported_min: Version::parse(&status.supported_min)?,
        supported_max: Version::parse(&status.supported_max)?,
    })
}

/// The recorded launch outcome, independent of the inspecting process environment.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Diagnostic {
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

pub(crate) fn diagnostic(context: &CliContext, session: &SessionRecord) -> Option<Diagnostic> {
    if session.agent != "claude" {
        return None;
    }
    read(context, session).map(|recorded| Diagnostic {
        state: STATE,
        reason: Some(recorded.reason.as_str().to_owned()),
    })
}

/// The per-incarnation native notice verdict the board, list, start and resume
/// views report: the recorded launch absence when the launch recorded one,
/// else what the readiness check notice admission uses says about the mounted
/// module. A session that never mounted a module carries no verdict.
pub(crate) fn verdict(context: &CliContext, session: &SessionRecord) -> Option<Diagnostic> {
    if session.agent != "claude" {
        return None;
    }
    if let Some(recorded) = read(context, session) {
        return Some(Diagnostic {
            state: STATE,
            reason: Some(recorded.reason.as_str().to_owned()),
        });
    }
    crate::coordination::incarnation(session).ok()?;
    if runtime::readiness(context, session).is_some() {
        return Some(Diagnostic {
            state: STATE_ATTACHED,
            reason: None,
        });
    }
    let error = mounted_not_ready(context, session)?;
    let reason = match error.details()?.get("reason")?.as_str()? {
        "module-binding-mismatch" => "module-binding-mismatch",
        "module-readiness-unavailable" => "module-readiness-unavailable",
        _ => return None,
    };
    Some(Diagnostic {
        state: STATE_MOUNTED_NOT_READY,
        reason: Some(reason.to_owned()),
    })
}

impl Diagnostic {
    pub(crate) fn text(&self) -> String {
        match &self.reason {
            Some(reason) => format!("native_notice: {} ({reason})\n", self.state),
            None => format!("native_notice: {}\n", self.state),
        }
    }
}

/// A recorded launch/configuration absence permits the mailbox's guarded text
/// wake, including a reason an older build recorded verbatim. Unavailable
/// readiness permits only the same guarded wake.
pub(crate) fn mailbox_text_reason(
    context: &CliContext,
    session: &SessionRecord,
) -> Option<&'static str> {
    if session.agent != "claude" {
        return None;
    }
    if !crate::notice::writers_enabled() {
        return Some("notice-writers-disabled");
    }
    if let Some(recorded) = read(context, session) {
        return Some(match recorded.reason {
            Reason::HostRuleDisabled | Reason::Unrecognized(_) => "notice-receiver-not-attached",
            Reason::ProviderVersionUnsupported | Reason::ProviderVersionUnreadable => {
                "notice-provider-unsupported"
            }
        });
    }
    let dir = runtime::module_dir(&context.state_dir, session).ok()?;
    unavailable::text_reason(context, session, &dir)
}

/// A module this incarnation did mount that is not ready (an older module build,
/// a rebinding conversation, a changed binding) is never "not attached": the
/// caller must not read it as a launch that has no native module.
fn mounted_not_ready(context: &CliContext, session: &SessionRecord) -> Option<CliError> {
    let dir = runtime::module_dir(&context.state_dir, session).ok()?;
    if !runtime::existing_private_dir(&dir)
        || runtime::private_read(&dir.join("bootstrap.json"), 4096).is_err()
    {
        return None;
    }
    let error = runtime::require_readiness(context, session).err()?;
    let reason = match error.details()?.get("reason")?.as_str()? {
        "module-readiness-unavailable" => "module-readiness-unavailable",
        "module-binding-mismatch" => "module-binding-mismatch",
        _ => return None,
    };
    Some(CliError::runtime(
        "notice-native-unavailable",
        format!("native notice module is attached but not ready: {reason}"),
        Some(
            json!({"id":session.id,"guard":"transport","stage":"admission","atomic":false,
            "pasted":false,"submitted":false,"reason":reason,
            "native_module":{"attached":true,"reason":reason}}),
        ),
    ))
}

/// The admission refusal for a Claude notice that has no attached native
/// module. It precedes every claim and input and adds no retry or fallback
/// permission; the code separates a version problem from every other cause.
pub(crate) fn refusal(context: &CliContext, session: &SessionRecord) -> CliError {
    let recorded = read(context, session);
    if recorded.is_none()
        && let Some(error) = mounted_not_ready(context, session)
    {
        return error;
    }
    let (code, message) = match &recorded {
        Some(recorded) if recorded.reason.version_related() => (
            "notice-native-version-unsupported",
            format!(
                "native notice module is not attached. The launch supports Claude Code {} through {}.",
                recorded.supported_min, recorded.supported_max
            ),
        ),
        _ => (
            "notice-transport-unsupported",
            "Claude terminal notices cannot be verified exactly; delivery is unsupported".into(),
        ),
    };
    let reason = recorded
        .as_ref()
        .map_or("unrecorded", |recorded| recorded.reason.as_str());
    let (version, min, max) =
        recorded
            .as_ref()
            .map_or((None, SUPPORTED_MIN, SUPPORTED_MAX), |recorded| {
                (
                    recorded.provider_version,
                    recorded.supported_min,
                    recorded.supported_max,
                )
            });
    CliError::runtime(
        code,
        message,
        Some(
            json!({"id":session.id,"guard":"transport","stage":"admission","atomic":false,
            "pasted":false,"submitted":false,
            "native_module":{"attached":false,"reason":reason,
                "provider_version":version.map(|version| version.to_string()),
                "supported_min":min.to_string(),"supported_max":max.to_string()}}),
        ),
    )
}
