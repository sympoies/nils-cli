//! Publisher attribution for the records selected by the existing ledger reader.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
};

use nils_common::forge_identity::{
    ReviewHandoffPublisher, ReviewHandoffPublishers, Target, review_handoff_publishers,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::state_reader::{
    LedgerComments, MAX_REVIEW_STATE_PAGE_BYTES, MAX_REVIEW_STATE_PAGES, OwnershipKind,
    OwnershipMarker, ReviewStateComment, ReviewStateSnapshot,
};
use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::error::ForgeError;
use crate::ops::{pr_review_handoff, review_state};
use crate::provider::{Provider, ProviderContext};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RepositoryScope {
    id: String,
    owner_id: String,
}

impl RepositoryScope {
    pub(super) fn parse(repository: &Value) -> Option<Self> {
        Some(Self {
            id: node_id(repository.get("id")?)?,
            owner_id: node_id(repository.pointer("/owner/id")?)?,
        })
    }
}

fn node_id(value: &Value) -> Option<String> {
    let id = value.as_str()?;
    (!id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-/=".contains(&b))
        && !nils_common::redact::token_secret_regex().is_match(id))
    .then(|| id.to_owned())
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PublisherProvenance {
    schema_version: &'static str,
    repository: String,
    repository_id: Option<String>,
    records: Vec<PublisherEvidence>,
}

#[derive(Debug, Clone, Serialize)]
struct PublisherEvidence {
    record_digest: String,
    comment_id: Option<u64>,
    installation_id: Option<u64>,
    installation_status: &'static str,
    #[serde(flatten)]
    attribution: Attribution,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "publisher", rename_all = "snake_case")]
enum Attribution {
    Available {
        actor_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        app_id: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor_type: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        installation_basis: Option<InstallationBasis>,
    },
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
struct InstallationBasis {
    kind: &'static str,
    app_id: u64,
    repository_owner_id: String,
}

#[derive(Deserialize)]
struct IssueComment {
    user: Option<Actor>,
    // Require the field. Only an explicit null establishes no App attribution.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    performed_via_github_app: Option<App>,
    created_at: String,
    updated_at: String,
    body: String,
}

#[derive(Deserialize)]
struct Actor {
    id: u64,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct App {
    id: u64,
}

enum MarkerPublisher {
    Unbound,
    Outsider,
    Unverified,
}

pub(super) struct Publishers<'a> {
    repository: String,
    scope: Option<&'a RepositoryScope>,
    configured: Option<ReviewHandoffPublishers>,
    comments: BTreeMap<u64, Option<IssueComment>>,
}

impl<'a> Publishers<'a> {
    pub(super) fn read<R: BackendRunner>(
        runner: &R,
        ctx: &ProviderContext,
        repository: &str,
        number: u64,
        scope: Option<&'a RepositoryScope>,
        ledger: &mut LedgerComments,
        include_provenance: bool,
    ) -> Result<Self, ForgeError> {
        let LedgerComments {
            trusted,
            candidates,
            ownership,
        } = ledger;
        let target = Target::new(&ctx.host, repository).ok();
        let configured = match &target {
            Some(target) => review_handoff_publishers(target).map_err(|_| unavailable())?,
            None => None,
        };
        let require = configured.as_ref().is_some_and(|policy| policy.require);
        let mut result = Self {
            repository: target.map_or_else(
                || format!("{}/{repository}", ctx.host),
                |target| target.key(),
            ),
            scope,
            configured,
            comments: BTreeMap::new(),
        };
        if result.binding().is_some() {
            let mut ids = BTreeSet::new();
            if include_provenance || require {
                ids.extend(
                    trusted
                        .iter()
                        .filter(|c| c.unedited && c.body.contains(review_state::STATE_MARKER_OPEN))
                        .filter_map(|c| c.comment_id),
                );
            }
            ids.extend(candidates.iter().filter_map(|(_, c)| c.comment_id));
            // Edited markers need identity evidence but never enter the replay candidates.
            ids.extend(ownership.iter().filter_map(|marker| marker.comment_id));
            let comments = read_issue_comments(runner, ctx, repository, number, &ids);
            result.comments = comments.unwrap_or_default();
        }
        result.select_candidates(ledger, repository, number)?;
        Ok(result)
    }

    fn select_candidates(
        &self,
        ledger: &mut LedgerComments,
        repository: &str,
        number: u64,
    ) -> Result<(), ForgeError> {
        let LedgerComments {
            trusted,
            candidates,
            ..
        } = ledger;
        if self.binding().is_some() && !candidates.is_empty() {
            let mut original = std::mem::take(trusted).into_iter();
            let mut preceding = 0;
            for (index, comment) in candidates.drain(..) {
                if self.attribution(&comment).is_some() {
                    trusted.extend(original.by_ref().take(index - preceding));
                    preceding = index;
                    trusted.push(comment);
                } else if !matches!(
                    self.marker_publisher(comment.comment_id),
                    MarkerPublisher::Outsider
                ) && comment.ownership_marker(repository, number).is_none()
                {
                    // Only ownership markers get a decision after replay.
                    return Err(unavailable());
                }
            }
            trusted.extend(original);
        }
        Ok(())
    }

    fn row(&self, id: Option<u64>) -> Option<&IssueComment> {
        self.comments.get(&id?)?.as_ref()
    }

    fn marker_publisher(&self, id: Option<u64>) -> MarkerPublisher {
        let Some((_, policy)) = self.binding() else {
            return MarkerPublisher::Unbound;
        };
        match self.row(id).and_then(|row| row.allowed_publisher(policy)) {
            Some(false) => MarkerPublisher::Outsider,
            Some(true) | None => MarkerPublisher::Unverified,
        }
    }

    fn binding(&self) -> Option<(&RepositoryScope, &ReviewHandoffPublishers)> {
        self.scope
            .zip(self.configured.as_ref())
            .filter(|(scope, policy)| scope.id == policy.repository_id)
    }

    fn attribution(&self, comment: &ReviewStateComment) -> Option<Attribution> {
        let (scope, policy) = self.binding()?;
        let provider = self.row(comment.comment_id)?;
        verify_publisher(scope, policy, comment, provider)
    }
}

#[derive(Clone, Copy)]
enum Retained {
    Empty,
    WithoutActiveAssignment,
    WithActiveAssignment,
}

// This check can refuse a read. Only verified attribution can admit a candidate.
fn check_ownership_marker(
    marker: &OwnershipMarker,
    publisher: MarkerPublisher,
    ledger: Retained,
    retained: &BTreeSet<&String>,
    stale: &BTreeSet<&String>,
    authors: &BTreeSet<&String>,
    include_provenance: bool,
) -> Result<(), ForgeError> {
    use MarkerPublisher::*;
    use OwnershipKind::*;
    use Retained::*;

    if retained.contains(&marker.digest) || stale.contains(&marker.digest) {
        return Ok(());
    }
    let deleted = marker.author.is_none();
    let uncertain =
        authors.is_empty() || marker.author.as_ref().is_none_or(|a| authors.contains(a));
    let refuse = match (marker.kind, ledger, publisher) {
        // A deleted account can have a placeholder REST identity.
        (Transfer, _, _) if deleted => true,
        (Handoff, Empty, Unbound | Outsider) => include_provenance,
        (Handoff, Empty, Unverified) => include_provenance || marker.replay_candidate,
        (Transfer, Empty, Unbound | Outsider) => false,
        (Transfer, Empty, Unverified) => true,
        (_, _, Outsider) => deleted && include_provenance,
        (Handoff, WithoutActiveAssignment, _) if include_provenance => true,
        (Handoff, _, Unbound) => include_provenance && uncertain,
        (Transfer, _, Unbound) => uncertain,
        // Even a detached valid record can cause a replay conflict when verified.
        (_, _, Unverified) => marker.valid_digest || uncertain,
    };
    if refuse { Err(unavailable()) } else { Ok(()) }
}

pub(super) fn verify_publishers(
    publishers: &Publishers<'_>,
    snapshot: &ReviewStateSnapshot,
    include_provenance: bool,
    candidates: Vec<OwnershipMarker>,
) -> Result<Option<PublisherProvenance>, ForgeError> {
    let chain = &snapshot.chain;
    let require = publishers
        .configured
        .as_ref()
        .is_some_and(|policy| policy.require);
    // A live transfer changes only the coordinator. The latest handoff still
    // carries both ending flags and remains part of the provenance history.
    let handoff = pr_review_handoff::latest(chain);
    let need_provenance = (include_provenance || require) && handoff.is_some();
    let ledger = if chain.records.is_empty() {
        Retained::Empty
    } else if handoff.is_some_and(|h| !h.surrendered && h.returned_reason.is_none()) {
        Retained::WithActiveAssignment
    } else {
        Retained::WithoutActiveAssignment
    };
    if candidates.is_empty() && !need_provenance {
        return Ok(None);
    }

    // Use the same first retained comment that supplies the reader's timestamps.
    // A later copy of the same marker cannot replace that comment's provenance.
    let mut first_by_digest = BTreeMap::new();
    for comment in &snapshot.trusted_comments {
        if let Ok(Some(record)) = review_state::parse_state_marker(&comment.body) {
            first_by_digest
                .entry(record.record_digest)
                .or_insert(comment);
        }
    }
    if !candidates.is_empty() {
        let retained: BTreeSet<_> = chain.records.iter().map(|r| &r.record_digest).collect();
        let ignored: BTreeSet<_> = chain.ignored_stale_records.iter().collect();
        let authors: BTreeSet<_> = retained
            .iter()
            .filter_map(|digest| first_by_digest.get(*digest)?.author.as_ref())
            .collect();
        for marker in candidates {
            check_ownership_marker(
                &marker,
                publishers.marker_publisher(marker.comment_id),
                ledger,
                &retained,
                &ignored,
                &authors,
                include_provenance,
            )?;
        }
    }
    if !need_provenance {
        return Ok(None);
    }
    let records = chain
        .records
        .iter()
        .map(|record| {
            let observed = first_by_digest.get(&record.record_digest).copied();
            let comment_id = observed.and_then(|comment| comment.comment_id);
            let attribution = observed
                .and_then(|comment| publishers.attribution(comment))
                .unwrap_or(Attribution::Unavailable);
            PublisherEvidence {
                record_digest: record.record_digest.clone(),
                comment_id,
                installation_id: None,
                installation_status: "unavailable",
                attribution,
            }
        })
        .collect::<Vec<_>>();
    if require
        && records
            .iter()
            .any(|row| matches!(row.attribution, Attribution::Unavailable))
    {
        return Err(unavailable());
    }

    Ok(Some(PublisherProvenance {
        schema_version: "forge-cli.review-handoff-publisher.v1",
        repository: publishers.repository.clone(),
        repository_id: publishers.scope.map(|scope| scope.id.clone()),
        records,
    }))
}

impl IssueComment {
    fn allowed_publisher(&self, policy: &ReviewHandoffPublishers) -> Option<bool> {
        let actor = self.user.as_ref()?;
        let allowed = match &self.performed_via_github_app {
            Some(app) => policy.allow.contains(&ReviewHandoffPublisher {
                actor_id: actor.id,
                app_id: app.id,
            }),
            None => actor.kind.as_deref()? == "User" && policy.user_actor_ids.contains(&actor.id),
        };
        if !allowed
            && (policy.user_actor_ids.contains(&actor.id)
                || policy.allow.iter().any(|entry| entry.actor_id == actor.id))
        {
            return None;
        }
        Some(allowed)
    }
}

fn verify_publisher(
    scope: &RepositoryScope,
    policy: &ReviewHandoffPublishers,
    selected: &ReviewStateComment,
    provider: &IssueComment,
) -> Option<Attribution> {
    if !selected.unedited
        || selected.body != provider.body
        || selected.created_at != provider.created_at
        || provider.updated_at != provider.created_at
    {
        return None;
    }
    let actor = provider.user.as_ref()?;
    let actor_id = actor.id;
    let actor_type = match actor.kind.as_deref() {
        Some("Bot") => Some("Bot"),
        Some("User") => Some("User"),
        _ => None,
    };
    let app_id = provider.performed_via_github_app.as_ref().map(|app| app.id);
    let allowed = provider.allowed_publisher(policy)?;
    allowed.then(|| Attribution::Available {
        actor_id,
        app_id,
        actor_type,
        installation_basis: app_id.map(|app_id| InstallationBasis {
            kind: "app_id_and_repository_owner",
            app_id,
            repository_owner_id: scope.owner_id.clone(),
        }),
    })
}

fn read_issue_comments<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    number: u64,
    ids: &BTreeSet<u64>,
) -> Option<BTreeMap<u64, Option<IssueComment>>> {
    let mut matched = BTreeMap::new();
    if ids.is_empty() {
        return Some(matched);
    }
    for page in 1..=MAX_REVIEW_STATE_PAGES {
        let mut argv = vec![OsString::from("api")];
        ctx.push_github_api_hostname(&mut argv);
        argv.push(
            format!("repos/{repository}/issues/{number}/comments?per_page=100&page={page}").into(),
        );
        let call =
            BackendCall::new(BackendProgram::Gh, argv).with_host(Provider::GitHub, &ctx.host);
        let output = runner.run(&call).ok()?;
        if output.stdout.len() > MAX_REVIEW_STATE_PAGE_BYTES {
            return None;
        }
        let rows: Vec<Value> = serde_json::from_str(&output.stdout).ok()?;
        let count = rows.len();
        for row in rows {
            if let Some(id) = row
                .get("id")
                .and_then(Value::as_u64)
                .filter(|id| ids.contains(id))
            {
                match matched.entry(id) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(serde_json::from_value(row).ok());
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        entry.insert(None);
                    }
                }
            }
        }
        if matched.len() == ids.len() || count < 100 {
            return Some(matched);
        }
    }
    None
}

pub(super) fn unavailable() -> ForgeError {
    ForgeError::unavailable(
        "cli.forge-cli.pr.review-handoff.v1",
        "review_publisher_unavailable",
        "the publisher of a review ledger record could not be verified",
        None,
    )
}

#[cfg(test)]
mod ownership_tests;
