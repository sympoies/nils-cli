//! Enumerate complete metadata before acquiring only inspectable source patches.
use super::{
    BackendRunner, ChangedFile, ForgeError, ProviderContext, Subject, api, diff, files, incomplete,
    inspect, limit, residual, residual_patch,
};

pub(in super::super) fn comparison<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &Subject,
) -> Result<(String, diff::Inspection), ForgeError> {
    // Drop patches in gh, before its stdout reaches the backend capture buffer.
    let files = files(runner, ctx, number, subject, true)?;
    let selected: Vec<_> = files
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            diff::source(&file.filename)
                || file.previous_filename.as_deref().is_some_and(diff::source)
        })
        .collect();
    let paths = selected
        .iter()
        .map(|(_, file)| file.filename.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if selected.len() >= 300 {
        return Err(limit(
            "file_count",
            &format!("300 or more source paths require test inspection: {paths}"),
        ));
    }
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let mut patch = String::new();
    let mut merge_base = None;
    for (page, slots) in pages(selected.iter().map(|(index, _)| *index)) {
        let start = page * PAGE;
        let expected = &files[start..files.len().min(start + PAGE)];
        let page_paths = slots
            .iter()
            .map(|slot| expected[*slot].filename.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        // One read per page of 100. gh keeps only the selected patches, so the
        // capture stays bounded and any refusal names the page's paths.
        let output = runner
            .run(&api(
                ctx,
                format!(
                    "repos/{repo}/pulls/{number}/files?per_page={PAGE}&page={}",
                    page + 1
                ),
                &["--jq", &keep_patches(&slots)],
            ))
            .map_err(|error| {
                if error.kind() == "backend_output_limit" {
                    limit(
                        "diff_bytes",
                        &format!("test inspection patches exceed capture limits: {page_paths}"),
                    )
                } else {
                    error
                }
            })?;
        let mut batch: Vec<ChangedFile> =
            serde_json::from_str(&output.stdout).map_err(|_| incomplete())?;
        if batch.len() != expected.len() {
            return Err(incomplete());
        }
        let mut hunks = Vec::with_capacity(batch.len());
        for (file, metadata) in batch.iter_mut().zip(expected) {
            hunks.push(file.patch.take());
            if file != metadata {
                return Err(incomplete());
            }
        }
        for slot in slots {
            let mut file = batch[slot].clone();
            file.patch = hunks[slot].take();
            if file
                .patch
                .as_ref()
                .is_some_and(|text| text.len() > 4 * 1024 * 1024)
            {
                return Err(limit(
                    "diff_bytes",
                    &format!("test inspection patch exceeds 4 MiB: {}", file.filename),
                ));
            }
            let next = if file.patch.is_some() {
                residual_patch(&file)
            } else {
                if file.status != "added" && merge_base.is_none() {
                    merge_base = Some(residual::merge_base(runner, ctx, subject)?);
                }
                residual::patch(
                    runner,
                    ctx,
                    subject,
                    merge_base.as_deref().unwrap_or(&subject.base),
                    &file,
                )
            };
            let next = next.map_err(|error| {
                if matches!(
                    error.kind(),
                    "test_changes_limit_exceeded" | "backend_output_limit"
                ) {
                    limit(
                        "diff_bytes",
                        &format!(
                            "test inspection patch exceeds 4 MiB or capture limits: {}",
                            file.filename
                        ),
                    )
                } else {
                    error
                }
            })?;
            if patch.len() + next.len() > 4 * 1024 * 1024 {
                return Err(limit(
                    "diff_bytes",
                    &format!(
                        "test inspection diff exceeds 4 MiB at {}; inspected paths: {paths}",
                        file.filename
                    ),
                ));
            }
            patch.push_str(&next);
        }
    }
    let inspection = inspect(runner, ctx, subject, &files, &mut merge_base, &patch)?;
    // Bind skipped paths to immutable blob IDs without retaining their contents.
    let binding = serde_json::json!({"files": files, "patch": patch, "merge_base": merge_base});
    Ok((binding.to_string(), inspection))
}

const PAGE: usize = 100;

/// Group ascending file indexes into `(page, slots within the page)`.
fn pages(indexes: impl Iterator<Item = usize>) -> Vec<(usize, Vec<usize>)> {
    let mut pages: Vec<(usize, Vec<usize>)> = Vec::new();
    for index in indexes {
        let (page, slot) = (index / PAGE, index % PAGE);
        match pages.last_mut() {
            Some((last, slots)) if *last == page => slots.push(slot),
            _ => pages.push((page, vec![slot])),
        }
    }
    pages
}

/// Keep (truncated) patches for the selected slots of one page; drop the rest.
fn keep_patches(slots: &[usize]) -> String {
    let keep = slots
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "[{keep}] as $keep | to_entries | map(if (.key | IN($keep[])) then \
         .value | (.patch |= if . == null then null else .[:4194305] end) \
         else .value | del(.patch) end)"
    )
}
