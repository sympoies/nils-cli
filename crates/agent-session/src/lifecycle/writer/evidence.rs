use super::*;
use crate::{activity, coordination};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, process::Command, time::Duration};

/// Order at commit: operation, admission (reserve only), sorted lifecycle
/// locks, pending event and activity, then the observational registry read.
/// Never wait on a session already held by a competing native writer.
pub(super) struct Gates {
    _lineage: fs::File,
    _admission: Option<fs::File>,
    _records: Vec<crate::SessionRecordLock>,
    _pending: Option<fs::File>,
    _activity: Option<activity::ActivityLock>,
}

impl Gates {
    pub(super) fn acquire(context: &CliContext, op: &Operation, position: usize) -> Result<Self> {
        let admission = if op.steps()[position] == Step::Reserve {
            Some(
                coordination::lock_private_store(context, "session-admission.lock")
                    .map_err(|_| missing("capacity-busy"))?,
            )
        } else {
            None
        };
        let lineage = super::policy::mutation_lock(context)?;
        let mut ids = vec![&op.target.session_id];
        if let Some(parent) = &op.parent {
            ids.push(&parent.session_id)
        }
        if let Change::Reparent { successor, .. } = &op.change {
            ids.push(&successor.session_id)
        }
        ids.sort_unstable();
        ids.dedup();
        let records = ids
            .into_iter()
            .map(|id| {
                crate::try_acquire_session_record_lock(context, id)
                    .ok()
                    .flatten()
                    .ok_or_else(|| missing("record-busy"))
            })
            .collect::<Result<Vec<_>>>()?;
        let (pending, activity) = if matches!(op.change, Change::Close { .. }) {
            let id = &op.target.session_id;
            let pending = activity::pending::probe_lock(context, id)
                .ok()
                .flatten()
                .ok_or_else(|| missing("turn-busy"))?;
            let lock = activity::acquire_coordination_activity_lock(context, id)
                .map_err(|_| missing("turn-busy"))?;
            (Some(pending), Some(lock))
        } else {
            (None, None)
        };
        Ok(Self {
            _lineage: lineage,
            _admission: admission,
            _records: records,
            _pending: pending,
            _activity: activity,
        })
    }
}

fn load(context: &CliContext, target: &Target) -> Result<SessionRecord> {
    let record = crate::load_session_record(context, &target.session_id).map_err(|_| changed())?;
    if Target::from_record(&record)? != *target {
        return Err(changed());
    }
    Ok(record)
}

pub(super) fn managed_targets(
    context: &CliContext,
    op: &Operation,
    position: usize,
) -> Result<Vec<Target>> {
    let mut targets = Vec::new();
    if op.steps()[position] != Step::Reserve
        && management(&load(context, &op.target)?)? != op.managed
    {
        return Err(changed());
    }
    if op.managed {
        targets.push(op.target.clone())
    }
    if let Change::Reparent { successor, .. } = &op.change
        && management(&load(context, successor)?)?
    {
        targets.push(successor.clone())
    }
    Ok(targets)
}

fn revision(data: &impl Serialize) -> Revision {
    let bytes = Sha256::digest(serde_json::to_vec(data).expect("typed source metadata"));
    Revision(u64::from_be_bytes(bytes[..8].try_into().unwrap()))
}

fn children(context: &CliContext, target: &Target) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(context.state_dir.join("sessions")).ok()? {
        let entry = entry.ok()?;
        let id = entry.file_name().into_string().ok()?;
        if id == target.session_id {
            continue;
        }
        let child = crate::load_session_record(context, &id).ok()?;
        if crate::lineage::parent_of(&child).is_some_and(|p| {
            p.session_id == target.session_id && p.session_created_at == target.created_at
        }) {
            found.push((child.id, child.created_at));
        }
    }
    found.sort_unstable();
    Some(found)
}

fn turn(context: &CliContext, record: &SessionRecord) -> Option<(i64, Revision)> {
    use activity::{Confidence, SourceKind, TurnPhase};
    let state = activity::controller_state_for_record(context, record)?;
    let active = match state.phase {
        TurnPhase::Starting | TurnPhase::Working | TurnPhase::NeedsInput => 1,
        TurnPhase::Waiting
            if state.current_turn.is_none()
                && state.source.kind == SourceKind::ProviderHook
                && state.source.confidence == Confidence::Authoritative
                && !activity::pending::unsettled(context, record)? =>
        {
            0
        }
        _ => return None,
    };
    Some((active, Revision(state.revision)))
}

/// One local porcelain snapshot. Disable optional writes, fsmonitor and lazy
/// fetching. No upstream, partial output or failed Git means unknown.
pub(super) fn git_counts(cwd: &Path) -> Option<((i64, i64), Revision)> {
    let mut git = Command::new("/usr/bin/git");
    git.env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .current_dir(cwd)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--ahead-behind",
            "--no-renames",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]);
    let output =
        nils_common::bounded_process::output_with_limits(&mut git, Duration::from_secs(2), 1 << 20)
            .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    let mut files = 0;
    let mut ahead = None;
    for row in output.stdout.split(|b| *b == 0) {
        if let Some(ab) = row.strip_prefix(b"# branch.ab +") {
            ahead = Some(
                std::str::from_utf8(ab)
                    .ok()?
                    .split_once(' ')?
                    .0
                    .parse()
                    .ok()?,
            );
        } else if !row.is_empty() && !row.starts_with(b"# ") {
            files += 1
        }
    }
    Some(((files, ahead?), revision(&output.stdout)))
}

struct Native {
    target: Target,
    rows: BTreeMap<Field, Sample>,
}
impl Native {
    fn add(&mut self, field: Field, source: &str, value: Option<(i64, Revision)>) {
        self.rows.insert(
            field,
            Sample {
                value: value.map(|v| v.0),
                missing: value.is_none().then_some(Missing::Unknown),
                observed_at: now(),
                source: source.into(),
                revision: value.map_or(Revision(0), |v| v.1),
                retry_at: None,
            },
        );
    }
    fn close(&mut self, context: &CliContext, record: &SessionRecord, managed: bool) {
        self.add(Field::Working, "turn", turn(context, record));
        let unread = coordination::unread::writer_snapshot(context, &record.id).ok();
        self.add(
            Field::Unread,
            "mailbox",
            unread.map(|items| (items.len() as i64, revision(&items))),
        );
        let children = children(context, &self.target);
        self.add(
            Field::Outstanding(Obligation::Child),
            "children",
            children.map(|items| (items.len() as i64, revision(&items))),
        );
        if managed {
            let git = git_counts(Path::new(&record.cwd));
            self.add(Field::Uncommitted, "git", git.map(|((n, _), r)| (n, r)));
            self.add(Field::Unpushed, "git", git.map(|((_, n), r)| (n, r)));
        }
    }
}

// Only a missing directory or a different creation time means the linked
// session is absent. A broken record cannot establish absence.
fn parent_present(context: &CliContext, op: &Operation) -> Result<bool> {
    let Some(link) = &op.parent else {
        return Ok(false);
    };
    let id = &link.session_id;
    crate::validate_id(id).map_err(|_| changed())?;
    let present = match fs::symlink_metadata(crate::session_dir(context, id)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(changed()),
        Ok(_) => {
            let record = crate::load_session_record(context, id).map_err(|_| changed())?;
            // The general loader also accepts unique prefixes.
            if record.id != *id {
                return Err(changed());
            }
            record.created_at == link.session_created_at
        }
    };
    // Existing orphans can be detached. Only a new local link requires
    // its parent to exist, and the label is a hint only after lookup.
    if !present && matches!(op.change, Change::Start { .. }) && link.machine == op.target.machine {
        return Err(changed());
    }
    Ok(present)
}

pub(super) struct Snapshot {
    pub managed: Vec<Target>,
    records: Vec<Native>,
    pub parent_present: bool,
}

impl Snapshot {
    pub(super) fn collect(context: &CliContext, op: &Operation, position: usize) -> Result<Self> {
        let managed = managed_targets(context, op, position)?;
        let mut primary = Native {
            target: op.target.clone(),
            rows: BTreeMap::new(),
        };
        let parent_present = parent_present(context, op)?;
        let mut records = Vec::new();
        if op.steps()[position] == Step::Reserve {
            let path = crate::session_dir(context, &op.target.session_id);
            if !matches!(fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(changed());
            }
            let capacity = op.capacity.as_ref();
            let slots = crate::admission::writer_slots(
                context,
                capacity.map(|(path, _)| path.as_path()),
                capacity.and_then(|(_, replaces)| replaces.as_deref()),
            )
            .ok();
            primary.add(
                Field::Slots,
                "capacity",
                slots.and_then(|s| Some((s.0.try_into().ok()?, revision(&s)))),
            );
        } else {
            let record = load(context, &op.target)?;
            if parent(&record) != op.parent
                || record.lineage.as_ref().map(|l| l.parent_revision) != Some(op.parent_revision)
                || management(&record)? != op.managed
            {
                return Err(changed());
            }
            match &op.change {
                Change::Close { .. } => {
                    // A fresh close cannot inherit a previous transaction.
                    // Startup can still thaw it. At Delete a marker may have
                    // been written by our own locked Freeze.
                    if position == 0
                        && op.managed
                        && record
                            .extra
                            .contains_key(crate::DELETE_TMUX_TERMINATION_STATE_KEY)
                    {
                        return Err(uncertain());
                    }
                    primary.close(context, &record, op.managed)
                }
                Change::Start { .. } => {
                    primary.add(Field::Slots, "reservation", Some((1, revision(&op.target))))
                }
                Change::ClearParent { .. } => {
                    let rev = op.parent_revision;
                    primary.add(
                        Field::ParentRevision,
                        "lineage",
                        rev.try_into()
                            .ok()
                            .map(|n| (n, revision(&(parent(&record), rev)))),
                    );
                }
                Change::Reparent { successor, .. } => {
                    let other = load(context, successor)?;
                    if management(&other)? != managed.contains(successor) {
                        return Err(changed());
                    }
                    let mut next = Native {
                        target: successor.clone(),
                        rows: BTreeMap::new(),
                    };
                    for (native, record) in [(&mut primary, &record), (&mut next, &other)] {
                        let rev = record
                            .lineage
                            .as_ref()
                            .ok_or_else(|| missing("lineage"))?
                            .parent_revision;
                        native.add(
                            Field::ParentRevision,
                            "lineage",
                            rev.try_into()
                                .ok()
                                .map(|n| (n, revision(&(parent(record), rev)))),
                        );
                    }
                    records.push(next);
                }
            }
        }
        records.insert(0, primary);
        Ok(Self {
            managed,
            records,
            parent_present,
        })
    }

    pub(super) fn evaluate(
        &self,
        op: &Operation,
        position: usize,
        answers: &[authority::Answer],
        previous: Option<&[Decision]>,
    ) -> Result<Vec<Decision>> {
        let at = now();
        let mut decisions = Vec::new();
        for (index, native) in self.records.iter().enumerate() {
            let answer = answers.iter().find(|a| a.target() == &native.target);
            if self.managed.contains(&native.target) != answer.is_some() {
                return Err(missing("authority-binding"));
            }
            let target = native.target.identity()?;
            let intent = Intent {
                action: op.action()?,
                target: target.clone(),
                mode: Mode::Manual,
                request_id: op.request_id.clone(),
                reason_code: "native".into(),
            };
            let (checks, external) = checks(&op.change, answer.is_some());
            let mut policy = Policy {
                actor: op.actor.clone(),
                intent: intent.clone(),
                revision: POLICY,
                max_age_seconds: 300,
                steps: op
                    .steps()
                    .iter()
                    .map(|&step| Stage {
                        step,
                        checks: checks.clone(),
                    })
                    .collect(),
                exceptions: vec![],
            };
            let mut facts = Facts {
                action: intent.action.clone(),
                target: target.clone(),
                samples: native
                    .rows
                    .iter()
                    .map(|(&f, s)| ((target.clone(), f), s.clone()))
                    .collect(),
            };
            if let Some(answer) = answer {
                answer.project(&external, &mut facts, &mut policy, op.steps()[position])?;
            }
            let prior = Prior {
                candidate: previous.map(|p| p[index].decision_id.clone()),
                receipt: (position > 0).then(|| Receipt {
                    actor: op.actor.clone(),
                    intent: intent.clone(),
                    confirmed: op.steps()[..position].to_vec(),
                    uncertain: None,
                }),
            };
            let decision = decide(&intent, &op.actor, &facts, &policy, &prior, at);
            if decision.outcome != Outcome::Eligible
                || decision.next != Next::Execute(op.steps()[position])
            {
                return Err(Refusal {
                    outcome: decision.outcome,
                    code: "lifecycle-decision",
                });
            }
            decisions.push(decision);
        }
        Ok(decisions)
    }
}

fn checks(change: &Change, managed: bool) -> (BTreeMap<Field, Rule>, Vec<Field>) {
    use Field::*;
    use Obligation::*;
    use Rule::*;
    let mut checks = BTreeMap::new();
    let mut remote = match change {
        Change::Start { .. } => {
            checks.insert(Slots, AtLeast(1));
            vec![Outstanding(Work)]
        }
        Change::Reparent { .. } | Change::ClearParent { .. } => {
            checks.insert(ParentRevision, AtLeast(0));
            vec![RouteRevision, Outstanding(Job)]
        }
        Change::Close { orphan_children } => {
            checks.extend([
                (Unread, Equals(0)),
                (Working, Equals(0)),
                (
                    Outstanding(Child),
                    if *orphan_children {
                        AtLeast(0)
                    } else {
                        Equals(0)
                    },
                ),
            ]);
            if managed {
                checks.extend([(Uncommitted, Equals(0)), (Unpushed, Equals(0))]);
            }
            vec![
                OpenPullRequests,
                Outstanding(Work),
                Outstanding(Review),
                Outstanding(Delivery),
                Outstanding(Job),
                Outstanding(Ownership),
            ]
        }
    };
    if !managed {
        remote.clear()
    }
    for &field in &remote {
        checks.insert(
            field,
            if field == RouteRevision {
                AtLeast(0)
            } else {
                Equals(0)
            },
        );
    }
    (checks, remote)
}
