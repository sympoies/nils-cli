use super::*;
use crate::cli::ProtectionInput;

// All lists in the supported protection models are sets. Keep duplicates visible.
fn normalize(value: &mut Value) {
    match value {
        Value::Object(map) => map.values_mut().for_each(normalize),
        Value::Array(items) => {
            items.iter_mut().for_each(normalize);
            items.sort_by_cached_key(Value::to_string);
        }
        _ => {}
    }
}
pub(super) fn fingerprint(id: Value, fields: &Value) -> String {
    let mut state = json!({"id":id,"fields":fields});
    state.sort_all_objects();
    normalize(&mut state);
    digest(state)
}

pub(super) fn invalid(op: &str) -> ForgeError {
    github_write::invalid(
        op,
        "protection_invalid",
        "Supply complete, supported replacement fields without metadata or credentials.",
    )
}

pub(super) fn file<T: serde::de::DeserializeOwned + serde::Serialize>(
    op: &str,
    input: &ProtectionInput,
) -> Result<Value, ForgeError> {
    let text = github_write::text_file(&input.file, op)?;
    let parsed: T = serde_json::from_str(&text).map_err(|_| invalid(op))?;
    let value = serde_json::to_value(parsed).map_err(|_| invalid(op))?;
    // A typed decoder may accept alternate representations. Never rewrite one silently.
    if serde_json::from_str::<Value>(&text).map_err(|_| invalid(op))? != value {
        return Err(invalid(op));
    }
    let rendered = value.to_string();
    if crate::backend::redact_tokens(&rendered) != rendered {
        return Err(invalid(op));
    }
    Ok(value)
}

pub(super) struct Change<'a> {
    pub op: &'static str,
    pub id: Value,
    pub input: &'a ProtectionInput,
    pub before: Value,
    pub after: Value,
}

impl Change<'_> {
    pub fn apply(
        self,
        dry: bool,
        data: &mut Value,
        write: impl FnOnce() -> Result<bool, ForgeError>,
        reread: impl FnOnce() -> Result<Value, ForgeError>,
    ) -> Result<(), ForgeError> {
        let schema = schema_version_for(BINARY, self.op, 1);
        let current = fingerprint(self.id.clone(), &self.before);
        let desired = fingerprint(self.id.clone(), &self.after);
        if self
            .input
            .expected_digest
            .as_deref()
            .map_or(!dry, |d| d != current)
        {
            return Err(ForgeError::validation_with_details(
                &schema,
                "protection_stale",
                "Supply the current --expected-digest from get or --dry-run.",
                json!({"digest":current,"desired_digest":desired}),
            ));
        }
        data["id"] = self.id.clone();
        data["digest"] = json!(current);
        data["desired_digest"] = json!(desired);
        data["before"] = self.before;
        data["after"] = self.after;
        data["changed"] = json!(false);
        data["dry_run"] = json!(dry);
        if dry || current == desired {
            return Ok(());
        }
        let acknowledged = write()?;
        let observed = reread().ok().map(|state| fingerprint(self.id, &state));
        let kind = if !acknowledged {
            "protection_outcome_unknown"
        } else if observed.is_none() {
            "protection_readback_unverified"
        } else if observed.as_ref() != Some(&desired) {
            "protection_readback_mismatch"
        } else {
            data["changed"] = json!(true);
            data["observed_digest"] = json!(observed);
            return Ok(());
        };
        Err(ForgeError::unavailable_with_details(
            &schema,
            kind,
            "The change may have landed. Inspect the target before any further write.",
            json!({"digest":current,"desired_digest":desired,"observed_digest":observed}),
        ))
    }
}

pub(super) fn attempt(
    call: BackendCall,
    ack: impl FnOnce(Value) -> bool,
) -> Result<bool, ForgeError> {
    let result = crate::rate_limit::default_runner()
        .without_read_fallback()
        .run_with_timeout(&call.single_attempt(), Some(Duration::from_secs(30)));
    match result {
        Err(e) if e.kind().starts_with("identity_") && !e.kind().contains("audit") => Err(e),
        Err(_) => Ok(false),
        Ok(out) => Ok(serde_json::from_str(&out.stdout).is_ok_and(ack)),
    }
}
