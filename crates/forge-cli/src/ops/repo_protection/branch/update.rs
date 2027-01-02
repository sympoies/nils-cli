//! Existing-node update. The payload and selector are never interpolated into GraphQL.
use super::*;
use crate::cli::ProtectionInput;

const OP: &str = "repo.branch-protection.replace";
const UPDATE: &str = "mutation ForgeProtectionUpdate($input:UpdateBranchProtectionRuleInput!){
 updateBranchProtectionRule(input:$input){branchProtectionRule{id}}}";

// Reject duplicate keys before JSON object construction could discard a value.
// Status checks are the only nested objects in the writable rule.
#[derive(serde::Serialize)]
#[serde(transparent)]
struct Input(Value);

impl<'de> serde::Deserialize<'de> for Input {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Input;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a branch rule object with unique keys")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Input, A::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    let value = if key == "requiredStatusChecks" {
                        json!(map.next_value::<Option<Vec<Input>>>()?)
                    } else {
                        map.next_value::<Value>()?
                    };
                    fields.insert(key, value);
                }
                Ok(Input(Value::Object(fields)))
            }
        }
        d.deserialize_map(Visitor)
    }
}

pub(super) fn run(
    ctx: &ProviderContext,
    repo: &str,
    id: &str,
    input: ProtectionInput,
    dry: bool,
    data: &mut Value,
) -> Result<(), ForgeError> {
    let after = replace::file::<Input>(OP, &input)?;
    if !valid(&after) {
        return Err(replace::invalid(OP));
    }
    let before = get(ctx, repo, id, OP)?;
    if before["pattern"] != after["pattern"] {
        return Err(github_write::invalid(
            OP,
            "protection_pattern_changed",
            "The replacement pattern must match the current rule.",
        ));
    }
    let mut variables = after.clone();
    variables["branchProtectionRuleId"] = json!(id);
    let change = replace::Change {
        op: OP,
        id: json!(id),
        input: &input,
        before,
        after,
    };
    change.apply(
        dry,
        data,
        || {
            let payload = json!({"query":UPDATE,"variables":{"input":variables}});
            let file = github_write::payload_file(payload.to_string().as_bytes(), OP)?;
            let path = file.path().to_str().ok_or_else(|| replace::invalid(OP))?;
            let call = api(ctx, "graphql".into(), &["--input", path]);
            replace::attempt(call, |response| {
                response
                    .get("errors")
                    .is_none_or(|e| e.as_array().is_some_and(Vec::is_empty))
                    && response["data"]["updateBranchProtectionRule"]["branchProtectionRule"]["id"]
                        == id
            })
        },
        || get(ctx, repo, id, OP),
    )
}
