//! `lineage set-parent` (`session-lineage-work-v2`, "Changing the parent"):
//! the one command that moves a session's parent.

use std::path::PathBuf;

use clap::ValueHint;
use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use super::{
    Caller, LINEAGE_DEPTH_EXCEEDED, LINEAGE_INVALID, LINEAGE_REVISION_CONFLICT, MAX_DEPTH,
    ROLE_COORDINATOR, SessionRef,
};
use crate::{CliContext, CliError, SessionRecord};

const COMMAND: &str = "lineage-set-parent";
const FORBIDDEN: &str = "lineage-set-parent-forbidden";

/// `lineage set-parent`.
#[derive(Debug, clap::Args)]
pub struct SetParentArgs {
    /// Session whose parent changes.
    #[arg(value_name = "CHILD")]
    pub child: String,

    /// The new parent: a session in this state directory, or one on another
    /// machine named with --parent-machine and --parent-created-at.
    #[arg(long, value_name = "SESSION", required_unless_present = "clear")]
    pub parent: Option<String>,

    /// The new parent's machine, for a parent on another machine. Requires
    /// --parent-created-at.
    #[arg(long, value_name = "MACHINE", requires_all = ["parent", "parent_created_at"])]
    pub parent_machine: Option<String>,

    /// The new parent's creation time, for a parent on another machine.
    /// Requires --parent-machine.
    #[arg(long, value_name = "TIMESTAMP", requires_all = ["parent", "parent_machine"])]
    pub parent_created_at: Option<String>,

    /// Remove the parent: the session becomes a root.
    #[arg(long, conflicts_with = "parent")]
    pub clear: bool,

    /// The session's current parent revision (0 before any change).
    #[arg(long)]
    pub if_revision: u64,

    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: SetParentArgs) -> i32 {
    let format = args.format;
    match set_parent(context, args) {
        Ok(result) => crate::render_single_success(COMMAND, format, &result, render_text),
        Err(error) => crate::render_error(COMMAND, format, error),
    }
}

fn set_parent(context: &CliContext, args: SetParentArgs) -> Result<Value, CliError> {
    crate::validate_id(&args.child)?;
    let caller = super::caller(context, args.capability_file.as_deref())?;
    let parent = args
        .parent
        .as_deref()
        .map(|parent| parent_ref(context, parent, &args))
        .transpose()?;
    // The permission is checked before the lock and again under it, where the
    // parent it names cannot change.
    let child = crate::load_session_record(context, &args.child)?;
    permit(&caller, &child)?;
    if let Some(parent) = &parent {
        check_placement(context, &child, parent)?;
    }
    crate::mutate_session_record(context, &args.child, |record| {
        permit(&caller, record)?;
        if parent.is_some() {
            require_root_for_role(record.role.as_deref())?;
        }
        let Some(lineage) = record.lineage.as_mut() else {
            return Err(super::lineage_invalid(
                "the session has no lineage; it was started before lineage existed",
            ));
        };
        let current = lineage.parent_revision;
        if args.if_revision != current {
            return Err(super::revision_conflict(
                LINEAGE_REVISION_CONFLICT,
                current,
                args.if_revision,
            ));
        }
        lineage.parent = parent.clone();
        lineage.parent_revision = current + 1;
        record.updated_at = jiff::Timestamp::now().to_string();
        Ok(json!({ "session_id": record.id, "lineage": record.lineage }))
    })
}

/// An operator may change any parent; a managed session only the parent of a
/// session whose current parent it is. A root is therefore re-parented by an
/// operator only.
fn permit(caller: &Caller, record: &SessionRecord) -> Result<(), CliError> {
    match caller {
        Caller::Operator => Ok(()),
        Caller::Session { id, created_at }
            if super::parent_of(record).is_some_and(|parent| {
                parent.session_id == *id && parent.session_created_at == *created_at
            }) =>
        {
            Ok(())
        }
        Caller::Session { .. } => Err(super::forbidden(
            FORBIDDEN,
            "only an operator or the session's current parent may change its parent",
        )),
    }
}

/// A coordinator never has a parent. A domain coordinator follows the
/// operator rules, as a start does.
fn require_root_for_role(role: Option<&str>) -> Result<(), CliError> {
    if role == Some(ROLE_COORDINATOR) {
        return Err(CliError::usage(
            super::ROLE_REQUIRES_ROOT,
            "a coordinator never has a parent",
            None,
        ));
    }
    super::require_root_for_role(role, true)
}

/// Refuse a parent that would make a cycle, or put the child or one of its
/// local descendants deeper than [`MAX_DEPTH`].
fn check_placement(
    context: &CliContext,
    child: &SessionRecord,
    parent: &SessionRef,
) -> Result<(), CliError> {
    let is_child = |reference: &SessionRef| {
        reference.session_id == child.id && reference.session_created_at == child.created_at
    };
    if is_child(parent) || super::reaches(context, parent, &child.id, &child.created_at) {
        return Err(CliError::usage(
            LINEAGE_INVALID,
            "a session cannot be its own parent or the parent of one of its ancestors",
            None,
        ));
    }
    // A parent that does not resolve here has a chain this machine cannot see;
    // it counts as a root.
    let parent_depth = crate::load_session_record(context, &parent.session_id)
        .ok()
        .filter(|record| record.created_at == parent.session_created_at)
        .map_or(0, |record| super::ancestors(context, &record).len() as u32);
    let deepest = parent_depth + 1 + subtree_height(context, child, &is_child);
    if deepest > MAX_DEPTH {
        return Err(CliError::usage(
            LINEAGE_DEPTH_EXCEEDED,
            format!("a session lineage is at most {MAX_DEPTH} deep"),
            Some(json!({ "parent": parent.session_id, "depth": deepest })),
        ));
    }
    Ok(())
}

/// How many levels of local descendants `child` has: the largest distance
/// from it down to a local record whose parent chain passes through it.
fn subtree_height(
    context: &CliContext,
    child: &SessionRecord,
    is_child: &dyn Fn(&SessionRef) -> bool,
) -> u32 {
    let Ok(entries) = std::fs::read_dir(context.state_dir.join("sessions")) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|id| *id != child.id)
        .filter_map(|id| crate::load_session_record(context, &id).ok())
        .filter_map(|record| {
            super::ancestors(context, &record)
                .iter()
                .position(|ancestor| is_child(&ancestor.reference))
                .map(|position| position as u32 + 1)
        })
        .max()
        .unwrap_or(0)
}

/// `--parent` as a session reference: a local session resolves to its exact
/// identity and current incarnation; a parent on another machine is named
/// with both `--parent-machine` and `--parent-created-at` (clap requires the
/// pair).
fn parent_ref(
    context: &CliContext,
    parent: &str,
    args: &SetParentArgs,
) -> Result<SessionRef, CliError> {
    crate::validate_id(parent)?;
    if let (Some(machine), Some(created_at)) = (&args.parent_machine, &args.parent_created_at) {
        return super::checked_ref(SessionRef {
            machine: machine.clone(),
            session_id: parent.to_string(),
            session_created_at: created_at.clone(),
            session_incarnation: None,
        });
    }
    let record = crate::load_session_record(context, parent)?;
    Ok(SessionRef::of(
        &super::own_machine(context, &record),
        &record,
    ))
}

fn render_text(result: &Value) -> String {
    let id = result["session_id"].as_str().unwrap_or_default();
    match result["lineage"]["parent"]["session_id"].as_str() {
        Some(parent) => format!("{id} now has parent {parent}\n"),
        None => format!("{id} now has no parent\n"),
    }
}
