//! Claude Code 2.1.354 stdio controls. Never relay a provider error body.
use super::Error;
use crate::structured_runtime::control;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::time::{Duration, timeout};

pub(super) const DEADLINE: Duration = Duration::from_secs(3);
pub(super) const FRAME_LIMIT: u64 = 4 * 1024 * 1024;

pub(super) fn check_version(version: &str) -> Result<(), Error> {
    let mut numbers = version.split('.');
    let mut next = || numbers.next()?.parse::<u32>().ok();
    if let (Some(major), Some(minor), Some(patch)) = (next(), next(), next())
        && numbers.next().is_none()
        && (major, minor, patch) >= (2, 1, 354)
    {
        Ok(())
    } else {
        Err(Error::Version)
    }
}

pub(super) async fn send(
    input: &mut (impl AsyncWrite + Unpin),
    frame: &Value,
) -> Result<(), Error> {
    timeout(DEADLINE, control::write_frame(input, frame))
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Unavailable)
}

pub(super) fn check_session(frame: &Value, id: &str) -> Result<(), Error> {
    if frame.get("session_id").is_some_and(|v| v != id) {
        return Err(Error::Changed);
    }
    Ok(())
}

pub(super) async fn deny(
    input: &mut (impl AsyncWrite + Unpin),
    frame: &Value,
) -> Result<(), Error> {
    let id = frame["request_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Protocol)?;
    if frame["request"]["subtype"] != "can_use_tool" {
        return Err(Error::UnsupportedControl);
    }
    send(
        input,
        &json!({"type":"control_response","response":{
            "subtype":"success","request_id":id,"response":{"behavior":"deny",
            "message":"Permission answers are unavailable in this structured session."}
        }}),
    )
    .await
}

pub(super) fn response<'a>(frame: &'a Value, id: &str) -> Result<&'a Value, Error> {
    let reply = &frame["response"];
    if reply["request_id"] != id {
        return Err(Error::Protocol);
    }
    if reply["subtype"] != "success" {
        return Err(Error::UnsupportedControl);
    }
    Ok(&reply["response"])
}

async fn request(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    session: &str,
    subtype: &str,
) -> Result<Value, Error> {
    let id = uuid::Uuid::new_v4().to_string();
    timeout(DEADLINE, async {
        send(
            input,
            &json!({"type":"control_request","request_id":id,"request":{"subtype":subtype}}),
        )
        .await?;
        loop {
            let mut frame: Value = control::read_frame(output, FRAME_LIMIT)
                .await
                .map_err(|_| Error::Protocol)?;
            check_session(&frame, session)?;
            match frame["type"].as_str() {
                Some("control_response") => {
                    response(&frame, &id)?;
                    return Ok(frame["response"]["response"].take());
                }
                Some("control_request") => deny(input, &frame).await?,
                Some("system" | "control_cancel_request") => {}
                _ => return Err(Error::Protocol),
            }
        }
    })
    .await
    .map_err(|_| Error::Timeout)?
}

pub(super) async fn handshake(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    session: &str,
) -> Result<(), Error> {
    let init = request(input, output, session, "initialize").await?;
    check_version(init["claude_code_version"].as_str().ok_or(Error::Version)?)?;
    let account = &init["account"];
    if !account["subscriptionType"]
        .as_str()
        .is_some_and(|s| !matches!(s.trim(), "" | "none" | "unknown"))
        || ["apiKeySource", "tokenSource"]
            .iter()
            .any(|key| account.get(key).is_some_and(|source| source != "none"))
    {
        return Err(Error::Billing);
    }
    // A custom endpoint does not appear in the account response.
    let settings = request(input, output, session, "get_settings").await?;
    let effective = settings["effective"].as_object().ok_or(Error::Billing)?;
    if effective.contains_key("apiKeyHelper")
        || effective.get("env").is_some_and(|env| {
            !env.is_object()
                || [
                    "ANTHROPIC_BASE_URL",
                    "ANTHROPIC_API_KEY",
                    "ANTHROPIC_AUTH_TOKEN",
                ]
                .iter()
                .any(|key| env.get(key).is_some())
        })
    {
        return Err(Error::Billing);
    }
    Ok(())
}
