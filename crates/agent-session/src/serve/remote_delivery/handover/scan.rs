//! Fail closed on partial inventory. A scan conveys no mutation authority.
use super::*;

pub(super) fn children(receiver: &Receiver, op: &Operation) -> Result<Vec<Value>, Failure> {
    let fail = || Failure::evidence("incomplete-scan");
    let context = &receiver.context;
    let _mutation = crate::lifecycle::writer::policy::mutation_lock(context).map_err(|_| fail())?;
    let enumerate = || {
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(context.state_dir.join("sessions")).map_err(|_| fail())? {
            let entry = entry.map_err(|_| fail())?;
            if !entry.file_type().map_err(|_| fail())?.is_dir() {
                return Err(fail());
            }
            let id = entry.file_name().into_string().map_err(|_| fail())?;
            crate::validate_id(&id).map_err(|_| fail())?;
            ids.push(id);
        }
        ids.sort_unstable();
        Ok(ids)
    };
    let ids = enumerate()?;
    let locked = ids
        .iter()
        .map(|id| {
            crate::lock_exact_session_authority(context, id)
                .map_err(|_| fail())?
                .ok_or_else(fail)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if ids != enumerate()? {
        return Err(fail());
    }
    let mut children = vec![];
    for authority in &locked {
        let r = &authority.record;
        let Some(parent) = crate::lineage::parent_of(r) else {
            continue;
        };
        if parent.session_id != op.source.session_id
            || parent.session_created_at != op.source.session_created_at
        {
            continue;
        }
        let rt = r
            .runtime
            .as_ref()
            .filter(|v| v.generation > 0)
            .ok_or_else(fail)?;
        let child = Identity {
            machine: receiver.machine.clone(),
            session_id: r.id.clone(),
            session_created_at: r.created_at.clone(),
            session_incarnation: rt.launch_id.clone(),
        };
        if !child.valid() {
            return Err(fail());
        }
        children.push(json!({"child":child,"runtime_generation":rt.generation,"if_revision":r.lineage.as_ref().ok_or_else(fail)?.parent_revision}));
        limit(children.len())?;
    }
    Ok(children)
}

pub(super) fn limit(n: usize) -> Result<(), Failure> {
    if n > 1024 {
        Err(Failure::evidence("incomplete-scan"))
    } else {
        Ok(())
    }
}
