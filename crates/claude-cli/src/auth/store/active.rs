use super::*;

impl ActiveGuard<'_> {
    /// Replace only the active OAuth fields. The exchange input, if present,
    /// belongs to the rotated profile already persisted by this command.
    pub(crate) fn write(
        &mut self,
        oauth: &Map<String, Value>,
        account: &Map<String, Value>,
        exchanged: Option<&Profile>,
    ) -> AuthResult<ActiveWrite> {
        let item = self.before_write(exchanged)?;
        crate::auth::writer_receipt::invalidate_active()?;
        let access = access_only_oauth(oauth);
        let credentials_file = credentials_file().ok_or_else(|| {
            AuthError::runtime("config-dir-unresolved", "cannot resolve ~/.claude")
        })?;
        write_access_credentials(&credentials_file, &access)?;

        let config_file = global_config_file().ok_or_else(|| {
            AuthError::runtime("config-dir-unresolved", "cannot resolve ~/.claude.json")
        })?;
        let config_updated = write_config_account(&config_file, account, Map::new())?;

        let keychain = keychain::project_active(&access, self.mode, item, self.discard)?;
        if let Some(token) = non_empty_str(access.get("accessToken")) {
            crate::prompt_segment::bind_prompt_token(token);
        }
        Ok(ActiveWrite {
            archived_files: self.take_archives(),
            credentials_file,
            config_updated,
            keychain,
        })
    }
}
