use crate::model::{DecisionAction, NormalizedDecision, NormalizedRequest, Product};

pub(crate) fn record(request: &NormalizedRequest, raw: &[u8], decision: &NormalizedDecision) {
    if request.product != Product::Claude
        || request.event != "PreToolUse"
        || decision.action != DecisionAction::Block
    {
        return;
    }
    let mut finished = request.clone();
    finished.event = "PostToolUseFailure".into();
    finished.snapshot_digest =
        crate::contract::digest(format!("blocked:{}", request.snapshot_digest).as_bytes());
    let _ = crate::evaluator::run_session_activity(
        &finished,
        raw,
        &mut crate::evaluator::ExecutionBudget::new(),
    );
}
