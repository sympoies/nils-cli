//! File-backed login selection for agy 1.6.4. The session marker is a
//! presence flag. Never read its contents or fall through to the other login.
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginKind {
    Original,
    Unified,
}

impl LoginKind {
    pub fn file(self, home: &Path) -> PathBuf {
        let name = match self {
            Self::Original => "antigravity-oauth-token",
            Self::Unified => "antigravity-oauth-token-unified",
        };
        directory(home).join(name)
    }

    /// The provider's default, including isolated homes with a clean environment.
    pub fn selected(home: &Path) -> io::Result<Self> {
        match marker(home).symlink_metadata() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_marker_selects_the_login_even_when_both_files_exist() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert_eq!(LoginKind::selected(home).unwrap(), LoginKind::Original);
        fs::create_dir_all(directory(home)).unwrap();
        fs::write(LoginKind::Unified.file(home), []).unwrap();
        assert_eq!(LoginKind::selected(home).unwrap(), LoginKind::Original);
        fs::write(LoginKind::Original.file(home), []).unwrap();
        assert_eq!(LoginKind::selected(home).unwrap(), LoginKind::Original);
        fs::write(marker(home), []).unwrap();
        assert_eq!(LoginKind::selected(home).unwrap(), LoginKind::Unified);
        fs::remove_file(LoginKind::Original.file(home)).unwrap();
        assert_eq!(LoginKind::selected(home).unwrap(), LoginKind::Unified);
    }
}
