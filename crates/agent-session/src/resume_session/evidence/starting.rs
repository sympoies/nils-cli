//! Whether a session can start a handover: its record and committed broker
//! agree and no earlier resume is unsettled.
use super::*;

/// The identity a caller named, with the full creation time.
pub(crate) struct Expected<'a> {
    pub(crate) machine: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) session_created_at: &'a str,
    pub(crate) session_incarnation: &'a str,
}

/// Why the endpoint is not proved. Missing evidence is never a pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NotProved {
    /// The request names another machine, creation or launch.
    IdentityMismatch,
    /// The registry could not be read under its lock.
    RegistryUnavailable,
    /// The committed broker is missing or names another launch.
    BrokerMismatch,
    /// No readable evidence covers this record and broker.
    EvidenceMissing,
    /// An earlier launch is not covered.
    EvidenceGap,
    /// An earlier launch, or a termination, is unfinished.
    Unsettled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Endpoint {
    pub(crate) position: Position,
    /// The broker's place in the carry history.
    pub(crate) carry_sequence: u64,
}

/// Reads only. The caller holds the session record lock through `authority`,
/// and the registry lock is taken after it, in the usual order.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the handover admission that calls this is not in this release"
    )
)]
pub(crate) fn check(
    context: &CliContext,
    authority: &LockedSessionAuthority,
    expected: &Expected<'_>,
) -> Result<Endpoint, NotProved> {
    let record = &authority.record;
    let position = Position::of(record)
        .filter(|position| position.runtime_generation > 0)
        .ok_or(NotProved::IdentityMismatch)?;
    if record.id != expected.session_id
        || record.created_at != expected.session_created_at
        || position.session_incarnation != expected.session_incarnation
        || crate::board::machine_identity(None, context) != expected.machine
    {
        return Err(NotProved::IdentityMismatch);
    }
    let locked = coordination::lock_registry_observational(context)
        .map_err(|_| NotProved::RegistryUnavailable)?;
    let broker = Committed::of(&locked.registry)
        .broker(record)
        .filter(|broker| broker.position == position)
        .ok_or(NotProved::BrokerMismatch)?;
    let ledger = store::load(&context.state_dir, &record.id)
        .map_err(|_| NotProved::EvidenceMissing)?
        .filter(|ledger| ledger.describes(record))
        .ok_or(NotProved::EvidenceMissing)?;
    if ledger.pending() > 0 || settle::unfinished_termination(record) {
        return Err(NotProved::Unsettled);
    }
    if ledger.gap {
        return Err(NotProved::EvidenceGap);
    }
    let link = broker.link.ok_or(NotProved::EvidenceGap)?;
    if ledger.record.position != position
        || ledger
            .broker
            .as_ref()
            .is_none_or(|known| known.position != position || known.link.as_ref() != Some(&link))
    {
        return Err(NotProved::EvidenceGap);
    }
    Ok(Endpoint {
        position,
        carry_sequence: link.sequence,
    })
}
