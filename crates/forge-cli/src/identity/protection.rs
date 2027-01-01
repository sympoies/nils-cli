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
