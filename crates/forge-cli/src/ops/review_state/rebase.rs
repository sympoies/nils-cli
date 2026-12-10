//! Append-only carry of a clean review-loop state across a verified rebase.
//!
//! The record moves only `head_sha`. Round, budgets, findings, extensions and
//! the absent hard stop are carried unchanged, so a rebase is never a repair
//! round and never a review. The receipt is audit evidence: its git facts are
//! recomputed from objects before append, never read from input.
use super::*;

pub const INPUT_SCHEMA: &str = "forge-cli.review-loop-rebase.v1";

/// The only caller-supplied facts; every other receipt field is derived.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RebaseRequest {
    /// Digest of the latest review-loop record, whose head was reviewed.
    pub from_record: String,
    pub old_base: String,
    pub new_base: String,
}

/// Facts recomputed from git objects by the rebase verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseProof {
    /// The clean replay tree, equal to the new head's tree.
    pub tree: String,
    /// The aggregate `git patch-id --stable` shared by both ranges.
    pub patch_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RebaseReceipt {
    pub from_record: String,
    pub from_head: String,
    pub to_head: String,
    pub old_base: String,
    pub new_base: String,
    pub tree: String,
    pub patch_id: String,
    /// `sha256` over the canonical JSON of every other receipt field.
    pub equivalence_digest: String,
}

#[derive(Serialize)]
struct EquivalencePreimage<'a> {
    from_record: &'a str,
    from_head: &'a str,
    to_head: &'a str,
    old_base: &'a str,
    new_base: &'a str,
    tree: &'a str,
    patch_id: &'a str,
}

pub fn invalid(message: &str, detail: Option<String>) -> ForgeError {
    ForgeError::validation(error_schema(), "review_rebase_invalid", message, detail)
}

/// A verifier refusal: the rebase is not proven content-neutral.
pub fn unproven(reason: &str) -> ForgeError {
    invalid(
        "the rebase is not proven to carry the reviewed change unchanged",
        Some(format!(
            "rebase_carry={reason}; recovery=fetch the reviewed and rebased commits (git fetch origin <sha>) and retry; a rebase that changed content needs a new review or a fresh pull request"
        )),
    )
}

impl RebaseRequest {
    pub fn validate(&self) -> Result<(), ForgeError> {
        let digest_ok = self.from_record.strip_prefix("sha256:").is_some_and(|d| {
            d.len() == 64 && d.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        });
        if !digest_ok {
            return Err(invalid(
                "from_record must be a canonical record digest",
                None,
            ));
        }
        if !supersession::valid_sha(&self.old_base) || !supersession::valid_sha(&self.new_base) {
            return Err(invalid("rebase bases must be full commit IDs", None));
        }
        Ok(())
    }
}

/// The reviewed state the rebase starts from: the latest review-loop record,
/// clean at its head. Checked before any git work so ledger refusals are cheap.
pub fn source<'a>(
    chain: &'a ReviewStateChain,
    request: &RebaseRequest,
) -> Result<&'a ReviewLoopState, ForgeError> {
    request.validate()?;
    let (record, state) = chain
        .records
        .iter()
        .rev()
        .find_map(|r| acceptance::record_state(r).map(|s| (r, s)))
        .ok_or_else(|| invalid("rebase requires an existing review-loop state", None))?;
    if record.record_digest != request.from_record {
        return Err(invalid(
            "rebase source must be the latest review-loop record",
            Some(format!("latest_record={}", record.record_digest)),
        ));
    }
    if state.hard_stop.is_some() {
        return Err(invalid(
            "a rebase cannot carry a durable review hard stop",
            Some("recovery=resolve the stop through its approved extension, or open a fresh pull request".into()),
        ));
    }
    if state
        .findings
        .values()
        .any(|f| f.status == ReviewFindingStatus::Open && f.blocking)
    {
        return Err(invalid(
            "a rebase requires a ledger without an open blocking finding",
            None,
        ));
    }
    Ok(state)
}

/// The base branch the latest assignment recorded. A rebase never retargets:
/// the provider must still name this branch, or another branch's tip could
/// stand in as the derived new base.
pub fn assigned_base_ref(chain: &ReviewStateChain) -> Result<&str, ForgeError> {
    chain
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.payload {
            ReviewStatePayload::ReviewHandoff { handoff } => Some(handoff.base_ref.as_str()),
            _ => None,
        })
        .ok_or_else(|| invalid("rebase requires a recorded review base", None))
}

/// The target commit the current reviewed head was reviewed against: the
/// latest rebase's new base, else the latest assignment's recorded base. Both
/// caller-supplied bases are checked against it, never trusted on their own.
pub fn reviewed_base(chain: &ReviewStateChain) -> Result<&str, ForgeError> {
    chain
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.payload {
            ReviewStatePayload::ReviewLoopRebase { rebase, .. } => Some(rebase.new_base.as_str()),
            ReviewStatePayload::ReviewHandoff { handoff } => Some(handoff.base_sha.as_str()),
            _ => None,
        })
        .ok_or_else(|| invalid("rebase requires a recorded review base", None))
}

pub fn apply(
    chain: &ReviewStateChain,
    head: &str,
    expected_tip: Option<&str>,
    request: &RebaseRequest,
    proof: &RebaseProof,
) -> Result<ReviewLoopTransition, ForgeError> {
    if expected_tip.is_none() || expected_tip != chain.tip_digest.as_deref() {
        return Err(invalid(
            "rebase requires the explicit current state tip",
            None,
        ));
    }
    let previous = source(chain, request)?;
    if !supersession::valid_sha(head)
        || previous.head_sha == head
        || !supersession::valid_sha(&proof.tree)
        || !supersession::valid_sha(&proof.patch_id)
    {
        return Err(invalid(
            "rebase requires a new full head and complete proof",
            None,
        ));
    }
    let preimage = EquivalencePreimage {
        from_record: &request.from_record,
        from_head: &previous.head_sha,
        to_head: head,
        old_base: &request.old_base,
        new_base: &request.new_base,
        tree: &proof.tree,
        patch_id: &proof.patch_id,
    };
    let equivalence_digest = sha256_digest(
        &serde_json::to_vec(&preimage)
            .map_err(|_| invalid("cannot encode rebase equivalence", None))?,
    );
    let receipt = RebaseReceipt {
        from_record: request.from_record.clone(),
        from_head: previous.head_sha.clone(),
        to_head: head.into(),
        old_base: request.old_base.clone(),
        new_base: request.new_base.clone(),
        tree: proof.tree.clone(),
        patch_id: proof.patch_id.clone(),
        equivalence_digest,
    };
    let mut state = previous.clone();
    state.head_sha = head.into();
    Ok(ReviewLoopTransition {
        state,
        changed: true,
        correction: None,
        supersession: None,
        acceptance: None,
        rebase: Some(receipt),
    })
}

/// Structural check of a retained record: it must be exactly what `apply`
/// derives from its prefix and its own recorded proof facts.
pub(super) fn validate_record(
    prefix: &[ReviewStateRecord],
    record: &ReviewStateRecord,
) -> Result<(), ForgeError> {
    let ReviewStatePayload::ReviewLoopRebase { state, rebase } = &record.payload else {
        return Ok(());
    };
    let chain = ReviewStateChain {
        records: prefix.to_vec(),
        tip_digest: prefix.last().map(|r| r.record_digest.clone()),
        ignored_stale_records: Vec::new(),
    };
    let request = RebaseRequest {
        from_record: rebase.from_record.clone(),
        old_base: rebase.old_base.clone(),
        new_base: rebase.new_base.clone(),
    };
    let proof = RebaseProof {
        tree: rebase.tree.clone(),
        patch_id: rebase.patch_id.clone(),
    };
    let expected = apply(
        &chain,
        &record.expected_head,
        record.previous_digest.as_deref(),
        &request,
        &proof,
    )?;
    if expected.state != *state || expected.rebase.as_ref() != Some(rebase) {
        return Err(invalid(
            "rebase record changed more than the reviewed head",
            None,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";

    fn chain_with(state: ReviewLoopState) -> ReviewStateChain {
        let record = ReviewStateRecord::new(
            "acme/widgets",
            7,
            state.head_sha.clone(),
            0,
            None,
            ReviewStatePayload::ReviewLoop { state },
        )
        .unwrap();
        ReviewStateChain {
            tip_digest: Some(record.record_digest.clone()),
            records: vec![record],
            ignored_stale_records: Vec::new(),
        }
    }

    fn request(chain: &ReviewStateChain) -> RebaseRequest {
        RebaseRequest {
            from_record: chain.tip_digest.clone().unwrap(),
            old_base: "3".repeat(40),
            new_base: "4".repeat(40),
        }
    }

    fn proof() -> RebaseProof {
        RebaseProof {
            tree: "5".repeat(40),
            patch_id: "6".repeat(40),
        }
    }

    #[test]
    fn rebase_moves_only_the_head_and_binds_every_receipt_fact() {
        let mut state = observe_review_loop(None, OLD, &[]).unwrap().state;
        state.round = state.budget.max_repair_rounds;
        let chain = chain_with(state.clone());
        let request = request(&chain);
        let moved = apply(&chain, NEW, chain.tip_digest.as_deref(), &request, &proof()).unwrap();
        let mut expected = state;
        expected.head_sha = NEW.into();
        assert_eq!(moved.state, expected);
        let receipt = moved.rebase.clone().unwrap();
        let mut other = request.clone();
        other.new_base = "7".repeat(40);
        let rebound = apply(&chain, NEW, chain.tip_digest.as_deref(), &other, &proof()).unwrap();
        assert!(rebound.rebase.unwrap().equivalence_digest != receipt.equivalence_digest);
        assert_eq!(
            moved.into_payload().kind(),
            "review-loop-rebase",
            "a rebase never deduplicates into an ordinary observation"
        );
    }

    #[test]
    fn rebase_refuses_a_same_head_or_unknown_source_record() {
        let chain = chain_with(observe_review_loop(None, OLD, &[]).unwrap().state);
        let tip = chain.tip_digest.as_deref();
        let mut unknown = request(&chain);
        unknown.from_record = format!("sha256:{}", "0".repeat(64));
        for (head, request) in [(OLD, request(&chain)), (NEW, unknown)] {
            assert_eq!(
                apply(&chain, head, tip, &request, &proof())
                    .unwrap_err()
                    .kind(),
                "review_rebase_invalid"
            );
        }
    }
}
