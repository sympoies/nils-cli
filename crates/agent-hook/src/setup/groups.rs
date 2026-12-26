use super::*;

pub fn policy_groups(loaded: &LoadedPolicy, product: Product) -> Vec<HookGroup> {
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    for rule in &loaded.bundle.rules {
        if !rule.products.contains(&product) {
            continue;
        }
        for event in &rule.events {
            let group = HookGroup {
                event: event.clone(),
                matcher: rule.matcher.clone(),
            };
            if seen.insert((group.event.clone(), group.matcher.clone())) {
                groups.push(group);
            }
        }
    }
    groups
}

/// Render only the managed dispatch groups for a fresh Claude session.
/// Never open the user's provider settings or import other provider state.
pub fn claude_session_settings() -> Result<Vec<u8>, HookError> {
    let layout = Layout::resolve(None, None)?;
    if let Err(error) = fs::symlink_metadata(&layout.config_path)
        && error.kind() == io::ErrorKind::NotFound
    {
        return Ok(b"{}".to_vec());
    }
    let policy = crate::contract::load(&layout, None)?;
    let mut settings = json!({});
    for group in policy_groups(&policy, Product::Claude) {
        append_json_group(&mut settings, Product::Claude, &group)?;
    }
    let bytes = settings.to_string().into_bytes();
    validate_candidate_size(Some(&bytes))?;
    Ok(bytes)
}
