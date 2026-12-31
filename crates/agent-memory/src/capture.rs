//! Map provider hook and notify payloads to archive rows (spec section
//! "Capture rules"). Only the prompt and the final answer are read from a
//! payload; nothing else in it, and nothing in the transcript, is stored.

use jiff::Timestamp;
use serde_json::Value;

use crate::key::{dedup_id, human_component, text_key};
use crate::row::{Cls, Row, Source, Speaker, UNASSIGNED};

/// Labels attached to an exact delivery. They do not authenticate the caller.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "source", rename_all = "lowercase")]
pub enum Origin {
    Send { who: Option<String> },
    Console,
    Telegram { msg_id: String },
    Mailbox,
    Notice,
}

impl Origin {
    pub fn apply(self, row: &mut Row) {
        // A wake can summarize many messages. Keep the envelope's notice id.
        if row.cls == Cls::Notice && self == Self::Mailbox {
            row.source.kind = "mailbox".into();
            return;
        }
        if row.cls != Cls::Human {
            return;
        }
        let (kind, who, msg_id) = match self {
            Self::Send { who } => ("send", who, None),
            Self::Console => ("console", None, None),
            Self::Telegram { msg_id } => ("telegram", None, Some(msg_id)),
            Self::Mailbox => ("mailbox", None, None),
            Self::Notice => ("notice", None, None),
        };
        row.who = who;
        row.source = Source {
            kind: kind.into(),
            msg_id,
        };
    }
}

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

pub fn claude_hook(ctx: &SessionContext, event: &str, payload: &Value, now_ms: i64) -> Vec<Row> {
    hook_rows(ctx, "claude", event, payload, "prompt_id", now_ms)
}

pub fn codex_hook(ctx: &SessionContext, event: &str, payload: &Value, now_ms: i64) -> Vec<Row> {
    hook_rows(ctx, "codex", event, payload, "turn_id", now_ms)
}

/// `agent-turn-complete`: each input message is a `human` row and the last
/// assistant message is the `final` row.
pub fn codex_notify(ctx: &SessionContext, payload: &Value, now_ms: i64) -> Vec<Row> {
    if str_field(payload, "type") != Some("agent-turn-complete") {
        return Vec::new();
    }
    let turn = str_field(payload, "turn-id");
    let builder = Builder {
        ctx,
        harness: "codex",
        provider_session_id: str_field(payload, "thread-id"),
        turn,
        ts: format_ts(now_ms),
        model: str_field(payload, "model").map(str::to_string),
        account: str_field(payload, "account").map(str::to_string),
        effort: effort_of(payload),
    };
    let mut rows = Vec::new();
    if let Some(messages) = payload.get("input-messages").and_then(Value::as_array) {
        for message in messages.iter().filter_map(Value::as_str) {
            rows.extend(builder.human(message));
        }
    }
    if let Some(answer) = str_field(payload, "last-assistant-message") {
        rows.extend(builder.last(answer, str_field(payload, "stop_reason")));
    }
    rows
}

fn hook_rows(
    ctx: &SessionContext,
    harness: &'static str,
    event: &str,
    payload: &Value,
    turn_key: &str,
    now_ms: i64,
) -> Vec<Row> {
    // A hook inside a subagent never ends the main thread's turn.
    if payload.get("agent_id").is_some() {
        return Vec::new();
    }
    let builder = Builder {
        ctx,
        harness,
        provider_session_id: str_field(payload, "session_id"),
        turn: str_field(payload, turn_key),
        ts: format_ts(now_ms),
        model: str_field(payload, "model").map(str::to_string),
        account: str_field(payload, "account").map(str::to_string),
        effort: effort_of(payload),
    };
    let message = str_field(payload, "last_assistant_message");
    match event {
        "UserPromptSubmit" => str_field(payload, "prompt")
            .and_then(|prompt| builder.human(prompt))
            .into_iter()
            .collect(),
        "Stop" => message
            .and_then(|answer| builder.last(answer, str_field(payload, "stop_reason")))
            .into_iter()
            .collect(),
        "Interrupt" => builder
            .interrupt(message.unwrap_or(""))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn str_field<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
}

/// The effort level, whether the payload gives a string or `{level}`.
fn effort_of(payload: &Value) -> Option<String> {
    let value = payload.get("effort")?;
    value
        .as_str()
        .or_else(|| value.get("level").and_then(Value::as_str))
        .map(str::to_lowercase)
        .filter(|level| !level.is_empty())
}

/// UTC RFC 3339 with exactly three fractional digits.
fn format_ts(now_ms: i64) -> String {
    Timestamp::from_millisecond(now_ms)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

struct Builder<'a> {
    ctx: &'a SessionContext,
    harness: &'static str,
    provider_session_id: Option<&'a str>,
    turn: Option<&'a str>,
    ts: String,
    model: Option<String>,
    account: Option<String>,
    effort: Option<String>,
}

impl Builder<'_> {
    fn base(
        &self,
        cls: Cls,
        speaker: Speaker,
        turn_id: String,
        component: String,
        text: &str,
    ) -> Row {
        let key_session = self.provider_session_id.unwrap_or(&self.ctx.session_id);
        Row {
            v: 1,
            id: dedup_id(self.harness, key_session, &component, cls),
            ts: self.ts.clone(),
            turn_id,
            role: self.ctx.role.clone().unwrap_or_else(|| UNASSIGNED.into()),
            session_id: self.ctx.session_id.clone(),
            provider_session_id: self.provider_session_id.map(str::to_string),
            provider_msg_id: None,
            host: self.ctx.host.clone(),
            harness: self.harness.into(),
            speaker,
            who: None,
            cls,
            source: Source {
                kind: "terminal".into(),
                msg_id: None,
            },
            text: text.to_string(),
            capture: "hook".into(),
            redactions: 0,
            model: None,
            effort: None,
            account: None,
            stop_reason: None,
            images: None,
            truncated: None,
            incomplete: None,
            batch: None,
        }
    }

    fn turn_id(&self, text: &str) -> String {
        self.turn
            .map(str::to_string)
            .unwrap_or_else(|| format!("text:{}", text_key(text)))
    }

    fn human(&self, text: &str) -> Option<Row> {
        if text.trim().is_empty() {
            return None;
        }
        let turn = self.turn_id(text);
        let component = human_component(&turn, text);
        Some(self.base(Cls::Human, Speaker::User, turn, component, text))
    }

    fn agent(&self, answer: &str, stop_reason: Option<&str>) -> Row {
        let turn = self.turn_id(answer);
        let mut row = self.base(Cls::Final, Speaker::Agent, turn.clone(), turn, answer);
        row.model = self.model.clone().or_else(|| self.ctx.model.clone());
        row.effort = self.effort.clone().or_else(|| self.ctx.effort.clone());
        row.account = self.account.clone().or_else(|| self.ctx.account.clone());
        row.stop_reason = stop_reason.map(str::to_owned);
        row
    }

    fn last(&self, answer: &str, stop_reason: Option<&str>) -> Option<Row> {
        (!answer.trim().is_empty()).then(|| self.agent(answer, stop_reason))
    }

    /// An interrupt keeps whatever text the payload carries, even none.
    fn interrupt(&self, text: &str) -> Option<Row> {
        Some(self.agent(text, Some("cancelled")))
    }
}

/// Transcript turns use the same raw text, session fallback and key construction as hooks.
pub(crate) fn imported(
    ctx: &SessionContext,
    harness: &'static str,
    ts: String,
    draft: crate::transcript_import::Draft<'_>,
    parse_notice: crate::transcript_import::NoticeParser,
) -> Option<Row> {
    let builder = Builder {
        ctx,
        harness,
        ts,
        turn: (!draft.turn_id.is_empty()).then_some(draft.turn_id),
        provider_session_id: (!draft.provider_session_id.is_empty())
            .then_some(draft.provider_session_id),
        model: draft.model.map(str::to_string),
        effort: draft.effort.map(str::to_lowercase),
        account: None,
    };
    let mut row = if draft.cls == "human" {
        builder.human(draft.text)?
    } else if draft.stop_reason == Some("cancelled") {
        builder.interrupt(draft.text)?
    } else {
        builder.last(draft.text, draft.stop_reason)?
    };
    row.provider_msg_id = draft.provider_msg_id.map(str::to_owned);
    row.capture = "import".into();
    row.incomplete = draft.incomplete.then_some(true);
    if row.cls == Cls::Human
        && let Some((id, body)) = parse_notice(&row.text)
    {
        notice(&mut row, id.as_deref(), &body);
    }
    row.valid_target().then_some(())?;
    row.prepare();
    Some(row)
}

/// A mailbox body is keyed by transport identity, independently of the turn.
pub fn mail(
    ctx: &SessionContext,
    harness: &'static str,
    provider: Option<&str>,
    turn: Option<&str>,
    message_id: &str,
    sender: Option<&str>,
    text: &str,
) -> Row {
    let builder = Builder {
        ctx,
        harness,
        provider_session_id: provider,
        turn,
        ts: format_ts(Timestamp::now().as_millisecond()),
        model: None,
        effort: None,
        account: None,
    };
    let speaker = if sender.is_some() {
        Speaker::User
    } else {
        Speaker::Agent
    };
    let mut row = builder.base(
        Cls::Peer,
        speaker,
        builder.turn_id(text),
        message_id.into(),
        text,
    );
    row.who = sender.map(str::to_owned);
    row.source = Source {
        kind: "mailbox".into(),
        msg_id: Some(message_id.into()),
    };
    if speaker == Speaker::Agent {
        row.model = ctx.model.clone();
        row.effort = ctx.effort.clone();
        row.account = ctx.account.clone();
    }
    row
}

/// Reclassify a provider prompt identified by the session's notice parser.
pub fn notice(row: &mut Row, id: Option<&str>, body: &str) {
    let id = id.unwrap_or(&row.turn_id).to_owned();
    row.cls = Cls::Notice;
    row.id = dedup_id(
        &row.harness,
        row.provider_session_id
            .as_deref()
            .unwrap_or(&row.session_id),
        &id,
        row.cls,
    );
    row.source = Source {
        kind: "notice".into(),
        msg_id: Some(id),
    };
    row.text = body.into();
}
