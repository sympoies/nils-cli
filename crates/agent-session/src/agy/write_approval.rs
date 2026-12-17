//! Scoped approval of write-capable permission requests (#4398, slice N9).
//!
//! The restricted profile is unchanged: mode `plan` and no client filesystem,
//! terminal or MCP capability, so agy itself performs the write. A
//! non-`execute` write request is approved only when every path it names
//! resolves, with symbolic links followed, inside the workspace root or the
//! session's private temporary directory, and the request offers exactly one
//! allow option.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Tool kinds decided here. `execute` keeps the scoped delivery policy.
pub(super) const KINDS: &[&str] = &["edit", "delete", "move"];

/// Why the write request `params` is refused, if it is.
pub(super) fn check(params: &Value, roots: &[PathBuf]) -> Result<(), &'static str> {
    let call = &params["toolCall"];
    let paths = request_paths(call).ok_or("unexpected-input")?;
    let roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    if !paths.iter().all(|path| resolves_within(path, &roots)) {
        return Err("path-outside-workspace");
    }
    let allow = params["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|option| {
            option["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("allow"))
        })
        .count();
    if allow != 1 {
        return Err("allow-option-ambiguous");
    }
    Ok(())
}

/// Every path the request names, or `None` when the input is not the
/// observed shape. agy 1.5.32 sends `rawInput` `{Path, Content}` for
/// `write_file` and `{Path, Target, Replacement}` for `edit_file`, repeats it
/// as `args`, and names the path again in `locations` and the diff `content`.
fn request_paths(call: &Value) -> Option<Vec<&str>> {
    let input = call["rawInput"].as_object()?;
    if call
        .get("args")
        .is_some_and(|args| args != &call["rawInput"])
    {
        return None;
    }
    let mut paths = vec![input.get("Path")?.as_str()?];
    let understood = input.iter().all(|(key, value)| match key.as_str() {
        "Path" | "Content" | "Target" | "Replacement" => value.is_string(),
        "Overwrite" => value.is_boolean(),
        _ => false,
    });
    if !understood {
        return None;
    }
    for location in optional_array(call, "locations")? {
        let location = location.as_object()?;
        if !location.keys().all(|key| key == "path" || key == "line") {
            return None;
        }
        paths.push(location.get("path")?.as_str()?);
    }
    for item in optional_array(call, "content")? {
        if let Some(path) = item.get("path") {
            paths.push(path.as_str()?);
        }
    }
    Some(paths)
}

fn optional_array<'a>(call: &'a Value, key: &str) -> Option<&'a [Value]> {
    match call.get(key) {
        None | Some(Value::Null) => Some(&[]),
        Some(value) => value.as_array().map(Vec::as_slice),
    }
}

/// An absolute path (so no `~` or `file:` form) without a `..` component
/// whose resolved target lies under one of the canonical `roots`.
fn resolves_within(path: &str, roots: &[PathBuf]) -> bool {
    let path = Path::new(path);
    path.is_absolute()
        && !path.components().any(|part| part == Component::ParentDir)
        && resolve(path).is_some_and(|real| roots.iter().any(|root| real.starts_with(root)))
}

/// The path with every existing ancestor's symbolic links resolved. A
/// component that does not exist yet is appended as written; a link that
/// does not resolve is refused, since a write would follow it.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(real) => {
                return Some(
                    missing
                        .iter()
                        .rev()
                        .fold(real, |real, part| real.join(part)),
                );
            }
            Err(_) if existing.symlink_metadata().is_ok() => return None,
            Err(_) => {
                missing.push(existing.file_name()?);
                existing = existing.parent()?;
            }
        }
    }
}
