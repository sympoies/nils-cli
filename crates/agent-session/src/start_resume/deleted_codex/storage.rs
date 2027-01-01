use super::*;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;

const DIRECTORY: &str = "deleted-codex-resume";
const MAX_BYTES: u64 = 64 * 1024;

fn private_root(context: &CliContext) -> Result<PathBuf, CliError> {
    let root = context.state_dir.join(DIRECTORY);
    for path in [&context.state_dir, &root] {
        let meta = fs::symlink_metadata(path).map_err(|_| unknown())?;
        crate::validate_session_ancestor_metadata(&meta, DIRECTORY).map_err(|_| unknown())?;
        if meta.mode() & 0o077 != 0 {
            return Err(unknown());
        }
    }
    Ok(root)
}

pub(super) fn write(context: &CliContext, receipt: Receipt) -> Result<Staged, CliError> {
    let bytes = serde_json::to_vec(&receipt).map_err(|_| unknown())?;
    if bytes.len() as u64 > MAX_BYTES || !receipt.valid() {
        return Err(unknown());
    }
    let state = crate::private_session_state_root(context).map_err(|_| unknown())?;
    let root = state.path.join(DIRECTORY);
    let directory = crate::ensure_private_session_child_ancestor(
        &state.directory,
        c"deleted-codex-resume",
        &root,
        DIRECTORY,
    )
    .map_err(|_| unknown())?;
    state.directory.sync_all().map_err(|_| unknown())?;
    let name = format!("{}.json", receipt.receipt_id);
    crate::write_private_file_at(&directory, &root.join(&name), &name, &bytes)
        .map_err(|_| unknown())?;
    directory.sync_all().map_err(|_| unknown())?;
    crate::validate_session_ancestor_path_identity(&root, &directory, DIRECTORY)
        .map_err(|_| unknown())?;
    Ok(Staged {
        id: receipt.receipt_id,
        digest: digest_bytes(&bytes),
    })
}

fn decode(bytes: &[u8], id: &str) -> Result<Receipt, CliError> {
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| unknown())?;
    // The canonical writer also pins the nested runtime schema. Its shared
    // parser otherwise ignores unknown fields inside process identities.
    if receipt.receipt_id != id
        || !receipt.valid()
        || serde_json::to_vec(&receipt).map_err(|_| unknown())? != bytes
    {
        return Err(unknown());
    }
    Ok(receipt)
}

pub(crate) fn read(context: &CliContext, id: &str, digest: &str) -> Result<Receipt, CliError> {
    if !uuid(id) {
        return Err(unknown());
    }
    let path = private_root(context)?.join(format!("{id}.json"));
    let bytes = crate::coordination::read_private_file(&path, MAX_BYTES).map_err(|_| unknown())?;
    if digest_bytes(&bytes) != digest {
        return Err(unknown());
    }
    decode(&bytes, id)
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && b.nlink() == 1
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

#[derive(Default)]
pub(crate) struct Sweep(Option<fs::ReadDir>);

impl Sweep {
    /// Keep the cursor across ticks so live entries cannot starve later ones.
    pub(crate) fn cleanup(&mut self, context: &CliContext, now: i64) {
        let Ok(root) = private_root(context) else {
            self.0 = None;
            return;
        };
        if self.0.is_none() {
            self.0 = fs::read_dir(&root).ok();
        }
        let Some(entries) = &mut self.0 else { return };
        for _ in 0..64 {
            let Some(entry) = entries.next() else {
                self.0 = None;
                break;
            };
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .filter(|id| uuid(id))
            else {
                continue;
            };
            let path = root.join(&name);
            let Ok(before) = fs::symlink_metadata(&path) else {
                continue;
            };
            if let Ok(bytes) = crate::coordination::read_private_file(&path, MAX_BYTES)
                && let Ok(receipt) = decode(&bytes, id)
                && (receipt.expires_at_epoch <= now
                    || crate::coordination::deleted_codex::unregistered(context, &receipt))
                && fs::symlink_metadata(&path).is_ok_and(|after| same_file(&before, &after))
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}
