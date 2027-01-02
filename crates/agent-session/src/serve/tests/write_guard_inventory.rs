use pretty_assertions::assert_eq;

/// Paths that write to a tmux session and cannot each be driven from a small
/// fixture (provider control, boundary tokens, resume moves, recovery loops)
/// keep their cache write guard by construction. This inventory fails when a
/// guard is deleted; the behavioural pins live beside the routes they drive.
const GUARDS: &[(&str, &str, usize)] = &[
    ("serve.rs", include_str!("../../serve.rs"), 9),
    (
        "lifecycle_request.rs",
        include_str!("../lifecycle_request.rs"),
        1,
    ),
    ("cleanup.rs", include_str!("../cleanup.rs"), 1),
    ("console_start.rs", include_str!("../console_start.rs"), 1),
    ("attach_input.rs", include_str!("../attach_input.rs"), 1),
    (
        "continuation_notices.rs",
        include_str!("../continuation_notices.rs"),
        2,
    ),
    ("create.rs", include_str!("../create.rs"), 2),
    (
        "prompt_receipts/draft_clear.rs",
        include_str!("../prompt_receipts/draft_clear.rs"),
        1,
    ),
    ("interrupt.rs", include_str!("../interrupt.rs"), 1),
    (
        "prompt_receipts.rs",
        include_str!("../prompt_receipts.rs"),
        1,
    ),
    (
        "prompt_receipts/codex_shell.rs",
        include_str!("../prompt_receipts/codex_shell.rs"),
        1,
    ),
    (
        "structured_prompt.rs",
        include_str!("../structured_prompt.rs"),
        2,
    ),
    ("tmux_poll.rs", include_str!("../tmux_poll.rs"), 1),
    ("tmux_cache.rs", include_str!("../tmux_cache.rs"), 2),
    (
        "account_drain/claude.rs",
        include_str!("../account_drain/claude.rs"),
        2,
    ),
    (
        "resume_start/move_routes.rs",
        include_str!("../resume_start/move_routes.rs"),
        1,
    ),
    (
        "terminal_notification/native_notice.rs",
        include_str!("../terminal_notification/native_notice.rs"),
        1,
    ),
];

#[test]
fn every_tmux_writing_path_keeps_its_cache_write_guard() {
    for (path, source, expected) in GUARDS {
        assert_eq!(
            source.matches("Mutation(").count(),
            *expected,
            "{path} changed its read cache write guards"
        );
    }
}
