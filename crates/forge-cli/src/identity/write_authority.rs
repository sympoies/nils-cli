//! Who a rate-limited write runs as, for the durable write queue.
use super::{api_authority, fallback};
use crate::backend::BackendCall;
use nils_common::forge_identity::{self as identity, Operation, Target};

pub(crate) struct WriteAuthority {
    pub policy: identity::LoadedPolicy,
    pub principal: String,
    pub target: Target,
}

/// The authority of `call` when an enforced policy classifies it as an `api_write`;
/// `None` otherwise, so a read, or any call without a policy, is never queued.
pub(crate) fn of(call: &BackendCall) -> Option<WriteAuthority> {
    if fallback::active() {
        return None;
    }
    let authority = api_authority(call).ok()??;
    let argv: Vec<String> = call
        .argv
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if authority.operation != Operation::ApiWrite || !crate::write_queue::mutates(&argv) {
        return None;
    }
    let selected = authority
        .policy
        .select(
            &authority.target,
            authority.path.as_deref(),
            Operation::ApiWrite,
        )
        .ok()?;
    Some(WriteAuthority {
        principal: selected.principal,
        target: authority.target,
        policy: authority.policy,
    })
}
