//! Settle an agy receipt from the proof that the bridge keeps for its prompt.
use super::*;
use crate::structured_runtime::delivery::{self, Proof};

/// Why the turn of a delivered prompt ended without provider work.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "code")]
pub(super) enum ProviderFailure {
    #[serde(rename = "agy-no-provider-work")]
    NoWork,
    #[serde(rename = "agy-quota-exhausted")]
    Quota {
        /// RFC 3339, or null when agy names no reset.
        resets_at: Option<String>,
    },
}

impl ProviderFailure {
    fn of(proof: Proof) -> Option<Self> {
        match proof {
            Proof::NoProviderWork => Some(Self::NoWork),
            Proof::QuotaExhausted { .. } => Some(Self::Quota {
                resets_at: proof.resets_at(),
            }),
            Proof::Bound | Proof::ProviderWork => None,
        }
    }

    /// The reason in the synchronous answer, also from an older bridge.
    pub(super) fn of_error(code: &str, details: &Value) -> Option<Self> {
        serde_json::from_value(json!({"code": code, "resets_at": details["resets_at"]})).ok()
    }
}

/// The result that the bridge proved for this exact claim. Its first seal is
/// final, so every reader and the original request publish the same result.
pub(super) fn settle(context: &CliContext, original: &ResultRecord) -> Option<ResultRecord> {
    let receipt = &original.receipt;
    let record = load_session_record(context, &receipt.session_id).ok()?;
    if record.runtime.as_ref()?.launch_id != receipt.session_incarnation {
        return None;
    }
    let claim = store::claim_payload(context, receipt)?;
    let token = evidence::Native::load(context, receipt, &record, &claim)?.delivery?;
    let proof = delivery::read(context, &record, &token)?;
    if proof == Proof::ProviderWork {
        let proof = if reconcile::agy_row_matches(original, &record, &claim) {
            DeliveryProof::TranscriptMatch
        } else {
            DeliveryProof::BridgeAck
        };
        return store::publish(context, original, None, None, proof).ok();
    }
    store::publish_without_work(context, original, ProviderFailure::of(proof)?).ok()
}
