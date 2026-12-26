use super::*;
use crate::runtime_environment::local_claude_fixture as fixture;
use pretty_assertions::{assert_eq, assert_ne};
use std::os::unix::fs::MetadataExt;

#[test]
fn local_claude_direct_saves_are_private_per_session() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tmux = logging_tmux(root, &root.join("tmux.log"));
    let _env = fixture::install(&lock, root, &tmux);
    let st = state(root, Some(TOKEN), tmux.clone());
    fixture::require_trusted_start(root);
    let start = |id| {
        fixture::start(&st.context, root, &tmux, id).unwrap();
        let record = load_session_record(&st.context, id).unwrap();
        fixture::check(root, &record)
    };
    assert_ne!(start("local-first"), start("local-second"));
}

#[tokio::test]
async fn local_claude_console_save_bypasses_default_account() {
    let lock = GlobalStateLock::new();
    for linked in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tmux = logging_tmux(root, &root.join("tmux.log"));
        let _env = fixture::install(&lock, root, &tmux);
        let broker = claude_broker_fixture(&lock, root);
        fixture::require_trusted_start(root);
        let account = broker.config_dir("alpha").join("settings.json");
        let other = broker.config_dir("beta").join("settings.json");
        fs::write(&other, "{}").unwrap();
        let user = root.join(".claude/settings.json");
        if linked {
            symlink(&user, &account).unwrap();
        } else {
            fs::write(&account, fixture::ORIGINAL).unwrap();
        }
        let inode = fs::symlink_metadata(&account).unwrap().ino();
        let st = state(root, Some(TOKEN), tmux);
        let (status, body) = call(
            router(st.clone()),
            post_json(
                "/sessions",
                Some(TOKEN),
                json!({"agent":"claude","id":"local-console","cwd":root,"agent_args":fixture::args()}),
            ),
        ).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fs::read_to_string(&account).unwrap(), fixture::ORIGINAL);
        assert_eq!(fs::read_to_string(&other).unwrap(), "{}");
        assert_eq!(fs::symlink_metadata(&account).unwrap().ino(), inode);
        if linked {
            assert_eq!(fs::read_link(&account).unwrap(), user);
        }
        let record = load_session_record(&st.context, "local-console").unwrap();
        let dir = fixture::check(root, &record);
        assert!(!crate::claude_account::has_binding_state(&record));
        assert!(!broker.calls().contains("materialize"));
        assert!(!body.to_string().contains(dir.to_str().unwrap()));
        assert!(!body.to_string().contains("127.0.0.1:9/custom"));
    }
}

#[test]
fn local_claude_refuses_linked_config_parent_before_launch() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tmux = logging_tmux(root, &root.join("tmux.log"));
    let _env = fixture::install(&lock, root, &tmux);
    let st = state(root, Some(TOKEN), tmux.clone());
    symlink(root.join(".claude"), root.join("local-claude")).unwrap();
    let error = fixture::start(&st.context, root, &tmux, "unsafe-root").unwrap_err();
    assert_eq!(error.code(), "local-claude-config-unavailable");
    assert!(!format!("{error:?}").contains(root.to_str().unwrap()));
    assert!(!root.join("destination").exists());
}

#[tokio::test]
async fn local_claude_refuses_an_explicit_account_before_materialization() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tmux = logging_tmux(root, &root.join("tmux.log"));
    let _env = fixture::install(&lock, root, &tmux);
    let broker = claude_broker_fixture(&lock, root);
    let st = state(root, Some(TOKEN), tmux);
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions", Some(TOKEN),
            json!({"agent":"claude","cwd":root,"claude_account":"alpha","agent_args":fixture::args()}),
        ),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "local-claude-account-conflict");
    assert!(!broker.calls().contains("materialize"));
    assert!(!root.join("destination").exists());
}

#[test]
fn local_claude_does_not_infer_folder_trust() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tmux = logging_tmux(root, &root.join("tmux.log"));
    let _env = fixture::install(&lock, root, &tmux);
    let st = state(root, Some(TOKEN), tmux.clone());
    let cwd = root.canonicalize().unwrap();
    let source = root.join(".claude.json");
    for id in ["missing", "invalid", "other", "linked"] {
        match id {
            "missing" => {}
            "invalid" => fs::write(&source, "{").unwrap(),
            "other" => fs::write(
                &source,
                json!({"projects":{
                    (cwd.parent().unwrap().to_str().unwrap()):{"hasTrustDialogAccepted":true},
                    (cwd.to_str().unwrap()):{"hasTrustDialogAccepted":"true"}
                }})
                .to_string(),
            )
            .unwrap(),
            _ => {
                let target = root.join("other.json");
                fs::write(
                    &target,
                    json!({"projects":{
                        (cwd.to_str().unwrap()):{"hasTrustDialogAccepted":true}
                    }})
                    .to_string(),
                )
                .unwrap();
                fs::remove_file(&source).unwrap();
                symlink(target, &source).unwrap();
            }
        }
        fixture::start(&st.context, root, &tmux, id).unwrap();
        let record = load_session_record(&st.context, id).unwrap();
        let path = fixture::check(root, &record).join(".claude.json");
        let seed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            seed,
            json!({"hasCompletedOnboarding":true,"hasSeenAutoDefaultNotice":true})
        );
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o600);
    }
}
