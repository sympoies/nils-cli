//! Top-level integration test harness. Individual test modules live under
//! `tests/integration/`.

mod integration {
    mod activity;
    mod agent_attribution_guard;
    mod auth_status;
    mod cli;
    mod comment_edit;
    mod completion_sync;
    mod completions;
    mod config_check;
    mod conformance;
    mod declared_test_scopes;
    mod exit_codes;
    mod exit_codes_full;
    mod fixture_lint;
    mod forgejo_http;
    mod github_permission;
    mod gitlab_merge_fixture;
    mod hook_redeliver;
    mod inbox;
    mod issue_atoms;
    mod issue_events;
    mod issue_label_events;
    mod issue_tracker;
    mod kind_parity;
    mod label_hold_compatibility;
    mod label_ops;
    mod language_check;
    mod ledger_blank_comment_probe;
    mod local_ops;
    mod local_path_guard;
    mod merge_review_opt_out;
    mod operation_effect;
    mod org_hook;
    mod parity;
    mod pr_checks_github;
    mod pr_checks_gitlab;
    mod pr_create;
    mod pr_deliver;
    mod pr_deliver_chain;
    mod pr_merge;
    mod pr_merge_admission;
    mod pr_merge_rescue;
    mod pr_pending_review;
    mod pr_pending_review_recovery;
    mod pr_review;
    mod pr_review_dismiss;
    mod pr_review_edit;
    mod pr_review_handoff;
    mod pr_review_handoff_head_rebind;
    mod pr_review_handoff_sync;
    mod pr_review_loop;
    mod pr_reviews;
    mod pr_wait_checks;
    mod private_terms;
    mod provider_mutations;
    mod provider_registry;
    mod rate_limit_gate;
    mod read_metadata;
    mod rebase_fixture;
    mod release_lifecycle;
    mod repo_bootstrap;
    mod repo_bootstrap_github;
    mod repo_bootstrap_gitlab;
    mod repo_freeze;
    mod repo_hook;
    mod repo_push_default;
    mod repo_security;
    mod repo_view;
    mod required_check_gate;
    mod run_cancel;
    mod run_rerun;
    mod run_start_job;
    mod search;
    mod security_code_scanning;
    mod stacked_branch;
    mod support;
    mod test_first_kinds;
    mod test_first_publication_portability;
    mod tracker_grammar;
    mod validations;
}
#[path = "integration/identity.rs"]
mod identity;
#[cfg(unix)]
#[path = "integration/identity_cache.rs"]
mod identity_cache;
#[cfg(unix)]
#[path = "integration/identity_caller_site.rs"]
mod identity_caller_site;
#[cfg(unix)]
#[path = "integration/identity_github_app.rs"]
mod identity_github_app;
#[cfg(unix)]
#[path = "integration/identity_read_fallback.rs"]
mod identity_read_fallback;
#[cfg(unix)]
#[path = "integration/identity_unasserted.rs"]
mod identity_unasserted;
#[path = "integration/identity_usage.rs"]
mod identity_usage;
#[cfg(unix)]
#[path = "integration/identity_write_queue.rs"]
mod identity_write_queue;
