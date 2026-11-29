//! Relative `private_key_file` values name a file next to the policy file, so one policy
//! deploys to hosts whose home directories differ. No `~` or environment expansion.
use super::super::Policy;
use super::super::policy::Credential;
use std::path::Path;

/// Resolve each relative App key path against the policy directory. Validation already
/// refused `..` components, so a resolved path stays inside that directory.
pub(in super::super) fn anchor_relative_keys(policy: &mut Policy, policy_dir: &Path) {
    for credential in policy.credentials.values_mut() {
        if let Credential::GithubApp(app) = credential
            && app.private_key_file.is_relative()
        {
            app.private_key_file = policy_dir.join(&app.private_key_file);
        }
    }
}
