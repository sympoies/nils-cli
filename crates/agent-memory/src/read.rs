//! Reading archive files and choosing one record per id (spec section
//! "Choosing one record").

use std::collections::HashMap;
use std::io;
use std::path::Path;

use serde_json::Value;

use crate::zstd;

/// Parsed rows of one `.jsonl` or `.jsonl.zst` file. An unparsable final line
/// is skipped; any other unparsable line is skipped and counted.
pub struct FileRows {
    pub rows: Vec<Value>,
    pub corrupt: usize,
}

pub fn read_file(path: &Path) -> io::Result<FileRows> {
    let bytes = if path.extension().is_some_and(|ext| ext == "zst") {
        zstd::decompress(path)?
    } else {
        std::fs::read(path)?
    };
    Ok(parse_rows(&bytes))
}

pub(crate) fn parse_rows(bytes: &[u8]) -> FileRows {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut rows = Vec::new();
    let mut corrupt = 0;
    for (index, line) in lines.iter().enumerate() {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => rows.push(value),
            Err(_) if index + 1 == lines.len() => {}
            Err(_) => corrupt += 1,
        }
    }
    FileRows { rows, corrupt }
}

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn incomplete(row: &Value) -> bool {
    row.get("incomplete").and_then(Value::as_bool) == Some(true)
}

/// `(ts, host)` ascending: the earliest, then the smaller host.
fn earliest_key(row: &Value) -> (&str, &str) {
    (field(row, "ts"), field(row, "host"))
}

pub(crate) fn attributed(row: &Value) -> bool {
    field(row, "cls") == "human" && !matches!(field(&row["source"], "kind"), "" | "terminal")
}

/// Prefer an attributed human row, then the first row for non-finals. For
/// `final`, the non-empty row with the latest `ts`, where a complete row comes
/// before an incomplete one (or the earliest row when every one is empty). Records keep the order their ids first appeared in.
pub fn select_records(rows: Vec<Value>) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    for row in rows {
        let id = field(&row, "id").to_string();
        if id.is_empty() {
            continue;
        }
        groups.entry(id.clone()).or_default().push(row);
        if groups[&id].len() == 1 {
            order.push(id);
        }
    }
    let mut picked = Vec::new();
    for id in order {
        let group = groups.remove(&id).expect("grouped");
        let is_final = field(&group[0], "cls") == "final";
        let winner = if is_final {
            let with_text = group
                .iter()
                .enumerate()
                .filter(|(_, row)| !field(row, "text").is_empty())
                .min_by(|(ai, a), (bi, b)| {
                    let (ats, ahost) = earliest_key(a);
                    let (bts, bhost) = earliest_key(b);
                    incomplete(a)
                        .cmp(&incomplete(b))
                        .then(bts.cmp(ats))
                        .then(ahost.cmp(bhost))
                        .then(ai.cmp(bi))
                });
            with_text.map(|(index, _)| index)
        } else {
            None
        };
        let index = winner.unwrap_or_else(|| {
            group
                .iter()
                .enumerate()
                .min_by_key(|(i, row)| (!attributed(row), earliest_key(row), *i))
                .map(|(index, _)| index)
                .expect("non-empty group")
        });
        picked.push(group.into_iter().nth(index).expect("index in range"));
    }
    picked
}
