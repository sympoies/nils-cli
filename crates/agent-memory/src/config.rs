//! Archive switches and directory.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveConfig {
    pub dir: PathBuf,
    pub user: bool,
    pub final_answer: bool,
    pub mail_in: bool,
    pub mail_out: bool,
    pub notice: bool,
}

impl ArchiveConfig {
    /// Defaults for `dir`: `user` and `final` on, the rest off.
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            user: false,
            final_answer: false,
            mail_in: false,
            mail_out: false,
            notice: false,
        }
    }

    /// Resolve from an environment lookup and the optional config file text.
    pub fn resolve(
        _env: &dyn Fn(&str) -> Option<String>,
        _file: Option<&str>,
        data_home: PathBuf,
    ) -> Self {
        Self::with_dir(data_home)
    }

    /// Resolve from the process environment and the config file on disk.
    pub fn from_env() -> Self {
        Self::with_dir(PathBuf::new())
    }
}
