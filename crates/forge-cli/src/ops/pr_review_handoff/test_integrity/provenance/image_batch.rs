//! Batched source images for the test-change detector (sympoies/nils-cli#4592).
//!
//! One GraphQL read returns the comparison-base and head blobs of up to
//! [`BATCH`] modified source files, instead of four REST reads per file. An
//! image is used only when its bytes hash to the provider's git blob sha (and
//! the head blob is the one the PR file list names). Anything this read cannot
//! prove, such as a truncated or binary blob, another file mode or a failed
//! read, is left to the per-file REST read, which keeps its own checks.
use std::collections::BTreeMap;
use std::ffi::OsString;

use serde_json::Value;
use sha1::{Digest, Sha1};

use super::{BackendRunner, ChangedFile, ForgeError, ProviderContext, Subject, incomplete};
use crate::backend::{BackendCall, BackendProgram};

/// Files per read. Each file adds two blob texts to the response, which must
/// fit the backend capture limit; an oversized batch falls back per file.
pub(super) const BATCH: usize = 25;

/// Verified `(before, after)` images by head path.
pub(super) type Images = BTreeMap<String, (Vec<u8>, Vec<u8>)>;

/// A provider GraphQL `TreeEntry` (input only, never serialized), read field by
/// field because its names are the provider's camelCase.
fn verified(entry: &Value, expected: Option<&str>) -> Option<Vec<u8>> {
    let oid = entry["oid"].as_str()?;
    let blob = &entry["object"];
    let text = blob["text"].as_str()?;
    if entry["type"].as_str() != Some("blob")
        || !matches!(entry["mode"].as_u64(), Some(0o100644 | 0o100755))
        || blob["isBinary"].as_bool() != Some(false)
        || blob["isTruncated"].as_bool() != Some(false)
        || blob["byteSize"].as_u64() != Some(text.len() as u64)
        || expected.is_some_and(|sha| sha != oid)
    {
        return None;
    }
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", text.len()));
    hash.update(text.as_bytes());
    (format!("{:x}", hash.finalize()) == oid).then(|| text.as_bytes().to_vec())
}

fn query(chunk: usize) -> String {
    let side = |prefix: char| {
        (0..chunk)
            .map(|n| format!("f{n}: file(path: ${prefix}{n}) {{ ...image }}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let variables = (0..chunk)
        .map(|n| format!(", $b{n}: String!, $h{n}: String!"))
        .collect::<String>();
    format!(
        "query ForgeTestChangeImages($owner: String!, $name: String!, $base: GitObjectID!, $head: GitObjectID!{variables}) {{ repository(owner: $owner, name: $name) {{ base: object(oid: $base) {{ ... on Commit {{ {} }} }} head: object(oid: $head) {{ ... on Commit {{ {} }} }} }} }} fragment image on TreeEntry {{ mode type oid object {{ ... on Blob {{ byteSize isBinary isTruncated text }} }} }}",
        side('b'),
        side('h'),
    )
}

/// Read the images of `files` (modified or renamed, both sides present) in
/// batches. Files missing from the result need the per-file read.
pub(super) fn prefetch<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
    comparison_base: &str,
    files: &[&ChangedFile],
) -> Result<Images, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let (owner, name) = repo.split_once('/').ok_or_else(incomplete)?;
    // A write-capable PR command must still authorize these reads as api_read.
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let mut images = Images::new();
    for chunk in files.chunks(BATCH) {
        let mut argv = vec![OsString::from("api"), OsString::from("graphql")];
        ctx.push_github_api_hostname(&mut argv);
        let mut field = |value: String| argv.extend([OsString::from("-f"), value.into()]);
        field(format!("query={}", query(chunk.len())));
        field(format!("owner={owner}"));
        field(format!("name={name}"));
        field(format!("base={comparison_base}"));
        field(format!("head={}", subject.head));
        for (n, file) in chunk.iter().enumerate() {
            let before = file.previous_filename.as_deref().unwrap_or(&file.filename);
            field(format!("b{n}={before}"));
            field(format!("h{n}={}", file.filename));
        }
        // A failed or unreadable batch leaves its files to the per-file read;
        // a budget refusal is sticky and refuses that read too.
        let Ok(output) = runner.run(&BackendCall::new(BackendProgram::Gh, argv)) else {
            continue;
        };
        let Ok(document) = serde_json::from_str::<Value>(&output.stdout) else {
            continue;
        };
        let repository = &document["data"]["repository"];
        for (n, file) in chunk.iter().enumerate() {
            let key = format!("f{n}");
            if let (Some(before), Some(after)) = (
                verified(&repository["base"][&key], None),
                verified(&repository["head"][&key], Some(&file.sha)),
            ) {
                images.insert(file.filename.clone(), (before, after));
            }
        }
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn entry(text: &str) -> Value {
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", text.len()));
        hash.update(text.as_bytes());
        json!({"mode":33188, "type":"blob", "oid":format!("{:x}", hash.finalize()),
            "object":{"byteSize":text.len(), "isBinary":false, "isTruncated":false, "text":text}})
    }

    #[test]
    fn only_a_blob_that_hashes_to_its_oid_is_used() {
        let good = entry("value = 1\n");
        assert_eq!(verified(&good, None), Some(b"value = 1\n".to_vec()));
        let oid = good["oid"].as_str().unwrap().to_string();
        assert_eq!(verified(&good, Some(&oid)), Some(b"value = 1\n".to_vec()));
        // The head blob must be the one the PR file list names.
        assert_eq!(verified(&good, Some(&"0".repeat(40))), None);
        let mut altered = good.clone();
        altered["object"]["text"] = json!("value = 2\n");
        assert_eq!(verified(&altered, None), None);
        for (field, value) in [
            ("/object/isTruncated", json!(true)),
            ("/object/isBinary", json!(true)),
            ("/object/text", Value::Null),
            ("/mode", json!(40960)),
            ("/type", json!("commit")),
        ] {
            let mut entry = good.clone();
            *entry.pointer_mut(field).unwrap() = value;
            assert_eq!(verified(&entry, None), None, "{field}");
        }
        assert_eq!(verified(&Value::Null, None), None);
    }
}
