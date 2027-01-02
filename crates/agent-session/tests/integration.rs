#[path = "common/claude_env.rs"]
mod claude_env;
#[path = "common/serve_fixture.rs"]
mod serve_fixture;
#[path = "common/serve_shutdown.rs"]
mod serve_shutdown;

#[path = "integration/activity_setup.rs"]
mod activity_setup;
#[path = "integration/admission.rs"]
mod admission;
#[path = "integration/archive_batch.rs"]
mod archive_batch;
#[path = "integration/archive_codex_files.rs"]
mod archive_codex_files;
#[path = "integration/archive_commands.rs"]
mod archive_commands;
#[path = "integration/archive_dropped_links.rs"]
mod archive_dropped_links;
#[path = "integration/archive_machine_prompts.rs"]
mod archive_machine_prompts;
#[path = "integration/archive_origin.rs"]
mod archive_origin;
#[path = "integration/archive_reconcile.rs"]
mod archive_reconcile;
#[path = "integration/archive_remove.rs"]
mod archive_remove;
#[path = "integration/archive_roles.rs"]
mod archive_roles;
#[path = "integration/archive_transition.rs"]
mod archive_transition;
#[path = "integration/archive_unmarked_copies.rs"]
mod archive_unmarked_copies;
#[path = "integration/archive_without_role.rs"]
mod archive_without_role;
#[path = "integration/attested_create.rs"]
mod attested_create;
#[path = "integration/board.rs"]
mod board;
#[path = "integration/broker_retirement.rs"]
mod broker_retirement;
#[path = "integration/bundle.rs"]
mod bundle;
#[path = "integration/claude_doctor.rs"]
mod claude_doctor;
#[path = "integration/cli.rs"]
mod cli;
#[path = "integration/cli_launch_env.rs"]
mod cli_launch_env;
#[path = "integration/codex_daemon.rs"]
mod codex_daemon;
#[path = "integration/codex_notify.rs"]
mod codex_notify;
#[path = "integration/codex_options.rs"]
mod codex_options;
#[path = "integration/codex_resume_identity.rs"]
mod codex_resume_identity;
#[path = "integration/context_usage.rs"]
mod context_usage;
#[path = "integration/conversation_archive.rs"]
mod conversation_archive;
#[path = "integration/coordination.rs"]
mod coordination;
#[path = "integration/coordination_server.rs"]
mod coordination_server;
#[path = "integration/daemon_teardown.rs"]
mod daemon_teardown;
#[path = "integration/delete_guards.rs"]
mod delete_guards;
#[path = "integration/diagnose.rs"]
mod diagnose;
#[path = "integration/doctor.rs"]
mod doctor;
#[path = "integration/gitlab_coordination.rs"]
mod gitlab_coordination;
#[path = "integration/input_origin.rs"]
mod input_origin;
#[path = "integration/launch_window.rs"]
mod launch_window;
#[path = "integration/lineage.rs"]
mod lineage;
#[path = "integration/mailbox_any_unread.rs"]
mod mailbox_any_unread;
#[path = "integration/mailbox_authority.rs"]
mod mailbox_authority;
#[path = "integration/mailbox_burst.rs"]
mod mailbox_burst;
#[path = "integration/mailbox_expiry.rs"]
mod mailbox_expiry;
#[path = "integration/mailbox_quota_warning.rs"]
mod mailbox_quota_warning;
#[path = "integration/metadata.rs"]
mod metadata;
#[path = "integration/owner_capability_recovery.rs"]
mod owner_capability_recovery;
#[path = "integration/readiness.rs"]
mod readiness;
#[path = "integration/reply_deadline.rs"]
mod reply_deadline;
#[path = "integration/restart_diagnostic.rs"]
mod restart_diagnostic;
#[path = "integration/resume_contention.rs"]
mod resume_contention;
#[path = "integration/resume_mail.rs"]
mod resume_mail;
#[path = "integration/resume_status.rs"]
mod resume_status;
#[path = "integration/resumed_thread.rs"]
mod resumed_thread;
#[path = "integration/retitle_v3.rs"]
mod retitle_v3;
#[path = "integration/session_mode.rs"]
mod session_mode;
#[path = "integration/tmp_sweep.rs"]
mod tmp_sweep;
#[path = "integration/work_context_admission.rs"]
mod work_context_admission;

/// Provide only the tools used by the fake tmux, even when the system
/// tool directories also contain sccache.
fn install_launch_tools(bin: &std::path::Path) {
    for tool in [
        "awk", "cat", "chmod", "cksum", "date", "dirname", "grep", "head", "mkdir", "ps",
        "python3", "rm", "sed", "sh", "sleep", "tr",
    ] {
        std::os::unix::fs::symlink(
            nils_common::process::find_in_path(tool).unwrap(),
            bin.join(tool),
        )
        .unwrap();
    }
}

// The serve fixture clears PATH before running private tmux wrappers.
fn real_tmux_path() -> std::path::PathBuf {
    let tmux = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("tmux"))
        .find(|path| path.is_file())
        .expect("tmux executable");
    std::path::absolute(tmux).expect("absolute tmux path")
}

/// Provider binaries an integration run resolves when a test pins none. The path
/// cannot exist, so no test reaches an installed provider CLI through `PATH`.
const UNPINNED_PROVIDER_BIN: &str = "/nonexistent/agent-session-unpinned-test-agent";

/// Command options for the `agent-session` binary with provider binaries pinned
/// away from `PATH`; host provider config overrides are removed unless a test
/// explicitly owns one in its environment entries.
fn hermetic_provider_options(dir: &std::path::Path) -> nils_test_support::cmd::CmdOptions {
    nils_test_support::cmd::CmdOptions::new()
        .with_cwd(dir)
        .with_env_remove_many(&["CLAUDE_CONFIG_DIR", "CODEX_HOME"])
        // Per-session TMPDIR directories land under AGENT_HOME; keep them in the test directory.
        .with_env("AGENT_HOME", &dir.join("agent-home").to_string_lossy())
        .with_env("AGENT_SESSION_CODEX_BIN", UNPINNED_PROVIDER_BIN)
        .with_env("AGENT_SESSION_CLAUDE_BIN", UNPINNED_PROVIDER_BIN)
}

#[path = "integration/origin.rs"]
mod origin;

#[path = "integration/mailbox_reminder.rs"]
mod mailbox_reminder;

#[path = "integration/delete_escaped.rs"]
mod delete_escaped;

#[path = "integration/broker_proof.rs"]
mod broker_proof;

#[path = "integration/notice_start.rs"]
mod notice_start;

#[path = "integration/start_resume.rs"]
mod start_resume;

#[path = "integration/title.rs"]
mod title;

#[path = "integration/mailbox_sender_relation.rs"]
mod mailbox_sender_relation;

#[path = "integration/start_resume_move.rs"]
mod start_resume_move;

#[path = "integration/send_labels.rs"]
mod send_labels;
