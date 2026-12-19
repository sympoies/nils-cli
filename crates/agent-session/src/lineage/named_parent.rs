//! `start --parent`: the parent a start names instead of the calling session
//! (`session-lineage-work-v2`, "Naming a parent at start").

use serde_json::json;

use super::{
    LINEAGE_DEPTH_EXCEEDED, LineageSeed, MAX_DEPTH, STARTER_OPERATOR, SessionRef, VIA_CLI,
};
use crate::{CliContext, CliError};

/// The parent a start names: a session in this state directory, or one on
/// another machine named with both `--parent-machine` and
/// `--parent-created-at`.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct ParentArgs {
    /// Start under this parent: any session for an operator; inside a managed
    /// session only that session itself.
    #[arg(long, value_name = "SESSION", conflicts_with = "no_parent")]
    pub parent: Option<String>,

    /// The parent's machine, for a parent on another machine. Requires
    /// --parent-created-at.
    #[arg(long, value_name = "MACHINE", requires_all = ["parent", "parent_created_at"])]
    pub parent_machine: Option<String>,

    /// The parent's creation time, for a parent on another machine. Requires
    /// --parent-machine.
    #[arg(long, value_name = "TIMESTAMP", requires_all = ["parent", "parent_machine"])]
    pub parent_created_at: Option<String>,
}

impl ParentArgs {
    /// The named parent as a reference, or `None` when no parent is named.
    pub(crate) fn resolve(&self, context: &CliContext) -> Result<Option<SessionRef>, CliError> {
        self.parent
            .as_deref()
            .map(|parent| {
                super::named_ref(
                    context,
                    parent,
                    self.parent_machine.as_deref(),
                    self.parent_created_at.as_deref(),
                )
            })
            .transpose()
    }
}

/// A new session under `parent` may be at most 64 deep. A parent that does
/// not resolve here counts as a root.
pub(crate) fn require_depth_under(
    context: &CliContext,
    parent: &SessionRef,
) -> Result<(), CliError> {
    let depth = super::depth_of(context, parent) + 1;
    if depth > MAX_DEPTH {
        return Err(CliError::usage(
            LINEAGE_DEPTH_EXCEEDED,
            format!("a session lineage is at most {MAX_DEPTH} deep"),
            Some(json!({ "parent": parent.session_id, "depth": depth })),
        ));
    }
    Ok(())
}

/// The lineage of an operator start under `parent`: nothing opened the new
/// session.
pub(super) fn operator_seed(
    context: &CliContext,
    machine: &str,
    parent: SessionRef,
) -> Result<LineageSeed, CliError> {
    require_depth_under(context, &parent)?;
    Ok(LineageSeed::under(
        machine,
        parent,
        STARTER_OPERATOR,
        VIA_CLI,
    ))
}

/// A managed session names only itself: `resolved` is the parent its own
/// start would record.
pub(super) fn require_own(
    named: &SessionRef,
    resolved: Option<&SessionRef>,
) -> Result<(), CliError> {
    let own = resolved.is_some_and(|parent| {
        parent.session_id == named.session_id
            && parent.session_created_at == named.session_created_at
    });
    if own {
        return Ok(());
    }
    Err(super::forbidden(
        super::LINEAGE_SET_PARENT_FORBIDDEN,
        "inside a managed session a start may name only that session as its parent; run as an operator to name another parent",
    ))
}

/// `start --via-console --parent`: the relaying caller may name only itself,
/// which the relay records anyway.
pub(crate) fn require_relay_own(
    context: &CliContext,
    named: Option<&SessionRef>,
) -> Result<(), CliError> {
    let Some(named) = named else {
        return Ok(());
    };
    let caller = crate::non_empty_env("AGENT_SESSION_ID")
        .and_then(|id| crate::load_session_record(context, &id).ok())
        .map(|record| SessionRef::of("", &record));
    require_own(named, caller.as_ref())
}
