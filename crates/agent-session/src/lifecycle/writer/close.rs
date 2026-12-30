//! The synchronous native teardown routines already own the record lock.
//! A scope carries the matching request through their shared commit point.
//! It cannot cross a thread, target, store or incarnation.
use super::*;
use crate::{CliError, activity};
use std::{
    cell::RefCell,
    fs::File,
    path::{Path, PathBuf},
};

struct Close {
    root: PathBuf,
    plan: steps::Steps,
    idle: bool,
    archive: Option<(PathBuf, bool)>,
    guards: Option<Guards>,
}
struct Guards {
    _lineage: File,
    _parent: Option<crate::SessionRecordLock>,
    _turn: Option<(File, activity::ActivityLock)>,
}
thread_local! {
    static ACTIVE:RefCell<Option<Close>>=const {RefCell::new(None)};
}

pub(crate) struct Scope {
    pub complete: bool,
    installed: bool,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Drop for Scope {
    fn drop(&mut self) {
        if self.installed {
            ACTIVE.with(|cell| cell.take());
        }
    }
}

#[derive(Serialize, Default)]
pub(crate) struct Options<'a> {
    pub orphan_children: bool,
    pub stopped: bool,
    pub idle: bool,
    pub unread: bool,
    pub incarnation: Option<&'a str>,
    pub split: bool,
    pub leave: bool,
    pub archive: Option<bool>,
    pub maintenance: Option<(&'a str, &'a str, Option<u64>)>,
    pub tmux: Option<&'a Path>,
}

pub(crate) fn enter(
    context: &CliContext,
    id: &str,
    key: Option<&str>,
    serve: bool,
    options: Options<'_>,
) -> std::result::Result<Scope, CliError> {
    let mut scope = Scope {
        complete: false,
        installed: false,
        _thread: Default::default(),
    };
    let Some(settings) = policy::read(context)?.filter(|s| s.enabled) else {
        return Ok(scope);
    };
    let actor = if serve {
        settings.operator()
    } else {
        settings.cli_actor(context, None)?
    };
    let key = native::key(key)?;
    crate::validate_id(id)?;
    let current = crate::load_session_record(context, id);
    let target = match receipts::original(context, key)? {
        Some(original) => {
            if original.session_id != id {
                return Err(changed().into());
            }
            match current {
                Ok(record) if Target::from_record(&record)? != original => {
                    return Err(changed().into());
                }
                Err(e) if e.code() != "session-not-found" => return Err(uncertain().into()),
                _ => {}
            }
            original
        }
        None => {
            let target = Target::from_record(&current?)?;
            // Preserve the native list of children for a fresh refusal. The
            // writer still checks exact membership at both effect boundaries.
            if !options.orphan_children && options.maintenance.is_none() {
                crate::lineage::guard_children(context, &target.machine, id, false)?;
            }
            target
        }
    };
    let change = Change::Close {
        orphan_children: options.orphan_children,
    };
    let op = Operation::existing(context, actor, key, target, change, digest(&options))?;
    let Some(plan) = steps::Steps::prepare(context, op, settings)? else {
        // A removal receipt does not prove the separate archive or
        // maintenance result. Never start that work again on a retry.
        if options.archive.is_some()
            || options.maintenance.is_some()
            || crate::session_dir(context, id).exists()
        {
            return Err(uncertain().into());
        }
        scope.complete = true;
        return Ok(scope);
    };
    ACTIVE.with(|cell| {
        if cell.borrow().is_some() {
            return Err(uncertain());
        }
        cell.replace(Some(Close {
            root: context.state_dir.clone(),
            plan,
            idle: options.idle,
            archive: options
                .tmux
                .filter(|_| options.maintenance.is_none())
                .map(|tmux| (tmux.to_owned(), serve)),
            guards: None,
        }));
        Ok(())
    })?;
    scope.installed = true;
    Ok(scope)
}

impl Scope {
    pub(crate) fn active(&self) -> bool {
        self.installed
    }
}

fn with_close(
    context: &CliContext,
    record: &SessionRecord,
    f: impl FnOnce(&mut Close) -> Result<()>,
) -> Result<()> {
    ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        let Some(close) = active.as_mut() else {
            if policy::read(context)?.is_some_and(|s| s.enabled) {
                return Err(uncertain());
            }
            return Ok(());
        };
        if close.root != context.state_dir || close.plan.op.target != Target::from_record(record)? {
            return Err(changed());
        }
        f(close)
    })
}

// Called after the native conditional and provider gates, before the first
// signal, record mutation or revocation. Idle already holds both turn locks.
pub(crate) fn freeze(context: &CliContext, record: &SessionRecord) -> Result<()> {
    with_close(context, record, |close| {
        if close.guards.is_some() {
            return Ok(());
        }
        let lineage = policy::mutation_lock(context)?;
        let parent = close
            .plan
            .op
            .parent
            .as_ref()
            .filter(|parent| parent.session_id != record.id)
            .map(|parent| {
                crate::try_acquire_session_record_lock(context, &parent.session_id)
                    .ok()
                    .flatten()
                    .ok_or_else(|| missing("parent-busy"))
            })
            .transpose()?;
        let turn = if close.idle {
            None
        } else {
            let pending = activity::pending::probe_lock(context, &record.id)
                .ok()
                .flatten()
                .ok_or_else(|| missing("turn-busy"))?;
            let lock = activity::acquire_coordination_activity_lock(context, &record.id)
                .map_err(|_| missing("turn-busy"))?;
            Some((pending, lock))
        };
        close.plan.begin(context, Step::Freeze)?;
        if let Some((tmux, serve)) = &close.archive {
            crate::cli::archive::transition::before(
                context,
                &record.id,
                tmux,
                if *serve { "serve" } else { "cli" },
            );
        }
        close.guards = Some(Guards {
            _lineage: lineage,
            _parent: parent,
            _turn: turn,
        });
        Ok(())
    })
}

// A repair which continues with a native resume has finished its only
// destructive step. Never leave a live attempt on the original runtime
// or claim a directory removal that did not happen.
pub(crate) fn terminated(context: &CliContext, record: &SessionRecord) -> Result<()> {
    with_close(context, record, |close| {
        close.plan.confirm(context, Step::Freeze)
    })
}

pub(crate) fn removing(context: &CliContext, record: &SessionRecord) -> Result<()> {
    freeze(context, record)?;
    with_close(context, record, |close| {
        close.plan.confirm(context, Step::Freeze)?;
        close.plan.begin(context, Step::Delete)
    })
}
pub(crate) fn removed(context: &CliContext, record: &SessionRecord) -> Result<()> {
    with_close(context, record, |close| {
        close.plan.confirm(context, Step::Delete)
    })
}

pub(crate) fn recovery(context: &CliContext, record: &SessionRecord) -> Result<()> {
    if !policy::read(context)?.is_some_and(|s| s.enabled) || !management(record)? {
        return Ok(());
    }
    // The termination marker identifies a launch, but carries no proof of
    // the operation that began teardown. A new freeze cannot supply it.
    Err(uncertain())
}

pub(crate) fn startup(context: &CliContext, record: &SessionRecord, _root: &Path) -> Result<()> {
    use crate::TmuxTerminationState;
    let Some(state) = crate::persisted_tmux_termination_state(record).map_err(|_| uncertain())?
    else {
        return Ok(());
    };
    if matches!(state, TmuxTerminationState::FreezePending { .. }) {
        return Ok(());
    }
    if let Err(error) = recovery(context, record) {
        #[cfg(target_os = "linux")]
        if state.thaw_on_recovery()
            && let Some(identity) =
                crate::persisted_tmux_runtime_identity(record).map_err(|_| uncertain())?
            && let Some(group) = &identity.control_group
        {
            crate::recover_persisted_linux_control_group_at_root(
                group,
                &identity.control_group_members,
                TmuxTerminationState::FreezePending {
                    thaw_on_recovery: true,
                },
                _root,
            )
            .map_err(|_| uncertain())?;
        }
        return Err(error);
    }
    Ok(())
}
