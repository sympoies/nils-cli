//! Identifier-only evidence of lifecycle operations performed on a managed record.
use crate::SessionRecord;
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "agent-session.provider-continuity.v1";
const KEY: &str = "provider_continuity";
// Conversations of links that a switch back dropped. Not for the relay.
const DROPPED_KEY: &str = "provider_continuity_dropped";
const MAX_LINKS: usize = 16;
// Number.MAX_SAFE_INTEGER in the JavaScript relay.
const MAX_SAFE_EPOCH: i64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Clear,
    Restart,
    Resume,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Link {
    kind: Kind,
    from_incarnation: String,
    to_incarnation: String,
    from_conversation: String,
    to_conversation: String,
    at_epoch: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderContinuity {
    schema_version: String,
    provider: String,
    links: Vec<Link>,
}

fn valid_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn endpoint(record: &SessionRecord) -> Option<(&str, &str)> {
    let incarnation = &record.runtime.as_ref()?.launch_id;
    let resume = record.provider_resume.as_ref()?;
    (matches!(record.agent.as_str(), "claude" | "codex")
        && resume.provider == record.agent
        && valid_id(incarnation)
        && valid_id(&resume.session_id))
    .then_some((incarnation, &resume.session_id))
}

fn valid_link(link: &Link) -> bool {
    [
        &link.from_incarnation,
        &link.to_incarnation,
        &link.from_conversation,
        &link.to_conversation,
    ]
    .into_iter()
    .all(|id| valid_id(id))
        && (0..=MAX_SAFE_EPOCH).contains(&link.at_epoch)
        && match link.kind {
            Kind::Clear => link.from_conversation != link.to_conversation,
            Kind::Restart | Kind::Resume => link.from_conversation == link.to_conversation,
        }
}

fn retained(record: &SessionRecord) -> Option<ProviderContinuity> {
    let (incarnation, conversation) = endpoint(record)?;
    let proof: ProviderContinuity = serde_json::from_value(record.extra.get(KEY)?.clone()).ok()?;
    let last = proof.links.last()?;
    (proof.schema_version == SCHEMA
        && proof.provider == record.agent
        && proof.links.len() <= MAX_LINKS
        && proof.links.iter().all(valid_link)
        && proof.links.windows(2).all(|pair| {
            pair[0].to_incarnation == pair[1].from_incarnation
                && pair[0].to_conversation == pair[1].from_conversation
                && pair[0].at_epoch <= pair[1].at_epoch
        })
        && last.to_incarnation == incarnation
        && last.to_conversation == conversation)
        .then_some(proof)
}

pub(crate) fn restarted(record: &SessionRecord) -> bool {
    retained(record).is_some_and(|proof| {
        proof
            .links
            .last()
            .is_some_and(|link| matches!(link.kind, Kind::Restart))
    })
}

pub(crate) fn projection(record: &SessionRecord, status: &str) -> Option<ProviderContinuity> {
    (status == "running").then(|| retained(record)).flatten()
}

/// The conversations of dropped links. They count only with a valid chain.
fn dropped(record: &SessionRecord) -> Vec<String> {
    retained(record)
        .and_then(|_| serde_json::from_value(record.extra.get(DROPPED_KEY)?.clone()).ok())
        .filter(|ids: &Vec<String>| ids.len() <= MAX_LINKS && ids.iter().all(|id| valid_id(id)))
        .unwrap_or_default()
}

/// The conversations that the retained and the dropped links lead away from.
pub(crate) fn earlier_conversations(record: &SessionRecord) -> Vec<String> {
    let links = retained(record).into_iter().flat_map(|proof| proof.links);
    let mut earlier = dropped(record);
    earlier.extend(links.map(|link| link.from_conversation));
    earlier
}

/// Call only at an owned lifecycle mutation, an observed same-runtime `clear`
/// hook, or a rebind that a clear receipt proves, under its record lock. Other
/// observations and rebinds of a provider identity never call this function.
pub(crate) fn append(previous: &SessionRecord, next: &mut SessionRecord, kind: Kind) {
    let endpoints = endpoint(previous).zip(endpoint(next));
    let proof = endpoints.and_then(
        |((from_incarnation, from_conversation), (to_incarnation, to_conversation))| {
            if previous.id != next.id || previous.agent != next.agent {
                return None;
            }
            let mut proof = retained(previous).unwrap_or_else(|| ProviderContinuity {
                schema_version: SCHEMA.into(),
                provider: previous.agent.clone(),
                links: Vec::new(),
            });
            let link = Link {
                kind,
                from_incarnation: from_incarnation.into(),
                to_incarnation: to_incarnation.into(),
                from_conversation: from_conversation.into(),
                to_conversation: to_conversation.into(),
                at_epoch: jiff::Timestamp::now()
                    .as_second()
                    .max(proof.links.last().map_or(0, |link| link.at_epoch)),
            };
            if !valid_link(&link) {
                return None;
            }
            let mut dropped = dropped(previous);
            // The relay refuses a chain that enters a conversation twice.
            if link.from_conversation != link.to_conversation
                && let Some(last_visit) = proof.links.iter().rposition(|old| {
                    [&old.from_conversation, &old.to_conversation].contains(&&link.to_conversation)
                })
            {
                let links = proof.links.drain(..=last_visit);
                dropped.extend(links.map(|old| old.from_conversation));
            }
            proof.links.push(link);
            dropped.retain(|id| {
                proof
                    .links
                    .iter()
                    .all(|link| ![&link.from_conversation, &link.to_conversation].contains(&id))
            });
            dropped.dedup();
            dropped.drain(..dropped.len().saturating_sub(MAX_LINKS));
            let excess = proof.links.len().saturating_sub(MAX_LINKS);
            proof.links.drain(..excess);
            Some((proof, dropped))
        },
    );
    next.extra.remove(KEY);
    next.extra.remove(DROPPED_KEY);
    if let Some((proof, dropped)) = proof {
        if !dropped.is_empty() {
            next.extra.insert(DROPPED_KEY.into(), dropped.into());
        }
        next.extra.insert(
            KEY.into(),
            serde_json::to_value(proof).expect("continuity serialization"),
        );
    }
}

#[cfg(test)]
#[path = "provider_continuity_contract_tests.rs"]
pub(crate) mod tests;
