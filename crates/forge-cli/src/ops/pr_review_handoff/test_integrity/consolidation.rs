//! An author names the removed keys explicitly. A valid target alone never
//! covers another case, a whole file, an assertion change or a skip.
use super::{
    BackendRunner, ForgeError, ProviderContext, Subject, diff, error, incomplete, provenance,
};
use std::collections::BTreeMap;

pub(super) struct Row<'a> {
    pub path: &'a str,
    pub kind: &'a str,
    table: Option<(&'a str, &'a str)>,
    keys: Vec<&'a str>,
}

impl<'a> Row<'a> {
    pub fn parse(line: &'a str) -> Option<Self> {
        let (path, rest) = line.trim().strip_prefix("- ")?.split_once(" | ")?;
        let path = path.strip_prefix("allow ").unwrap_or(path);
        let (kind, reason) = rest.split_once(" | ")?;
        let mut row = Self {
            path,
            kind,
            table: None,
            keys: Vec::new(),
        };
        let mut reason = reason.trim();
        if kind.starts_with("consolidated-tests") {
            let target = kind.strip_prefix("consolidated-tests:")?;
            let (file, key) = target.split_once('#').unwrap_or((path, target));
            if !provenance::valid_path(file) || key.trim().is_empty() || key.trim() != key {
                return None;
            }
            row.table = Some((file, key));
            let mut list = reason.strip_prefix("covers ")?;
            loop {
                let (key, tail) = list.strip_prefix('`')?.split_once('`')?;
                if key.is_empty() {
                    return None;
                }
                row.keys.push(key);
                if let Some(rest) = tail.strip_prefix("; ") {
                    reason = rest.trim();
                    break;
                }
                list = tail.strip_prefix(", ")?;
            }
        }
        (reason.chars().count() >= 12).then_some(row)
    }

    pub fn covers(&self, finding: &diff::Finding) -> bool {
        finding.path == self.path
            && if self.table.is_some() {
                finding
                    .kind
                    .strip_prefix("deleted-test:")
                    .is_some_and(|key| self.keys.contains(&key))
            } else {
                self.kind == finding.kind
            }
    }

    pub fn kinds(&self) -> Vec<String> {
        if self.table.is_some() {
            self.keys
                .iter()
                .map(|key| format!("deleted-test:{key}"))
                .collect()
        } else {
            vec![self.kind.to_owned()]
        }
    }
}

pub(super) fn verify<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
    inspection: &diff::Inspection,
) -> Result<(), ForgeError> {
    let declarations = super::combined_declarations(subject);
    let mut unchanged = BTreeMap::new();
    for row in super::declared_rows(&declarations) {
        let Some((path, key)) = row.table else {
            continue;
        };
        let invalid = || {
            error(
                "test_changes_undeclared",
                "consolidation requires exactly one enabled table at the reviewed head",
                Some(format!("Target: {}", super::quoted_line(row.kind))),
            )
        };
        let image = if let Some(image) = inspection.after.get(path) {
            image
        } else {
            if inspection.before.contains_key(path) || !diff::source(path) {
                return Err(invalid());
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = unchanged.entry(path) {
                let _scope = crate::identity::api_read_scope(
                    &ctx.host,
                    ctx.repo.as_deref().ok_or_else(incomplete)?,
                )?;
                let bytes = provenance::residual::bytes(runner, ctx, path, &subject.head, None)?;
                if bytes.contains(&0) {
                    return Err(incomplete());
                }
                entry.insert(diff::head_image(
                    path,
                    String::from_utf8(bytes).map_err(|_| incomplete())?,
                ));
            }
            &unchanged[path]
        };
        if !diff::enabled_table(path, image, key) {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn coverage(rows: &[Row<'_>], findings: &[diff::Finding]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.table.is_some())
        .map(|row| {
            let mut text = format!("- {} | {}", row.path, row.kind);
            for finding in findings.iter().filter(|finding| row.covers(finding)) {
                text.push_str(&format!("\n  - {} | {}", finding.path, finding.kind));
            }
            text
        })
        .collect()
}
