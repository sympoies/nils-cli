//! File-backed login selection for agy 1.6.4 and 1.6.5. Each marker is a
//! presence flag. Never read its contents or fall through to the other login.
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginKind {
    Original,
    Unified,
}

pub const FORCE_FILE_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";

/// Selection context of the provider process, independent of the host shell.
#[derive(Clone, Copy, Debug)]
pub enum LoginMode {
    Local,
    FileStorage,
    OriginalOnly,
}

impl LoginKind {
    pub fn file(self, home: &Path) -> PathBuf {
        let name = match self {
            Self::Original => "antigravity-oauth-token",
            Self::Unified => "antigravity-oauth-token-unified",
        };
        directory(home).join(name)
    }

    pub fn selected(home: &Path, mode: LoginMode) -> io::Result<Self> {
        let path = match mode {
            LoginMode::OriginalOnly => return Ok(Self::Original),
            LoginMode::Local => parent_marker(home),
            LoginMode::FileStorage => marker(home),
        };
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => Ok(Self::Unified),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::Original),
            Err(error) => Err(error),
        }
    }
}

pub fn directory(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-cli")
}

pub fn marker(home: &Path) -> PathBuf {
    directory(home).join("antigravity-oauth-token-unified-session")
}

pub fn parent_marker(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-unified-session")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_marker_selects_the_login_even_when_both_files_exist() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let managed = || LoginKind::selected(home, LoginMode::FileStorage).unwrap();
        assert_eq!(managed(), LoginKind::Original);
        fs::create_dir_all(directory(home)).unwrap();
        fs::write(LoginKind::Unified.file(home), []).unwrap();
        assert_eq!(managed(), LoginKind::Original);
        fs::write(LoginKind::Original.file(home), []).unwrap();
        assert_eq!(managed(), LoginKind::Original);
        fs::write(marker(home), []).unwrap();
        assert_eq!(managed(), LoginKind::Unified);
        fs::remove_file(LoginKind::Original.file(home)).unwrap();
        assert_eq!(managed(), LoginKind::Unified);
    }
}
