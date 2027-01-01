//! Shared GitHub ledger snapshot and ordered provider comment reads.

use std::{collections::BTreeSet, ffi::OsString};

use super::{
    publisher::{self, PublisherProvenance, RepositoryScope},
    schema_err,
};
use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::error::ForgeError;
use crate::ops::review_state;
use crate::provider::ProviderContext;

pub(super) const MAX_REVIEW_STATE_PAGES: usize = 100;
pub(super) const MAX_REVIEW_STATE_PAGE_BYTES: usize = 8 * 1024 * 1024;
const GITHUB_REVIEW_STATE_COMMENTS_QUERY: &str = "query($owner: String!, $name: String!, $pr: Int!, $after: String) { viewer { login } repository(owner: $owner, name: $name) { id owner { id } pullRequest(number: $pr) { comments(first: 100, after: $after) { totalCount nodes { fullDatabaseId lastEditedAt author { login } authorAssociation body createdAt } pageInfo { hasNextPage endCursor } } } } }";

#[derive(Debug, Clone)]
pub(crate) struct ReviewLoopStateView {
    pub(crate) viewer_login: String,
    pub chain: review_state::ReviewStateChain,
    pub publisher_provenance: Option<PublisherProvenance>,
    pub created_at: std::collections::BTreeMap<String, String>,
    pub tip_created_at: Option<String>,
    pub handoff_created_at: Option<String>,
    /// Raw bodies of the privileged comments this chain was parsed from. Needed
    /// to answer presentation questions the chain deliberately cannot, such as
    /// whether a delivery outcome was already posted alongside the tip record.
    pub trusted_comment_bodies: Vec<String>,
}

pub(crate) fn read_review_loop_state_view<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
) -> Result<ReviewLoopStateView, ForgeError> {
    review_loop_state_view(runner, ctx, repository, number, false)
}

pub(crate) fn read_handoff_state_view<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
) -> Result<ReviewLoopStateView, ForgeError> {
    review_loop_state_view(runner, ctx, repository, number, true).map_err(|error| {
        match error.kind() {
            "backend_error" | "review_state_snapshot_incomplete" => ledger_unavailable(),
            _ => error,
        }
    })
}

fn review_loop_state_view<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
    inspecting_handoff: bool,
) -> Result<ReviewLoopStateView, ForgeError> {
    let snapshot =
        read_review_state_after(runner, ctx, repository, number, None, inspecting_handoff)?;
    let mut created_at = std::collections::BTreeMap::new();
    for comment in &snapshot.trusted_comments {
        if let Ok(Some(record)) = review_state::parse_state_marker(&comment.body) {
            created_at
                .entry(record.record_digest)
                .or_insert_with(|| comment.created_at.clone());
        }
    }
    let tip_created_at = snapshot
        .chain
        .tip_digest
        .as_ref()
        .and_then(|tip| created_at.get(tip))
        .cloned();
    let handoff_created_at = snapshot
        .chain
        .records
        .iter()
        .rev()
        .find(|r| {
            matches!(
                r.payload,
                review_state::ReviewStatePayload::ReviewHandoff { .. }
            )
        })
        .and_then(|record| created_at.get(&record.record_digest))
        .cloned();
    let trusted_comment_bodies = snapshot
        .trusted_comments
        .iter()
        .map(|comment| comment.body.clone())
        .collect();
    Ok(ReviewLoopStateView {
        viewer_login: snapshot.viewer_login,
        chain: snapshot.chain,
        publisher_provenance: snapshot.publisher_provenance,
        created_at,
        tip_created_at,
        handoff_created_at,
        trusted_comment_bodies,
    })
}

#[derive(Debug, Clone)]
pub(super) struct ReviewStateSnapshot {
    pub(super) chain: review_state::ReviewStateChain,
    pub(super) repository_scope: Option<RepositoryScope>,
    pub(super) publisher_provenance: Option<PublisherProvenance>,
    pub(super) trusted_comments: Vec<ReviewStateComment>,
    pub(super) viewer_login: String,
    pub(super) end_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ReviewStateComment {
    pub(super) author: Option<String>,
    pub(super) body: String,
    pub(super) created_at: String,
    pub(super) comment_id: Option<u64>,
    pub(super) unedited: bool,
}

#[derive(Clone, Copy)]
pub(super) enum OwnershipKind {
    Handoff,
    Transfer,
}

pub(super) struct OwnershipMarker {
    pub(super) digest: String,
    pub(super) verified_previous_digest: Option<String>,
    pub(super) author: Option<String>,
    pub(super) kind: OwnershipKind,
    pub(super) replay_candidate: bool,
    pub(super) comment_id: Option<u64>,
}

impl ReviewStateComment {
    fn replay_candidate(&self) -> bool {
        self.unedited && self.comment_id.is_some()
    }

    pub(super) fn ownership_marker(
        &self,
        repository: &str,
        number: u64,
    ) -> Option<OwnershipMarker> {
        let record = review_state::parse_state_marker(&self.body).ok()??;
        if record.repository != repository || record.pr != number {
            return None;
        }
        let kind = match record.payload {
            review_state::ReviewStatePayload::ReviewCoordinatorTransfer { .. } => {
                OwnershipKind::Transfer
            }
            review_state::ReviewStatePayload::ReviewHandoff { .. } => OwnershipKind::Handoff,
            _ => return None,
        };
        let verified_previous_digest = if record.schema == review_state::REVIEW_STATE_SCHEMA
            && record
                .compute_digest()
                .is_ok_and(|digest| digest == record.record_digest)
        {
            record.previous_digest
        } else {
            None
        };
        Some(OwnershipMarker {
            digest: record.record_digest,
            verified_previous_digest,
            author: self.author.clone(),
            kind,
            replay_candidate: self.replay_candidate(),
            comment_id: self.comment_id,
        })
    }
}

pub(super) struct LedgerComments {
    pub(super) trusted: Vec<ReviewStateComment>,
    pub(super) candidates: Vec<(usize, ReviewStateComment)>,
    pub(super) ownership: Vec<OwnershipMarker>,
}

pub(super) struct ReviewStatePage {
    total_count: Option<usize>,
    readable_count: usize,
    // Candidate positions count preceding trusted comments, preserving provider order.
    candidates: Vec<(usize, ReviewStateComment)>,
    repository_scope: Option<RepositoryScope>,
    pub(super) trusted_comments: Vec<ReviewStateComment>,
    pub(super) viewer_login: String,
    pub(super) has_next_page: bool,
    pub(super) end_cursor: Option<String>,
}

pub(super) fn read_review_state_snapshot<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
) -> Result<ReviewStateSnapshot, ForgeError> {
    read_review_state_after(runner, ctx, repository, number, None, false)
}

pub(super) fn read_review_state_after<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
    previous: Option<&ReviewStateSnapshot>,
    inspecting_handoff: bool,
) -> Result<ReviewStateSnapshot, ForgeError> {
    let mut cursor = previous.and_then(|s| s.end_cursor.clone());
    let mut comments = LedgerComments {
        trusted: previous
            .map(|s| s.trusted_comments.clone())
            .unwrap_or_default(),
        candidates: Vec::new(),
        ownership: Vec::new(),
    };
    let mut readable_count = 0;
    let mut seen_cursors = BTreeSet::new();
    let mut viewer_login = previous.map(|s| s.viewer_login.clone());
    let mut repository_scope = previous.and_then(|s| s.repository_scope.clone());

    for page_index in 0..MAX_REVIEW_STATE_PAGES {
        let output = runner.run(&build_github_review_state_comments_page_call(
            ctx,
            repository,
            number,
            cursor.as_deref(),
        ))?;
        let page = parse_review_state_page(&output)?;
        readable_count += page.readable_count;
        if inspecting_handoff && !page.has_next_page && page.total_count != Some(readable_count) {
            return Err(ledger_unavailable());
        }
        if viewer_login
            .as_deref()
            .is_some_and(|viewer| viewer != page.viewer_login)
        {
            return Err(ForgeError::validation(
                schema_err(),
                "review_state_conflict",
                "the authenticated viewer changed while reading review transaction state",
                None,
            ));
        }
        viewer_login.get_or_insert(page.viewer_login);
        if page_index == 0 && previous.is_none() {
            repository_scope = page.repository_scope;
        } else if repository_scope != page.repository_scope {
            repository_scope = None;
        }
        for (offset, comment) in page.candidates {
            if let Some(marker) = comment.ownership_marker(repository, number) {
                comments.ownership.push(marker);
            }
            if comment.replay_candidate() {
                comments
                    .candidates
                    .push((comments.trusted.len() + offset, comment));
            }
        }
        comments.trusted.extend(page.trusted_comments);
        if !page.has_next_page {
            let publishers = publisher::Publishers::read(
                runner,
                ctx,
                repository,
                number,
                repository_scope.as_ref(),
                &mut comments,
                inspecting_handoff,
            )?;
            let trusted_comments = comments.trusted;
            let chain = review_state::parse_chain(
                trusted_comments.iter().map(|comment| comment.body.as_str()),
                repository,
                number,
            )?;
            let mut snapshot = ReviewStateSnapshot {
                chain,
                repository_scope: repository_scope.clone(),
                publisher_provenance: None,
                trusted_comments,
                viewer_login: viewer_login.unwrap_or_default(),
                end_cursor: page.end_cursor,
            };
            snapshot.publisher_provenance = publisher::verify_publishers(
                &publishers,
                &snapshot,
                inspecting_handoff,
                comments.ownership,
            )?;
            return Ok(snapshot);
        }
        let next = page.end_cursor.ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state comment pagination is missing endCursor",
                Some(format!("page={}", page_index + 1)),
            )
        })?;
        if !seen_cursors.insert(next.clone()) {
            return Err(ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state comment pagination repeated a cursor",
                Some(format!("page={}; cursor={next}", page_index + 1)),
            ));
        }
        cursor = Some(next);
    }
    Err(ForgeError::validation(
        schema_err(),
        "review_state_snapshot_incomplete",
        "review-state comment pagination exceeded the safety page limit",
        Some(format!("max_pages={MAX_REVIEW_STATE_PAGES}")),
    ))
}

fn ledger_unavailable() -> ForgeError {
    ForgeError::unavailable(
        "cli.forge-cli.pr.review-handoff.v1",
        "review_ledger_unavailable",
        "could not read a complete set of pull request comments for handoff inspection",
        None,
    )
}

pub(super) fn parse_review_state_page(
    output: &crate::backend::BackendSuccess,
) -> Result<ReviewStatePage, ForgeError> {
    if output.stdout.len() > MAX_REVIEW_STATE_PAGE_BYTES {
        return Err(ForgeError::validation(
            schema_err(),
            "review_state_snapshot_incomplete",
            "a review-state comment page exceeds the safety byte limit",
            Some(format!(
                "page_bytes={}; max_bytes={MAX_REVIEW_STATE_PAGE_BYTES}",
                output.stdout.len()
            )),
        ));
    }
    let value: serde_json::Value = serde_json::from_str(output.stdout.trim()).map_err(|error| {
        ForgeError::software(
            schema_err(),
            "review-state comment response is invalid JSON",
            Some(error.to_string()),
        )
    })?;
    if value
        .get("errors")
        .and_then(|errors| errors.as_array())
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(ForgeError::validation(
            schema_err(),
            "review_state_snapshot_incomplete",
            "GitHub returned partial review-state comment data",
            None,
        ));
    }
    let viewer_login = value
        .pointer("/data/viewer/login")
        .and_then(|item| item.as_str())
        .filter(|item| !item.is_empty())
        .ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state comments are missing the authenticated viewer",
                None,
            )
        })?
        .to_string();
    let comments = value
        .pointer("/data/repository/pullRequest/comments")
        .ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state response is missing pull-request comments",
                None,
            )
        })?;
    let nodes = comments
        .get("nodes")
        .and_then(|item| item.as_array())
        .ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state response is missing comment nodes",
                None,
            )
        })?;
    let mut readable_count = 0;
    let mut trusted_comments = Vec::new();
    let mut candidates = Vec::new();
    for node in nodes {
        let Some(body) = node.get("body").and_then(|v| v.as_str()) else {
            continue;
        };
        readable_count += 1;
        let author = node.pointer("/author/login").and_then(|item| item.as_str());
        let association = node.get("authorAssociation").and_then(|item| item.as_str());
        let trusted = author
            .is_some_and(|author| github_comment_author_is_viewer(author, &viewer_login))
            || matches!(association, Some("OWNER" | "MEMBER" | "COLLABORATOR"));
        if !trusted && !body.contains(review_state::STATE_MARKER_OPEN) {
            continue;
        }
        let comment = ReviewStateComment {
            author: author.filter(|login| !login.is_empty()).map(str::to_owned),
            body: body.to_string(),
            comment_id: node.get("fullDatabaseId").and_then(|id| {
                id.as_u64()
                    .or_else(|| id.as_str()?.parse().ok())
                    .filter(|id| *id > 0)
            }),
            unedited: node
                .get("lastEditedAt")
                .is_some_and(serde_json::Value::is_null),
            created_at: node
                .get("createdAt")
                .and_then(|item| item.as_str())
                .unwrap_or_default()
                .to_string(),
        };
        // Non-member markers are candidates for provider-backed handoff
        // recovery only. Do not parse ordinary candidate text as a trusted
        // exemption or let it deny service to a legitimate observation.
        if body.contains(review_state::STATE_MARKER_OPEN)
            && let Ok(Some(row)) = review_state::parse_state_marker(body)
            && let Some(proof) = row.tier.as_ref().and_then(|tier| tier.exemption.as_ref())
            && (!comment.unedited
                || author.is_none_or(|login| {
                    review_state::sha256_digest(login.to_ascii_lowercase().as_bytes())
                        != proof.owner_digest
                }))
        {
            if !trusted {
                continue;
            }
            return Err(ForgeError::validation(
                schema_err(),
                "review_exception_writer_mismatch",
                "an exemption must be an unedited observation by the recorded owner",
                None,
            ));
        }
        if trusted {
            trusted_comments.push(comment);
        } else {
            candidates.push((trusted_comments.len(), comment));
        }
    }
    let page_info = comments.get("pageInfo").ok_or_else(|| {
        ForgeError::validation(
            schema_err(),
            "review_state_snapshot_incomplete",
            "review-state response is missing pageInfo",
            None,
        )
    })?;
    let has_next_page = page_info
        .get("hasNextPage")
        .and_then(|item| item.as_bool())
        .ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_snapshot_incomplete",
                "review-state pageInfo is missing hasNextPage",
                None,
            )
        })?;
    let end_cursor = page_info
        .get("endCursor")
        .and_then(|item| item.as_str())
        .filter(|item| !item.is_empty())
        .map(str::to_string);
    Ok(ReviewStatePage {
        total_count: comments["totalCount"]
            .as_u64()
            .and_then(|n| n.try_into().ok()),
        readable_count,
        candidates,
        repository_scope: value
            .pointer("/data/repository")
            .and_then(RepositoryScope::parse),
        trusted_comments,
        viewer_login,
        has_next_page,
        end_cursor,
    })
}

fn github_comment_author_is_viewer(author: &str, viewer: &str) -> bool {
    author == viewer
        || viewer
            .strip_suffix("[bot]")
            .is_some_and(|canonical| !canonical.is_empty() && author == canonical)
}

pub(super) fn build_github_review_state_comments_call(
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
) -> BackendCall {
    build_github_review_state_comments_page_call(ctx, repository, number, None)
}

fn build_github_review_state_comments_page_call(
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
    after: Option<&str>,
) -> BackendCall {
    let (owner, name) = repository.split_once('/').unwrap_or((repository, ""));
    let mut argv = vec![OsString::from("api"), OsString::from("graphql")];
    ctx.push_github_api_hostname(&mut argv);
    argv.extend([
        OsString::from("-f"),
        OsString::from(format!("query={GITHUB_REVIEW_STATE_COMMENTS_QUERY}")),
        OsString::from("-f"),
        OsString::from(format!("owner={owner}")),
        OsString::from("-f"),
        OsString::from(format!("name={name}")),
        OsString::from("-F"),
        OsString::from(format!("pr={number}")),
    ]);
    if let Some(after) = after {
        argv.extend([
            OsString::from("-f"),
            OsString::from(format!("after={after}")),
        ]);
    }
    BackendCall::new(BackendProgram::Gh, argv)
}
