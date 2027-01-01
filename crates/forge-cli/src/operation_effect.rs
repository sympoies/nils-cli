use std::ffi::OsString;

use nils_common::cli_contract::{Envelope, OutputFormat, exit, schema_version_for};
use nils_common::execution_effect::{
    Effect, OperationEffectDescriptor, OperationEffectInput, ProviderEffect,
};

use crate::cli::{
    ActivityArgs, AuthArgs, AuthCommand, Cli, Command, CommentCommand, IdentityArgs,
    IdentityCommand, IdentityQueueArgs, IdentityQueueCommand, InboxArgs, InboxCommand, IssueArgs,
    IssueCommand, IssueTrackerCommand, LabelArgs, LabelCommand, OrgArgs, OrgCommand,
    OrgHookCommand, PrArgs, PrCommand, PrPendingReviewCommand, PrReviewCommand,
    PrReviewHandoffCommand, PrReviewLoopCommand, ReleaseCommand, RepoArgs, RepoCommand,
    RepoHookCommand, RepoSettingsArgs, RepoSettingsCommand, ReviewThreadsCommand, SearchArgs,
    SecurityAlertsCommand, SecurityArgs, SecurityCommand, WorkflowCommand,
};

pub fn run(argv: Vec<OsString>, format: OutputFormat) -> i32 {
    let parsed = match super::cli::parse_or_exit(argv.clone()) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let (operation, effect, provider_effect, reads) = classify(&parsed);
    let targets = parsed.repo.iter().cloned().collect::<Vec<_>>();
    let descriptor = match OperationEffectDescriptor::for_current_process(OperationEffectInput {
        tool: "forge-cli",
        release: env!("CARGO_PKG_VERSION"),
        operation,
        effect,
        provider_effect,
        managed_state_reads: reads.into_iter().map(str::to_string).collect(),
        argv: &argv,
        targets: &targets,
    }) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            return nils_common::cli_contract::emit_parse_error(
                "forge-cli",
                format,
                "operation-effect-binding-failed",
                &error,
            );
        }
    };
    emit(format, descriptor)
}

fn protection_effect(
    operation: &'static str,
    apply: bool,
) -> (&'static str, Effect, ProviderEffect, Vec<&'static str>) {
    let (effect, provider) = if apply {
        (Effect::Mutation, ProviderEffect::NetworkWrite)
    } else {
        (Effect::ReadOnly, ProviderEffect::NetworkRead)
    };
    (
        operation,
        effect,
        provider,
        vec!["provider", "identity_policy"],
    )
}

pub(crate) fn classify(cli: &Cli) -> (&'static str, Effect, ProviderEffect, Vec<&'static str>) {
    let network = ProviderEffect::NetworkRead;
    let read = Effect::ReadOnly;
    let mutation = Effect::Mutation;
    match &cli.command {
        Some(Command::Release(crate::cli::ReleaseArgs {
            command: ReleaseCommand::View(_),
        })) => (
            "release.view",
            read,
            network,
            vec!["provider", "identity_policy"],
        ),
        Some(Command::Release(args)) => (
            match args.command {
                ReleaseCommand::Create(_) => "release.create",
                ReleaseCommand::Upload(_) => "release.upload",
                ReleaseCommand::Edit(_) => "release.edit",
                ReleaseCommand::Delete(_) => "release.delete",
                ReleaseCommand::DeleteAsset(_) => "release.delete-asset",
                ReleaseCommand::View(_) => unreachable!("read handled above"),
            },
            mutation,
            ProviderEffect::NetworkWrite,
            Vec::new(),
        ),
        Some(Command::Run(args)) => (
            match args.command {
                crate::cli::RunCommand::Rerun(_) => "run.rerun",
                crate::cli::RunCommand::Approve(_) => "run.approve",
                crate::cli::RunCommand::Cancel(_) => "run.cancel",
                crate::cli::RunCommand::StartJob(_) => "run.start-job",
            },
            mutation,
            ProviderEffect::NetworkWrite,
            vec!["provider", "identity_policy"],
        ),
        Some(Command::Workflow(args)) => (
            match args.command {
                WorkflowCommand::Dispatch(_) => "workflow.dispatch",
            },
            mutation,
            ProviderEffect::NetworkWrite,
            Vec::new(),
        ),
        Some(Command::Comment(crate::cli::CommentArgs {
            command: CommentCommand::Redact(args),
        })) if args.inspect => (
            "comment.redact",
            read,
            network,
            vec!["provider", "identity_policy"],
        ),
        Some(Command::Comment(args)) => (
            match args.command {
                CommentCommand::Edit(_) => "comment.edit",
                CommentCommand::Delete(_) => "comment.delete",
                CommentCommand::Redact(_) => "comment.redact",
            },
            mutation,
            ProviderEffect::NetworkWrite,
            Vec::new(),
        ),
        Some(Command::Auth(AuthArgs {
            command: Some(AuthCommand::Status),
        })) => ("auth.status", read, network, vec!["provider_auth"]),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::View),
        })) => ("repo.view", read, network, vec!["git_remote", "provider"]),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::List(_)),
        })) => ("repo.list", read, network, vec!["provider"]),
        Some(Command::Security(SecurityArgs { command })) => match command {
            SecurityCommand::Alerts(args) => match args.command {
                SecurityAlertsCommand::List(_) => {
                    ("security.alerts.list", read, network, vec!["provider"])
                }
                SecurityAlertsCommand::View(_) => {
                    ("security.alerts.view", read, network, vec!["provider"])
                }
                SecurityAlertsCommand::Dismiss(_) => (
                    "security.alerts.dismiss",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
                SecurityAlertsCommand::Reopen(_) => (
                    "security.alerts.reopen",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
            },
            SecurityCommand::Settings(_) => {
                ("security.settings.view", read, network, vec!["provider"])
            }
        },
        Some(Command::Repo(RepoArgs {
            command:
                Some(
                    command @ (RepoCommand::Archive(_)
                    | RepoCommand::Unarchive(_)
                    | RepoCommand::Delete(_)),
                ),
        })) => (
            match command {
                RepoCommand::Archive(_) => "repo.archive",
                RepoCommand::Unarchive(_) => "repo.unarchive",
                _ => "repo.delete",
            },
            mutation,
            ProviderEffect::NetworkWrite,
            vec!["provider", "identity_policy"],
        ),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::BranchProtection(cmd)),
        })) => protection_effect(
            cmd.operation(),
            matches!(cmd, crate::cli::BranchProtectionCommand::Replace { .. }) && !cli.dry_run,
        ),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Ruleset(cmd)),
        })) => protection_effect(
            cmd.operation(),
            matches!(cmd, crate::cli::RulesetCommand::Replace { .. }) && !cli.dry_run,
        ),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Settings(RepoSettingsArgs { command })),
        })) => match command {
            RepoSettingsCommand::View(_) => (
                "repo.settings.view",
                read,
                network,
                vec!["provider", "identity_policy"],
            ),
            RepoSettingsCommand::Diff(_) => (
                "repo.settings.diff",
                read,
                network,
                vec!["provider", "identity_policy"],
            ),
            RepoSettingsCommand::Apply(_) => (
                "repo.settings.apply",
                mutation,
                ProviderEffect::NetworkWrite,
                vec!["provider", "identity_policy"],
            ),
        },
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Hook(args)),
        })) => match args.command {
            RepoHookCommand::List => ("repo.hook.list", read, network, vec!["provider"]),
            RepoHookCommand::SetUrl(_) => hook_write("repo.hook.set-url"),
            RepoHookCommand::SetActive(_) => hook_write("repo.hook.set-active"),
            RepoHookCommand::Redeliver(_) => hook_write("repo.hook.redeliver"),
            RepoHookCommand::Batch(_) => hook_write("repo.hook.batch"),
        },
        Some(Command::Org(OrgArgs {
            command: OrgCommand::Hook(args),
            ..
        })) => match args.command {
            OrgHookCommand::List => ("org.hook.list", read, network, vec!["provider"]),
            OrgHookCommand::Create(_) => hook_write("org.hook.create"),
            OrgHookCommand::SetUrl(_) => hook_write("org.hook.set-url"),
            OrgHookCommand::SetActive(_) => hook_write("org.hook.set-active"),
            OrgHookCommand::Redeliver(_) => hook_write("org.hook.redeliver"),
            OrgHookCommand::Batch(_) => hook_write("org.hook.batch"),
        },
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Bootstrap(_)),
        })) => (
            "repo.bootstrap",
            mutation,
            ProviderEffect::NetworkWrite,
            vec!["provider", "user_config", "bootstrap_receipt"],
        ),
        Some(Command::Pr(PrArgs {
            command: Some(command),
        })) => match command {
            PrCommand::View { .. } => ("pr.view", read, network, vec!["provider"]),
            PrCommand::List(_) => ("pr.list", read, network, vec!["provider"]),
            PrCommand::Comments(_) => ("pr.comments", read, network, vec!["provider"]),
            PrCommand::Reviews(args) if args.review_id.is_some() => {
                ("pr.review-get", read, network, vec!["provider"])
            }
            PrCommand::Reviews(_) => ("pr.reviews", read, network, vec!["provider"]),
            PrCommand::Tasks(_) => ("pr.tasks", read, network, vec!["provider"]),
            PrCommand::Checks(_) => ("pr.checks", read, network, vec!["provider"]),
            PrCommand::WaitChecks(_) => ("pr.wait-checks", read, network, vec!["provider"]),
            PrCommand::ReviewThreads(args)
                if matches!(&args.command, ReviewThreadsCommand::List { .. }) =>
            {
                ("pr.review-threads.list", read, network, vec!["provider"])
            }
            PrCommand::Review(args) => match &args.command {
                Some(PrReviewCommand::Validate(validate)) => (
                    "pr.review.validate",
                    read,
                    if validate.check_diff {
                        network
                    } else {
                        ProviderEffect::LocalRead
                    },
                    if validate.check_diff {
                        vec!["local_inputs", "provider"]
                    } else {
                        vec!["local_inputs"]
                    },
                ),
                Some(PrReviewCommand::Edit(_)) => (
                    "pr.review.edit",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    vec!["local_inputs", "provider"],
                ),
                None => (
                    "pr.review.post",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
            },
            PrCommand::PendingReview(args)
                if matches!(&args.command, PrPendingReviewCommand::Inspect(_)) =>
            {
                ("pr.pending-review.inspect", read, network, vec!["provider"])
            }
            // Without this arm the whole `review-loop` family falls to the
            // `pr.mutation` / `network_write` default below, which is the right
            // answer for `observe` and `extend` and the wrong one for the two
            // that write nothing. `validate` in particular reads one local file
            // and never opens a socket, so declaring it a network write hands
            // the permission layer an authority it does not need.
            PrCommand::ReviewHandoff(args) => match &args.command {
                PrReviewHandoffCommand::Inspect(_)
                | PrReviewHandoffCommand::Check(_)
                | PrReviewHandoffCommand::TestChanges(_) => {
                    ("pr.review-handoff.read", read, network, vec!["provider"])
                }
                _ => (
                    "pr.review-handoff.write",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
            },
            PrCommand::ReviewLoop(args) => match &args.command {
                PrReviewLoopCommand::Validate(_) => (
                    "pr.review-loop.validate",
                    read,
                    ProviderEffect::LocalRead,
                    vec!["local_inputs"],
                ),
                PrReviewLoopCommand::Stats(_) => {
                    ("pr.review-loop.stats", read, network, vec!["provider"])
                }
                PrReviewLoopCommand::Inspect(_) => {
                    ("pr.review-loop.inspect", read, network, vec!["provider"])
                }
                PrReviewLoopCommand::Observe(_) => (
                    "pr.review-loop.observe",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
                PrReviewLoopCommand::Extend(_) => (
                    "pr.review-loop.extend",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
            },
            _ => (
                "pr.mutation",
                mutation,
                ProviderEffect::NetworkWrite,
                Vec::new(),
            ),
        },
        Some(Command::Issue(IssueArgs {
            command: Some(command),
        })) => match command {
            IssueCommand::View(_) => ("issue.view", read, network, vec!["provider"]),
            IssueCommand::Events(_) => (
                "issue.events",
                read,
                network,
                vec!["git_remote", "provider", "identity_policy"],
            ),
            IssueCommand::LabelEvents { .. } => (
                "issue.label-events",
                read,
                network,
                vec!["git_remote", "provider", "identity_policy"],
            ),
            IssueCommand::List(_) => ("issue.list", read, network, vec!["provider"]),
            // `lint` and a `graph` without `--write` only read. A `--body-file`
            // draft never reaches a provider, and `graph --write` on a draft
            // rewrites that local file.
            IssueCommand::Tracker(args) => match &args.command {
                IssueTrackerCommand::Lint(lint) => {
                    tracker_read("issue.tracker.lint", read, lint.body_file.is_some())
                }
                IssueTrackerCommand::Graph(graph) if graph.body_file.is_some() => tracker_read(
                    "issue.tracker.graph",
                    if graph.write { mutation } else { read },
                    true,
                ),
                IssueTrackerCommand::Graph(graph) if !graph.write => {
                    tracker_read("issue.tracker.graph", read, false)
                }
                IssueTrackerCommand::Graph(_) => (
                    "issue.tracker.graph",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
                IssueTrackerCommand::Show(_) => tracker_read("issue.tracker.show", read, false),
                IssueTrackerCommand::Tick(_) => (
                    "issue.tracker.tick",
                    mutation,
                    ProviderEffect::NetworkWrite,
                    Vec::new(),
                ),
            },
            _ => (
                "issue.mutation",
                mutation,
                ProviderEffect::NetworkWrite,
                Vec::new(),
            ),
        },
        Some(Command::Activity(ActivityArgs { command: Some(_) })) => {
            ("activity.query", read, network, vec!["provider"])
        }
        Some(Command::Label(LabelArgs {
            command: Some(command),
        })) => match command {
            LabelCommand::List(_) => ("label.list", read, network, vec!["provider"]),
            LabelCommand::Audit(_) => ("label.audit", read, network, vec!["provider"]),
            LabelCommand::Ensure(_) => (
                "label.ensure",
                mutation,
                ProviderEffect::NetworkWrite,
                Vec::new(),
            ),
        },
        Some(Command::Inbox(InboxArgs {
            command: Some(command),
        })) if inbox_no_cache(command) => (
            "inbox.query",
            read,
            network,
            vec!["provider", "user_config"],
        ),
        Some(Command::Inbox(InboxArgs { command: Some(_) })) => (
            "inbox.cache-write",
            mutation,
            network,
            vec!["provider", "user_config", "cache"],
        ),
        Some(Command::Search(SearchArgs { command: Some(_) })) => {
            ("search.query", read, network, vec!["provider"])
        }
        Some(Command::Identity(IdentityArgs {
            command: IdentityCommand::Doctor { .. },
        })) => (
            "identity.doctor",
            mutation,
            network,
            vec![
                "identity_policy",
                "provider_auth",
                "signing_key",
                "identity_audit",
            ],
        ),
        Some(Command::Identity(IdentityArgs {
            command:
                IdentityCommand::Queue(IdentityQueueArgs {
                    command: IdentityQueueCommand::Run { .. },
                }),
        })) => (
            "identity.queue.run",
            mutation,
            ProviderEffect::NetworkWrite,
            vec![
                "identity_policy",
                "write_queue",
                "provider_write",
                "identity_audit",
            ],
        ),
        Some(Command::Identity(IdentityArgs {
            command: IdentityCommand::Queue(_),
        })) => (
            "identity.queue.read",
            read,
            ProviderEffect::None,
            vec!["write_queue"],
        ),
        Some(Command::Identity(_)) => (
            "identity.explain",
            read,
            ProviderEffect::None,
            vec!["identity_policy"],
        ),
        Some(Command::Config(_)) => (
            "config.check",
            read,
            ProviderEffect::None,
            vec!["repository_config"],
        ),
        Some(Command::Completion(_)) => ("completion", read, ProviderEffect::None, Vec::new()),
        Some(Command::OperationEffect(_)) | None => (
            "operation-effect",
            Effect::Unknown,
            ProviderEffect::None,
            Vec::new(),
        ),
        _ => (
            "mutation",
            mutation,
            ProviderEffect::NetworkWrite,
            Vec::new(),
        ),
    }
}

fn hook_write(
    operation: &'static str,
) -> (&'static str, Effect, ProviderEffect, Vec<&'static str>) {
    (
        operation,
        Effect::Mutation,
        ProviderEffect::NetworkWrite,
        vec!["provider", "identity_policy"],
    )
}

/// A tracker command that contacts no provider for writing: a draft is local
/// input, an issue is a provider read.
fn tracker_read(
    operation: &'static str,
    effect: Effect,
    draft: bool,
) -> (&'static str, Effect, ProviderEffect, Vec<&'static str>) {
    if draft {
        (
            operation,
            effect,
            ProviderEffect::LocalRead,
            vec!["local_inputs"],
        )
    } else {
        (
            operation,
            effect,
            ProviderEffect::NetworkRead,
            vec!["provider"],
        )
    }
}

fn inbox_no_cache(command: &InboxCommand) -> bool {
    match command {
        InboxCommand::Status(args) | InboxCommand::List(args) => args.no_cache,
        InboxCommand::Next(args) => args.no_cache,
    }
}

fn emit(format: OutputFormat, descriptor: OperationEffectDescriptor) -> i32 {
    if format.is_json() {
        let envelope = Envelope::success(
            schema_version_for("forge-cli", "operation-effect", 1),
            descriptor,
        );
        match serde_json::to_string(&envelope) {
            Ok(json) => println!("{json}"),
            Err(_) => return exit::SOFTWARE,
        }
    } else {
        println!(
            "forge-cli operation-effect: {} {:?}",
            descriptor.operation, descriptor.effect
        );
    }
    exit::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::Parser;
    use pretty_assertions::assert_eq;

    fn classify_argv(argv: &[&str]) -> (&'static str, Effect, ProviderEffect, Vec<&'static str>) {
        let mut full = vec!["forge-cli"];
        full.extend_from_slice(argv);
        let cli = Cli::try_parse_from(full)
            .unwrap_or_else(|error| panic!("argv {argv:?} must parse: {error}"));
        classify(&cli)
    }

    /// Every read must declare a read-only effect; a network read must never
    /// be classified as a write.
    fn assert_network_read(argv: &[&str], operation: &str, reads: &[&str]) {
        let (name, effect, provider, declared) = classify_argv(argv);
        assert_eq!(name, operation, "{argv:?}");
        assert_eq!(effect, Effect::ReadOnly, "{argv:?}");
        assert_eq!(provider, ProviderEffect::NetworkRead, "{argv:?}");
        assert_eq!(declared, reads.to_vec(), "{argv:?}");
    }

    #[test]
    fn provider_reads_are_classified_as_read_only_network_calls() {
        assert_network_read(&["auth", "status"], "auth.status", &["provider_auth"]);
        assert_network_read(&["repo", "view"], "repo.view", &["git_remote", "provider"]);
        assert_network_read(&["repo", "hook", "list"], "repo.hook.list", &["provider"]);
        assert_network_read(&["pr", "view", "7"], "pr.view", &["provider"]);
        assert_network_read(&["pr", "list"], "pr.list", &["provider"]);
        assert_network_read(&["pr", "comments", "7"], "pr.comments", &["provider"]);
        assert_network_read(&["pr", "reviews", "7"], "pr.reviews", &["provider"]);
        assert_network_read(&["pr", "tasks", "7"], "pr.tasks", &["provider"]);
        assert_network_read(&["pr", "checks", "7"], "pr.checks", &["provider"]);
        assert_network_read(&["pr", "wait-checks", "7"], "pr.wait-checks", &["provider"]);
        assert_network_read(&["issue", "view", "7"], "issue.view", &["provider"]);
        assert_network_read(&["issue", "list"], "issue.list", &["provider"]);
        assert_network_read(&["label", "list"], "label.list", &["provider"]);
        assert_network_read(
            &["label", "audit", "--catalog", "/tmp/labels.yaml"],
            "label.audit",
            &["provider"],
        );
    }

    #[test]
    fn hook_writes_are_network_mutations_and_hook_lists_are_reads() {
        assert_network_read(
            &["org", "hook", "list", "--org", "acme"],
            "org.hook.list",
            &["provider"],
        );
        let url = [
            "--hook",
            "7",
            "--from",
            "https://a.test/h",
            "--to",
            "https://b.test/h",
        ];
        for (argv, operation) in [
            (
                vec![
                    "repo",
                    "hook",
                    "redeliver",
                    "--hook",
                    "7",
                    "--since",
                    "2026-01-02T00:00:00Z",
                    "--until",
                    "2026-01-03T00:00:00Z",
                ],
                "repo.hook.redeliver",
            ),
            (
                vec![
                    "org",
                    "hook",
                    "redeliver",
                    "--org",
                    "acme",
                    "--hook",
                    "7",
                    "--since",
                    "2026-01-02T00:00:00Z",
                    "--until",
                    "2026-01-03T00:00:00Z",
                ],
                "org.hook.redeliver",
            ),
            (
                [&["repo", "hook", "set-url"][..], &url].concat(),
                "repo.hook.set-url",
            ),
            (
                vec!["repo", "hook", "set-active", "--hook", "7", "--active"],
                "repo.hook.set-active",
            ),
            (
                vec!["repo", "hook", "batch", "--file", "rows.json"],
                "repo.hook.batch",
            ),
            (
                [&["org", "hook", "set-url", "--org", "acme"][..], &url].concat(),
                "org.hook.set-url",
            ),
            (
                vec![
                    "org",
                    "hook",
                    "set-active",
                    "--org",
                    "acme",
                    "--hook",
                    "7",
                    "--inactive",
                ],
                "org.hook.set-active",
            ),
            (
                vec!["org", "hook", "batch", "--file", "rows.json"],
                "org.hook.batch",
            ),
            (
                vec![
                    "org",
                    "hook",
                    "create",
                    "--org",
                    "acme",
                    "--url",
                    "https://a.test/h",
                    "--events",
                    "push",
                    "--content-type",
                    "json",
                    "--secret-env",
                    "HOOK_SECRET",
                ],
                "org.hook.create",
            ),
        ] {
            let (name, effect, provider, reads) = classify_argv(&argv);
            assert_eq!(name, operation, "{argv:?}");
            assert_eq!(effect, Effect::Mutation, "{argv:?}");
            assert_eq!(provider, ProviderEffect::NetworkWrite, "{argv:?}");
            assert_eq!(reads, vec!["provider", "identity_policy"], "{argv:?}");
        }
    }

    #[test]
    fn provider_writes_are_classified_as_network_mutations() {
        for (argv, operation) in [
            (
                vec!["label", "ensure", "--catalog", "/tmp/labels.yaml"],
                "label.ensure",
            ),
            (vec!["pr", "merge", "7"], "pr.mutation"),
            (vec!["issue", "close", "7"], "issue.mutation"),
        ] {
            let (name, effect, provider, reads) = classify_argv(&argv);
            assert_eq!(name, operation, "{argv:?}");
            assert_eq!(effect, Effect::Mutation, "{argv:?}");
            assert_eq!(provider, ProviderEffect::NetworkWrite, "{argv:?}");
            assert!(reads.is_empty(), "{argv:?}");
        }
    }

    #[test]
    fn tracker_commands_declare_only_the_effect_they_have() {
        // Reading a tracker issue is a network read, with or without the
        // per-row state reads.
        assert_network_read(
            &["issue", "tracker", "lint", "7"],
            "issue.tracker.lint",
            &["provider"],
        );
        assert_network_read(
            &["issue", "tracker", "lint", "7", "--check-state"],
            "issue.tracker.lint",
            &["provider"],
        );
        assert_network_read(
            &["issue", "tracker", "graph", "7"],
            "issue.tracker.graph",
            &["provider"],
        );
        assert_network_read(
            &["issue", "tracker", "show", "owner/repo#7"],
            "issue.tracker.show",
            &["provider"],
        );

        // A draft body never reaches a provider.
        for (argv, operation) in [
            (
                vec!["issue", "tracker", "lint", "--body-file", "tracker.md"],
                "issue.tracker.lint",
            ),
            (
                vec!["issue", "tracker", "graph", "--body-file", "tracker.md"],
                "issue.tracker.graph",
            ),
        ] {
            let (name, effect, provider, reads) = classify_argv(&argv);
            assert_eq!(name, operation, "{argv:?}");
            assert_eq!(effect, Effect::ReadOnly, "{argv:?}");
            assert_eq!(provider, ProviderEffect::LocalRead, "{argv:?}");
            assert_eq!(reads, vec!["local_inputs"], "{argv:?}");
        }

        // Rewriting the draft file is a local mutation, still without a provider.
        let (name, effect, provider, reads) = classify_argv(&[
            "issue",
            "tracker",
            "graph",
            "--body-file",
            "tracker.md",
            "--write",
        ]);
        assert_eq!(name, "issue.tracker.graph");
        assert_eq!(effect, Effect::Mutation);
        assert_eq!(provider, ProviderEffect::LocalRead);
        assert_eq!(reads, vec!["local_inputs"]);

        // Writing the issue body is a provider write.
        for (argv, operation) in [
            (
                vec!["issue", "tracker", "graph", "7", "--write"],
                "issue.tracker.graph",
            ),
            (
                vec!["issue", "tracker", "tick", "7", "--item", "A1"],
                "issue.tracker.tick",
            ),
        ] {
            let (name, effect, provider, reads) = classify_argv(&argv);
            assert_eq!(name, operation, "{argv:?}");
            assert_eq!(effect, Effect::Mutation, "{argv:?}");
            assert_eq!(provider, ProviderEffect::NetworkWrite, "{argv:?}");
            assert!(reads.is_empty(), "{argv:?}");
        }
    }

    #[test]
    fn repo_bootstrap_declares_the_receipt_it_writes() {
        let (name, effect, provider, reads) = classify_argv(&[
            "repo",
            "bootstrap",
            "--owner-kind",
            "user",
            "--default-branch",
            "main",
            "--file",
            "README.md",
            "--message",
            "init",
            "--reason-file",
            "/tmp/reason.md",
        ]);

        assert_eq!(name, "repo.bootstrap");
        assert_eq!(effect, Effect::Mutation);
        assert_eq!(provider, ProviderEffect::NetworkWrite);
        assert_eq!(reads, vec!["provider", "user_config", "bootstrap_receipt"]);
    }

    #[test]
    fn review_validation_only_reaches_the_provider_when_it_checks_the_diff() {
        let (name, effect, provider, reads) = classify_argv(&["pr", "review", "validate"]);
        assert_eq!(name, "pr.review.validate");
        assert_eq!(effect, Effect::ReadOnly);
        assert_eq!(provider, ProviderEffect::LocalRead);
        assert_eq!(reads, vec!["local_inputs"]);

        let (name, effect, provider, reads) =
            classify_argv(&["pr", "review", "validate", "--check-diff"]);
        assert_eq!(name, "pr.review.validate");
        assert_eq!(effect, Effect::ReadOnly);
        assert_eq!(provider, ProviderEffect::NetworkRead);
        assert_eq!(reads, vec!["local_inputs", "provider"]);
    }

    #[test]
    fn posting_a_review_is_a_provider_write() {
        let (name, effect, provider, reads) = classify_argv(&["pr", "review"]);

        assert_eq!(name, "pr.review.post");
        assert_eq!(effect, Effect::Mutation);
        assert_eq!(provider, ProviderEffect::NetworkWrite);
        assert!(reads.is_empty());
    }

    #[test]
    fn inbox_is_a_mutation_whenever_it_may_write_its_cache() {
        // `--no-cache` keeps the command read-only.
        let (name, effect, _, reads) = classify_argv(&["inbox", "list", "--no-cache"]);
        assert_eq!(name, "inbox.query");
        assert_eq!(effect, Effect::ReadOnly);
        assert_eq!(reads, vec!["provider", "user_config"]);

        // Without it the cache may be rewritten, so it must not claim to be a read.
        let (name, effect, provider, reads) = classify_argv(&["inbox", "list"]);
        assert_eq!(name, "inbox.cache-write");
        assert_eq!(effect, Effect::Mutation);
        assert_eq!(provider, ProviderEffect::NetworkRead);
        assert_eq!(reads, vec!["provider", "user_config", "cache"]);

        for subcommand in ["status", "next"] {
            let (name, _, _, _) = classify_argv(&["inbox", subcommand, "--no-cache"]);
            assert_eq!(name, "inbox.query", "{subcommand}");
            let (name, _, _, _) = classify_argv(&["inbox", subcommand]);
            assert_eq!(name, "inbox.cache-write", "{subcommand}");
        }
    }

    #[test]
    fn local_only_and_self_describing_commands_declare_no_provider_effect() {
        let (name, effect, provider, reads) = classify_argv(&["completion", "zsh"]);
        assert_eq!(name, "completion");
        assert_eq!(effect, Effect::ReadOnly);
        assert_eq!(provider, ProviderEffect::None);
        assert!(reads.is_empty());

        // Describing the describer cannot claim to know its own effect.
        let (name, effect, provider, _) = classify_argv(&["operation-effect", "--", "pr", "list"]);
        assert_eq!(name, "operation-effect");
        assert_eq!(effect, Effect::Unknown);
        assert_eq!(provider, ProviderEffect::None);

        // A bare invocation with no subcommand is equally unknown.
        let (name, effect, _, _) = classify_argv(&[]);
        assert_eq!(name, "operation-effect");
        assert_eq!(effect, Effect::Unknown);
    }

    #[test]
    fn a_descriptor_is_emitted_for_both_formats() {
        assert_eq!(
            run(
                vec![OsString::from("pr"), OsString::from("list")],
                OutputFormat::Json
            ),
            exit::SUCCESS
        );
        assert_eq!(
            run(
                vec![OsString::from("pr"), OsString::from("list")],
                OutputFormat::Text
            ),
            exit::SUCCESS
        );
    }
}
