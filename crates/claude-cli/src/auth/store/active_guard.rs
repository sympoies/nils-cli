//! Preserve the outgoing file login and the exact active Keychain item separately.
use super::*;
use crate::auth::writer_receipt;
use nils_common::provider_runtime::active_guard::{self, OutgoingLogin, Protection, SavedCopy};

pub(crate) fn protection_failure() -> AuthError {
    AuthError::runtime(
        "login-protection-failed",
        "cannot protect the current login. Check the active credentials, Keychain and recovery directory before retrying. Explicit commands can skip recovery with --discard-unsaved and may lose a refresh token",
    )
}

/// The caller owns the store lock. Keep the accounts lock through publication.
pub(crate) struct ActiveGuard<'a> {
    _store: &'a StoreLock,
    _accounts: Option<StoreLock>,
    pub(super) mode: keychain::Mode,
    pub(super) discard: bool,
    archived_files: Vec<PathBuf>,
}

#[derive(PartialEq)]
struct Snapshot {
    file: Option<Map<String, Value>>,
    account: Map<String, Value>,
    item: Option<Map<String, Value>>,
}

impl Snapshot {
    fn read(mode: keychain::Mode) -> AuthResult<Self> {
        let read = |path: Option<PathBuf>| {
            read_json_object(
                &path.ok_or_else(protection_failure)?,
                "login-protection-failed",
            )
            .map_err(|_| protection_failure())
        };
        // Read the file last. The external Keychain program can block
        // while an upstream login changes the file.
        let item = if mode != keychain::Mode::Off && keychain::enabled() {
            keychain::read_item().map_err(|_| protection_failure())?
        } else {
            None
        };
        let account = read(global_config_file())?
            .map(|mut config| take_object(&mut config, "oauthAccount"))
            .unwrap_or_default();
        let file = read(credentials_file())?;
        Ok(Self {
            file,
            account,
            item,
        })
    }

    fn logins(&self) -> impl Iterator<Item = Profile> {
        let oauth = |object: &Map<String, Value>| object.get("claudeAiOauth")?.as_object().cloned();
        let file = self.file.as_ref().and_then(oauth);
        let item = self.item.as_ref().and_then(oauth).map(|item| {
            // A divergent item cannot borrow the file login's identity.
            let account = if file.as_ref().is_none_or(|file| {
                non_empty_str(file.get("refreshToken")) == non_empty_str(item.get("refreshToken"))
            }) {
                self.account.clone()
            } else {
                Map::new()
            };
            Profile {
                oauth: item,
                account,
            }
        });
        file.map(|oauth| Profile {
            oauth,
            account: self.account.clone(),
        })
        .into_iter()
        .chain(item)
    }
}

fn same_login(login: &Profile, stored: &Profile) -> bool {
    login
        .identity()
        .zip(stored.identity())
        .is_some_and(|(a, b)| a.same_account(&b))
        && login.refresh_token() == stored.refresh_token()
}

impl<'a> ActiveGuard<'a> {
    pub(crate) fn acquire(
        store: &'a StoreLock,
        held: Option<&'a StoreLock>,
        mode: keychain::Mode,
        discard: bool,
    ) -> AuthResult<Self> {
        let accounts = match held {
            Some(lock) => writer_receipt::lock_active(&[store, lock])?,
            None => writer_receipt::lock_active(&[store])?,
        };
        Ok(Self {
            _store: store,
            _accounts: accounts,
            mode,
            discard,
            archived_files: vec![],
        })
    }

    /// Preflight save before overwriting a profile, and refresh before the
    /// exchange can consume a token. Recheck at the actual active write too.
    pub(crate) fn preflight(&mut self, saving: Option<(&str, &Profile)>) -> AuthResult<()> {
        self.protect(saving, None).map(|_| ())
    }

    pub(crate) fn take_archives(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.archived_files)
    }

    pub(super) fn before_write(
        &mut self,
        exchanged: Option<&Profile>,
    ) -> AuthResult<Option<Map<String, Value>>> {
        self.protect(None, exchanged)
    }

    fn protect(
        &mut self,
        saving: Option<(&str, &Profile)>,
        exchanged: Option<&Profile>,
    ) -> AuthResult<Option<Map<String, Value>>> {
        if self.discard {
            return Ok(None);
        }
        let snapshot = Snapshot::read(self.mode)?;
        for login in snapshot.logins().filter(|p| p.refresh_token().is_some()) {
            // The source of a save will have an independent copy before projection.
            if saving.is_some_and(|(_, profile)| same_login(&login, profile)) {
                continue;
            }
            let saved = saved_copies(&login, saving.map(|(name, _)| name), exchanged)?;
            let bytes = serde_json::to_vec(&login.to_value()).map_err(|_| protection_failure())?;
            let outgoing = OutgoingLogin {
                contents: &bytes,
                refreshable: true,
                saved: &saved,
            };
            if let Protection::Archived(path) =
                active_guard::protect(&outgoing, &required_secret_dir()?)
                    .map_err(|_| protection_failure())?
            {
                eprintln!(
                    "claude-cli: archived the unsaved login to {}",
                    path.display()
                );
                self.archived_files.push(path);
            }
        }
        if Snapshot::read(self.mode)? != snapshot {
            return Err(protection_failure());
        }
        Ok(snapshot.item)
    }
}

fn saved_copies(
    login: &Profile,
    replacing: Option<&str>,
    exchanged: Option<&Profile>,
) -> AuthResult<Vec<SavedCopy>> {
    let Some(owner) = login.identity() else {
        return Ok(vec![]);
    };
    // A completed exchange and profile write prove order for exactly its
    // input token. Access-token expiry says nothing about refresh order.
    if exchanged.is_some_and(|old| same_login(login, old)) {
        return Ok(vec![SavedCopy::Newer]);
    }
    let mut saved = vec![];
    for name in list_profiles().map_err(|_| protection_failure())? {
        if Some(name.as_str()) == replacing || profile_file(&name)?.is_symlink() {
            continue;
        }
        if let Ok(profile) = read_profile(&name)
            && profile.refresh_token().is_some()
            && profile
                .identity()
                .is_some_and(|other| owner.same_account(&other))
        {
            saved.push(if profile.refresh_token() == login.refresh_token() {
                SavedCopy::SameToken
            } else {
                SavedCopy::OlderOrUnknown
            });
        }
    }
    Ok(saved)
}
