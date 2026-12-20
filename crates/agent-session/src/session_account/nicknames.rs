//! One provider-neutral reading of a session's exact account nickname and any
//! pending nickname, for live-session retirement checks. Codex and Claude read
//! their account views; agy reads the nickname its launch was bound to and
//! never has a pending one, because an agy session cannot switch accounts.

use serde::Serialize;
use serde_json::Value;

use crate::SessionRecord;

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub(crate) struct Nicknames {
    /// The exact account nickname the session is bound to, or null.
    pub(crate) nickname: Option<String>,
    /// The queued next nickname, or null.
    pub(crate) pending_nickname: Option<String>,
}

pub(super) fn of(record: &SessionRecord, provider_view: Option<Value>) -> Nicknames {
    match provider_view {
        Some(view) => from_view(&view),
        None => Nicknames {
            nickname: crate::agy::bound(record).map(str::to_string),
            pending_nickname: None,
        },
    }
}

fn from_view(view: &Value) -> Nicknames {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
    Nicknames {
        nickname: text(view.get("selected_account")),
        pending_nickname: text(view.get("next").and_then(|next| next.get("account"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn some(nickname: &str, pending: Option<&str>) -> Nicknames {
        Nicknames {
            nickname: Some(nickname.into()),
            pending_nickname: pending.map(str::to_string),
        }
    }

    #[test]
    fn codex_and_claude_views_report_the_bound_and_the_queued_nickname() {
        // The two providers share the view fields this reads.
        for provider in ["codex", "claude"] {
            let bound =
                json!({"provider": provider, "selected_account": "alpha", "state": "applied"});
            assert_eq!(from_view(&bound), some("alpha", None), "{provider}");
            let queued = json!({
                "selected_account": "alpha",
                "next": {"account": "beta", "state": "queued"}
            });
            assert_eq!(
                from_view(&queued),
                some("alpha", Some("beta")),
                "{provider}"
            );
            let unbound = json!({"state": "none"});
            assert_eq!(from_view(&unbound), Nicknames::default(), "{provider}");
        }
    }

    #[test]
    fn an_agy_session_reports_only_its_bound_nickname() {
        let record = |account: Option<&str>| -> SessionRecord {
            let mut runtime = json!({
                "kind": "tmux",
                "tmux_session": "hs-agy-fixture",
                "launch_id": "fixture-launch",
                "generation": 1,
                "started_at": "2026-01-01T00:00:00Z"
            });
            if let Some(account) = account {
                // Runtime extras are flattened into the runtime object.
                runtime["agy_account"] = json!(account);
            }
            serde_json::from_value(json!({
                "schema_version": "agent-session.session.v1",
                "id": "agy-fixture",
                "agent": "agy",
                "mode": "interactive",
                "cwd": "/",
                "tmux_session": "hs-agy-fixture",
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-01T00:00:00Z",
                "runtime": runtime
            }))
            .unwrap()
        };
        assert_eq!(of(&record(Some("alpha")), None), some("alpha", None));
        assert_eq!(of(&record(None), None), Nicknames::default());
    }
}
