//! Directory generations for incremental history, bounded by the owning source.
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub(in crate::provider_history) struct IncrementalCatalogStamp {
    root: PathBuf,
    pub(in crate::provider_history) digest: String,
}

impl IncrementalCatalogStamp {
    pub(in crate::provider_history) fn for_root(root: PathBuf) -> Self {
        Self {
            root,
            digest: String::new(),
        }
    }

    pub(in crate::provider_history) fn ancestors<'a>(
        &'a self,
        transcript: &'a Path,
    ) -> impl Iterator<Item = &'a Path> {
        transcript
            .ancestors()
            .skip(1)
            .take_while(move |ancestor| ancestor.starts_with(&self.root))
            .take(4)
    }
}

pub(in crate::provider_history) fn directory_identity(metadata: &Metadata) -> String {
    // Detect directory replacement even when the new tree has the same names.
    format!("{}|{}|{}", metadata.dev(), metadata.ino(), metadata.len())
}
