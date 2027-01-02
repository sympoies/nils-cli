/// Keep the listener alive for the test thread, including repeated spawns
/// from a single command. A cold socket would start a real host service.
pub fn isolate(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        use nils_test_support::tempdir::ScopedTempDir;
        use std::os::unix::net::UnixListener;

        thread_local! {
            // tempdir-leak-audit: allow — the test thread drops its thread-local cache on exit.
            static CACHE: (ScopedTempDir, UnixListener) = {
                let (dir, socket) = nils_test_support::short_socket_path("cache.sock");
                let listener = UnixListener::bind(socket).expect("bind private test cache");
                (dir, listener)
            };
        }
        CACHE.with(|(dir, _)| command.env("SCCACHE_SERVER_UDS", dir.path().join("cache.sock")));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}
