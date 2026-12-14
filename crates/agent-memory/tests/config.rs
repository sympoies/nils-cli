//! Switch and directory resolution.

use std::collections::BTreeMap;
use std::path::PathBuf;

use agent_memory::ArchiveConfig;
use pretty_assertions::assert_eq;

fn resolve(env: &[(&str, &str)], file: Option<&str>) -> ArchiveConfig {
    let env: BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    ArchiveConfig::resolve(
        &|key| env.get(key).cloned(),
        file,
        PathBuf::from("/data/agent-session/conversations"),
    )
}

#[test]
fn defaults_enable_user_and_final_only() {
    let config = resolve(&[], None);
    assert_eq!(
        config.dir,
        PathBuf::from("/data/agent-session/conversations")
    );
    assert!(config.user && config.final_answer);
    assert!(!config.mail_in && !config.mail_out && !config.notice);
}

#[test]
fn the_config_file_overrides_defaults_and_the_environment_overrides_the_file() {
    let file = "[archive]\nuser = false\nmail_in = true\ndir = \"/custom\"\n";
    let config = resolve(&[], Some(file));
    assert!(!config.user && config.mail_in && config.final_answer);
    assert_eq!(config.dir, PathBuf::from("/custom"));

    let config = resolve(
        &[
            ("AGENT_SESSION_ARCHIVE_USER", "1"),
            ("AGENT_SESSION_ARCHIVE_MAIL_IN", "false"),
            ("AGENT_SESSION_ARCHIVE_NOTICE", "true"),
            ("AGENT_SESSION_ARCHIVE_DIR", "/from-env"),
        ],
        Some(file),
    );
    assert!(config.user && !config.mail_in && config.notice);
    assert_eq!(config.dir, PathBuf::from("/from-env"));
}

#[test]
fn an_unreadable_config_file_falls_back_to_defaults() {
    let config = resolve(&[], Some("this is = not [valid toml"));
    assert!(config.user && config.final_answer && !config.notice);
}
