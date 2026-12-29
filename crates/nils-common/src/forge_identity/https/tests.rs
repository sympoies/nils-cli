use super::*;
use nils_test_support::{GlobalStateLock, StubBinDir, prepend_path};
use pretty_assertions::assert_eq;

#[cfg(unix)]
#[test]
fn accepts_unknown_from_active_apple_git_bundle() {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let lock = GlobalStateLock::new();
    let bins = StubBinDir::new();
    let _path = prepend_path(&lock, bins.path());
    let root = tempfile::tempdir().unwrap();
    for layout in [
        "Applications/Xcode.app/Contents/Developer/usr",
        "Library/Developer/CommandLineTools/usr",
    ] {
        let usr = root.path().join(layout);
        let file = usr.join("share/git-core/gitconfig");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for dir in file
            .parent()
            .unwrap()
            .ancestors()
            .take_while(|p| *p != root.path())
        {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let records = format!(
            "unknown\0file:{}\0credential.helper\0global\0file:global\0credential.helper\0",
            file.display()
        );
        let inspect = || {
            check_scopes(
                records.as_bytes(),
                "untrusted",
                "unavailable",
                apple_git::active_config(root.path()),
            )
        };
        bins.write_exe("git", "#!/bin/sh\necho /other/usr/libexec/git-core\n");
        assert_eq!(inspect().unwrap_err().code, "unavailable");
        bins.write_exe(
            "git",
            &format!(
                "#!/bin/sh\ntest \"$1\" = --exec-path && echo '{}/libexec/git-core'\n",
                usr.display()
            ),
        );
        assert!(inspect().is_ok());

        fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();
        assert_eq!(inspect().unwrap_err().code, "unavailable");
        fs::remove_file(&file).unwrap();
        symlink("other", &file).unwrap();
        fs::write(file.with_file_name("other"), "").unwrap();
        assert_eq!(inspect().unwrap_err().code, "unavailable");
    }
}

#[test]
fn refuses_unknown_from_another_file_without_disclosing_value() {
    let lock = GlobalStateLock::new();
    let bins = StubBinDir::new();
    bins.write_exe(
        "git",
        r#"#!/bin/sh
case "$1" in
--exec-path) echo /Applications/Xcode.app/Contents/Developer/usr/libexec/git-core;;
config)
  printf 'unknown\0'
  case " $* " in
    *' --show-origin '*) printf 'file:/other/gitconfig\0';;
  esac
  case " $* " in
    *' --name-only '*) printf 'http.proxy\0';;
    *) printf 'http.proxy\nPRIVATE_PROXY_VALUE\0';;
  esac;;
esac
"#,
    );
    let _path = prepend_path(&lock, bins.path());
    let error = reject_local_transport(None).unwrap_err();
    assert_eq!(error.code, "identity_transport_config_unavailable");
    let detail = error.to_string();
    assert!(detail.contains("unknown") && detail.contains("http.proxy"));
    assert!(!detail.contains("PRIVATE_PROXY_VALUE"));
}

#[test]
fn only_unknown_file_records_can_use_the_bundle_exception() {
    for (scope, origin, code) in [
        ("command", "file:bundle", "unavailable"),
        ("unknown", "command line:", "unavailable"),
        ("local", "file:bundle", "untrusted"),
        ("worktree", "file:bundle", "untrusted"),
    ] {
        let records = format!(
            "system\0file:system\0http.proxy\0{scope}\0{origin}\0http.https://private.invalid/.proxy\0"
        );
        let err =
            check_scopes(records.as_bytes(), "untrusted", "unavailable", |_| true).unwrap_err();
        assert_eq!(err.code, code);
        assert_eq!(
            err.detail.unwrap(),
            format!("refused http.<redacted>.proxy in {scope} scope")
        );
    }
}
