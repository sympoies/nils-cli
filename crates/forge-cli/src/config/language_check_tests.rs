use super::ForgeConfig;
use pretty_assertions::assert_eq;

#[test]
fn language_check_checkout_cannot_set_user_policy() {
    let repo =
        ForgeConfig::parse_content("[language_check]\nenabled = true\ndefault = 'en'").unwrap();
    assert_eq!(repo, ForgeConfig::default());
}
