//! The part of the result about sessions without a role.

use agent_memory::transcript_import::WithoutRole;
use serde_json::{Value, json};

pub(super) fn view(found: &WithoutRole) -> Value {
    let months = found.months.iter();
    let counts: Vec<_> = months
        .clone()
        .map(|((harness, month), counts)| {
            json!({"harness": harness, "month": month, "transcripts": counts.transcripts(),
                "prompts": counts.prompts, "old_version_prompts": counts.old_version_prompts})
        })
        .collect();
    json!({
        "transcripts": found.transcripts(),
        "prompts": months.clone().map(|(_, counts)| counts.prompts).sum::<usize>(),
        "old_version_prompts": months.map(|(_, counts)| counts.old_version_prompts).sum::<usize>(),
        "counts": counts,
    })
}

pub(super) fn text(value: &Value) -> String {
    let line = |label: String, row: &Value| {
        format!(
            "{label}: transcripts {}, prompts {}, prompts of old versions {}\n",
            row["transcripts"], row["prompts"], row["old_version_prompts"]
        )
    };
    let mut text = line("sessions without a role, not stored".into(), value);
    for row in value["counts"].as_array().into_iter().flatten() {
        let field = |key: &str| row[key].as_str().unwrap_or_default();
        let label = format!("without a role {} {}", field("harness"), field("month"));
        text.push_str(&line(label, row));
    }
    text
}
