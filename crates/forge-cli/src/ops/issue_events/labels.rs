//! Label changes share a timeline shape across GitHub issues and pull requests.

use serde::{Deserialize, Serialize};

use super::{Actor, IssueEventsPayload, error_schema, incomplete};
use crate::error::ForgeError;

pub(super) const QUERY: &str = r#"query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    issueOrPullRequest(number: $number) {
      ... on Issue {
        timelineItems(first: 100, after: $after, itemTypes: [LABELED_EVENT, UNLABELED_EVENT]) {
          nodes { __typename ...added ...removed }
          page_info: pageInfo { has_next_page: hasNextPage end_cursor: endCursor }
        }
      }
      ... on PullRequest {
        timelineItems(first: 100, after: $after, itemTypes: [LABELED_EVENT, UNLABELED_EVENT]) {
          nodes { __typename ...added ...removed }
          page_info: pageInfo { has_next_page: hasNextPage end_cursor: endCursor }
        }
      }
    }
  }
}
fragment added on LabeledEvent { actor { login } label { name } created_at: createdAt }
fragment removed on UnlabeledEvent { actor { login } label { name } created_at: createdAt }
"#;

#[derive(Deserialize, Serialize)]
enum Kind {
    #[serde(rename(deserialize = "LabeledEvent", serialize = "labeled"))]
    Labeled,
    #[serde(rename(deserialize = "UnlabeledEvent", serialize = "unlabeled"))]
    Unlabeled,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
pub(super) struct Node {
    #[serde(rename = "__typename")]
    event: Kind,
    actor: Option<Actor>,
    label: Label,
    created_at: String,
}

#[derive(Serialize)]
pub(super) struct Event {
    event: Kind,
    label: String,
    actor: Option<String>,
    created_at: String,
}

fn permission_denied() -> ForgeError {
    ForgeError::validation(
        error_schema(),
        crate::github_permission::KIND,
        "the GitHub credential cannot read the issue or pull request timeline",
        None,
    )
}

pub(super) fn graphql_error(errors: &serde_json::Value) -> ForgeError {
    for error in errors.as_array().into_iter().flatten() {
        match error["type"].as_str() {
            Some("RATE_LIMITED") => {
                return ForgeError::unavailable(
                    error_schema(),
                    crate::rate_limit::RATE_LIMITED_KIND,
                    "GitHub rate limited the timeline read",
                    None,
                );
            }
            Some("FORBIDDEN") => return permission_denied(),
            _ => {}
        }
    }
    incomplete("GitHub returned GraphQL errors")
}

pub(super) fn provider_error(error: ForgeError) -> ForgeError {
    if matches!(&error, ForgeError::BackendError { detail: Some(detail), .. }
        if crate::github_permission::is_denied(detail) || detail.contains("HTTP 403"))
    {
        return permission_denied();
    }
    error
}

pub(super) fn ordered(nodes: Vec<Node>, label: Option<&str>) -> Result<Vec<Event>, ForgeError> {
    let mut events = Vec::new();
    for node in nodes {
        let at = node
            .created_at
            .parse::<jiff::Timestamp>()
            .map_err(|_| incomplete("GitHub returned an invalid label event timestamp"))?;
        if label.is_none_or(|name| name == node.label.name) {
            events.push((
                at,
                Event {
                    event: node.event,
                    label: node.label.name,
                    actor: node.actor.map(|actor| actor.login),
                    created_at: node.created_at,
                },
            ));
        }
    }
    events.sort_by_key(|(at, _)| *at);
    Ok(events.into_iter().map(|(_, event)| event).collect())
}

pub(super) fn render_text(payload: &IssueEventsPayload<'_, Event>) {
    if payload.events.is_empty() {
        println!(
            "No matching label events for {}#{}",
            payload.repo, payload.number
        );
    }
    for item in &payload.events {
        let event = match item.event {
            Kind::Labeled => "labeled",
            Kind::Unlabeled => "unlabeled",
        };
        let actor = item.actor.as_deref().unwrap_or("unknown");
        println!("{} {event} {} by {actor}", item.created_at, item.label);
    }
}
