//! Delivery JSONL includes explicit actionability even when false.
use super::{NormalizedFinding, Severity};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct DeliveryNormalizedFinding<'a> {
    severity: &'a Severity,
    confidence: f64,
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
    category: &'a str,
    summary: &'a str,
    evidence: &'a str,
    recommendation: &'a str,
    fingerprint: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    root_cause_fingerprint: Option<&'a str>,
    specialist: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    test_suggestion: Option<&'a str>,
    actionable: bool,
    source_file: &'a str,
    source_line: usize,
}

impl<'a> From<&'a NormalizedFinding> for DeliveryNormalizedFinding<'a> {
    fn from(finding: &'a NormalizedFinding) -> Self {
        Self {
            severity: &finding.severity,
            confidence: finding.confidence,
            path: &finding.path,
            line: finding.line,
            category: &finding.category,
            summary: &finding.summary,
            evidence: &finding.evidence,
            recommendation: &finding.recommendation,
            fingerprint: &finding.fingerprint,
            root_cause_fingerprint: finding.root_cause_fingerprint.as_deref(),
            specialist: &finding.specialist,
            test_suggestion: finding.test_suggestion.as_deref(),
            actionable: finding.actionable,
            source_file: &finding.source_file,
            source_line: finding.source_line,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NormalizedFinding, ReviewMode, render_normalized_jsonl};
    use pretty_assertions::assert_eq;

    #[test]
    fn delivery_normalization_preserves_exact_row_bytes() {
        let row = r#"{"severity":"high","confidence":0.9,"path":"src/lib.rs","line":3,"category":"correctness","summary":"Queue","evidence":"Empty queue","recommendation":"Handle empty input","fingerprint":"correctness:queue:empty","specialist":"testing","actionable":false,"source_file":"findings.jsonl","source_line":1}"#;
        let finding: NormalizedFinding = serde_json::from_str(row).unwrap();
        assert_eq!(
            render_normalized_jsonl(&[finding], ReviewMode::Delivery).unwrap(),
            format!("{row}\n")
        );
    }
}
