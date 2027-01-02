//! Pin the verified identity across every call of a protection command.
use super::{Authorization, ForgeError, RefCell, Target, current_scope, error, identity};

struct Binding {
    target: Target,
    actor: Option<(String, String, String)>,
}
thread_local! {static BINDING: RefCell<Option<Binding>> = const {RefCell::new(None)};}
pub(super) fn is_quota_read(call: &super::BackendCall) -> bool {
    BINDING.with_borrow(Option::is_some)
        && matches!(call.argv.as_slice(),[api,path] if api=="api" && path=="rate_limit")
}
pub(crate) struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        BINDING.with(|b| b.take());
    }
}
pub(crate) fn require(host: &str, repo: &str) -> Result<Guard, ForgeError> {
    let target = Target::new(host, repo).map_err(error)?;
    if current_scope().is_none_or(|(selected, _)| selected != target) {
        return Err(error(identity::Error::new("identity_required")));
    }
    BINDING.with(|b| {
        b.replace(Some(Binding {
            target,
            actor: None,
        }))
    });
    Ok(Guard)
}
pub(super) fn check(auth: Option<&Authorization>) -> Result<(), ForgeError> {
    BINDING.with_borrow_mut(|binding| {
        let Some(pin) = binding else { return Ok(()) };
        let auth = auth.ok_or_else(|| error(identity::Error::new("identity_required")))?;
        let s = &auth.selection;
        let actor = (
            s.principal.clone(),
            s.profile_id.clone(),
            auth.actor.clone(),
        );
        if s.target != pin.target || pin.actor.as_ref().is_some_and(|a| a != &actor) {
            return Err(error(identity::Error::new("identity_changed")));
        }
        pin.actor = Some(actor);
        Ok(())
    })
}

/// Only an exact typed write after the pinned read can use this operation.
/// Queue replay has neither the pin nor the single-attempt marker.
pub(super) fn is_replacement(call: &super::BackendCall, target: &Target, args: &[&str]) -> bool {
    if !call.single_attempt
        || !BINDING.with_borrow(|b| {
            b.as_ref()
                .is_some_and(|pin| pin.target == *target && pin.actor.is_some())
        })
    {
        return false;
    }
    let Some((endpoint, options)) = args.split_first() else {
        return false;
    };
    let options = match options {
        ["--hostname", host, rest @ ..] if *host == target.host => rest,
        other => other,
    };
    // Only the pinned replace command constructs this single-attempt request.
    // Its file holds the fixed mutation and validated variables, never a caller document.
    if *endpoint == "graphql" {
        return matches!(options, ["--input", _]);
    }
    matches!(options, ["--method", "PUT", "--input", _])
        && endpoint
            .to_ascii_lowercase()
            .strip_prefix(&format!("repos/{}/rulesets/", target.repo))
            .is_some_and(|id| id.parse::<u64>().is_ok_and(|n| n > 0))
}
