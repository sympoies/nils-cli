//! Map coordination commands to their envelope names, including raw-argument
//! routing used when clap rejects a command before it is parsed.

use nils_common::cli_contract::OutputFormat;
use std::ffi::OsString;

use crate::cli::{self, Command};

pub(crate) fn command_name(command: &Command) -> Option<&'static str> {
    match command {
        Command::Permission(args) => Some(match &args.command {
            cli::permission::Command::List(_) => "permission.list",
            cli::permission::Command::Answer(_) => "permission.answer",
            cli::permission::Command::Wait(_) => "permission.wait",
        }),
        Command::Archive(args) => Some(args.name()),
        Command::AuthAlert(args) => Some(cli::auth_alert::name(args)),
        Command::ContextUsage(_) => Some("context-usage"),
        Command::Rules(_) => Some("rules"),
        Command::LifecyclePolicy(_) => Some("lifecycle-policy"),
        Command::LifecycleDecide(_) => Some(cli::lifecycle_decide::COMMAND),
        Command::ResumeMove(args) => Some(args.name()),
        Command::AutoResume(_) => Some("auto-resume"),
        Command::PrepareShutdown(_) => Some("prepare-shutdown"),
        Command::Title(args) => Some(crate::session_title::name(args)),
        Command::Input(_) => Some("input.classify"),
        Command::Notice(_) => Some("notice"),
        Command::NoticeBatch(_) => Some("notice-batch"),
        Command::Attempt(args) => Some(args.command()),
        Command::Previews(_) => Some("previews"),
        Command::NoticeStore(_) => Some("notice-store.audit"),
        Command::Drafts(_) => Some(cli::drafts::COMMAND),
        Command::Workspace(_) => Some("workspace-set"),
        Command::Readiness(_) => Some("readiness"),
        Command::Delegation(args) => Some(crate::coordination::delegation::name(args)),
        Command::WorkContext(args) => Some(match &args.command {
            cli::WorkContextCommand::Status(_) => "work-context-status",
            cli::WorkContextCommand::Set(_) => "work-context-set",
            cli::WorkContextCommand::Clear(_) => "work-context-clear",
            cli::WorkContextCommand::Advise(_) => "work-context-advise",
            cli::WorkContextCommand::Acknowledge(_) => "work-context-acknowledge",
            cli::WorkContextCommand::Claim(_) => "work-context-claim",
            cli::WorkContextCommand::Show(_) => "work-context-show",
            cli::WorkContextCommand::Check(_) => "work-context-check",
            cli::WorkContextCommand::Renew(_) => "work-context-renew",
            cli::WorkContextCommand::Release(_) => "work-context-release",
            cli::WorkContextCommand::Admit(_) => "work-context-admit",
            cli::WorkContextCommand::Complete(_) => "work-context-complete",
            cli::WorkContextCommand::Reconcile(_) => "work-context-reconcile",
        }),
        Command::Broker(args) => Some(match &args.command {
            cli::BrokerCommand::PrepareAdmissionProof(_) => "broker-prepare-admission-proof",
            cli::BrokerCommand::Proof(_) => "broker-proof",
            cli::BrokerCommand::Identity(_) => "broker-identity",
            cli::BrokerCommand::Status(_) => "broker-status",
            cli::BrokerCommand::Adopt(_) => "broker-adopt",
            cli::BrokerCommand::Reconcile(_) => "broker-reconcile",
            cli::BrokerCommand::RetireStopped(_) => "broker-retire-stopped",
            cli::BrokerCommand::Stop(_) => "broker-stop",
            cli::BrokerCommand::Heartbeat(_) => "broker-heartbeat",
        }),
        Command::Message(args) => Some(match &args.command {
            cli::MessageCommand::Audit(_) => "message-audit",
            cli::MessageCommand::Peers(_) => "message-peers",
            cli::MessageCommand::Delivery(_) => "message-delivery",
            cli::MessageCommand::DeferWake(_) => "message-defer-wake",
            cli::MessageCommand::ServiceSend(_) => "message-service-send",
            cli::MessageCommand::ServiceInbox(_) => "message-service-inbox",
            cli::MessageCommand::ServiceShow(_) => "message-service-show",
            cli::MessageCommand::ServiceAck(_) => "message-service-ack",
            cli::MessageCommand::SendCompanion(_) => crate::coordination::companion::COMMAND,
            cli::MessageCommand::Send(_) => "message-send",
            cli::MessageCommand::Forward(_) => "message-forward",
            cli::MessageCommand::Transfer(_) => "message-transfer",
            cli::MessageCommand::Inbox(_) => "message-inbox",
            cli::MessageCommand::Show(_) => "message-show",
            cli::MessageCommand::Ack(_) => "message-ack",
            cli::MessageCommand::Reply(_) => "message-reply",
            cli::MessageCommand::Wait(_) => "message-wait",
            cli::MessageCommand::Reminder(_) => "message-reminder",
        }),
        Command::Metadata(args) => Some(match &args.command {
            cli::MetadataCommand::Attach(_) => "metadata-attach",
            cli::MetadataCommand::Show(_) => "metadata-show",
            cli::MetadataCommand::SetLabel(_) => "metadata-set-label",
        }),
        Command::Account(args) => Some(match &args.command {
            cli::AccountCommand::Show(_) => "account-show",
            cli::AccountCommand::Switch(_) => "account-switch",
        }),
        _ => None,
    }
}

pub(crate) fn parse_error(args: &[OsString], err: &clap::Error) -> (Option<&'static str>, String) {
    let leaf = leaf_from_raw_args(args);
    // Clap includes unexpected options verbatim. A missing value may be
    // followed by a safety flag, so keep option parsing strict.
    if leaf == Some("delete") {
        if args.iter().any(|arg| {
            arg == "--request-id" || arg.as_encoded_bytes().starts_with(b"--request-id=")
        }) {
            return (
                None,
                "Invalid delete arguments. Use --request-id=KEY for keys starting with a hyphen."
                    .into(),
            );
        }
        return (None, crate::render_clap_message(err));
    }
    let creation_or_parent = args
        .iter()
        .skip(1)
        .any(|arg| matches!(arg.as_encoded_bytes(), b"start" | b"run" | b"set-parent"));
    let message = match leaf {
        Some("context-usage") => "Expected context-usage <ID> [--format text|json]".into(),
        _ if creation_or_parent
            && args.iter().any(|arg| {
                matches!(
                    arg.as_encoded_bytes().split(|b| *b == b'=').next(),
                    Some(b"--operation-id" | b"--work-id" | b"--request-id")
                )
            }) =>
        {
            "Invalid lifecycle arguments. Use --option=VALUE for values starting with a hyphen."
                .into()
        }
        Some(cli::lifecycle_decide::COMMAND) => {
            "Expected lifecycle-decide --batch-stdin --format json".into()
        }
        _ => crate::render_clap_message(err),
    };
    (leaf, message)
}

pub(crate) fn leaf_from_raw_args(args: &[OsString]) -> Option<&'static str> {
    let mut root_args = args.iter().skip(1);
    while let Some(arg) = root_args.next() {
        // Match bytes so a non-UTF-8 option value cannot hide later command names.
        match arg.as_encoded_bytes() {
            b"--state-dir" | b"--host" => {
                root_args.next()?;
            }
            arg if arg.starts_with(b"--state-dir=") || arg.starts_with(b"--host=") => {}
            b"context-usage" => return Some("context-usage"),
            b"delete" => return Some("delete"),
            b"rules" => return Some("rules"),
            b"lifecycle-decide" => return Some(cli::lifecycle_decide::COMMAND),
            b"auto-resume" => return Some("auto-resume"),
            b"prepare-shutdown" => return Some("prepare-shutdown"),
            b"notice" => return Some("notice"),
            b"notice-batch" => return Some("notice-batch"),
            b"notice-store" => return Some("notice-store.audit"),
            b"readiness" => return Some("readiness"),
            _ => break,
        }
    }
    args.windows(2).find_map(|pair| {
        let group = pair[0].to_str()?;
        let leaf = pair[1].to_str()?;
        match (group, leaf) {
            ("archive", "import") => Some(cli::archive::IMPORT),
            ("archive", "close-month") => Some(cli::archive::CLOSE_MONTH),
            ("auth-alert", "list") => Some("auth-alert.list"),
            ("auth-alert", "ack") => Some("auth-alert.ack"),
            ("attempt", "status") => Some("attempt.status"),
            ("attempt", "recover") => Some("attempt.recover"),
            ("drafts", "discard") => Some(cli::drafts::COMMAND),
            ("work-context", "status") => Some("work-context-status"),
            ("work-context", "set") => Some("work-context-set"),
            ("work-context", "clear") => Some("work-context-clear"),
            ("work-context", "advise") => Some("work-context-advise"),
            ("work-context", "acknowledge") => Some("work-context-acknowledge"),
            ("work-context", "claim") => Some("work-context-claim"),
            ("work-context", "show") => Some("work-context-show"),
            ("work-context", "check") => Some("work-context-check"),
            ("work-context", "renew") => Some("work-context-renew"),
            ("work-context", "release") => Some("work-context-release"),
            ("work-context", "admit") => Some("work-context-admit"),
            ("work-context", "complete") => Some("work-context-complete"),
            ("work-context", "reconcile") => Some("work-context-reconcile"),
            ("broker", "prepare-admission-proof") => Some("broker-prepare-admission-proof"),
            ("broker", "proof") => Some("broker-proof"),
            ("broker", "identity") => Some("broker-identity"),
            ("broker", "status") => Some("broker-status"),
            ("broker", "adopt") => Some("broker-adopt"),
            ("broker", "reconcile") => Some("broker-reconcile"),
            ("broker", "retire-stopped") => Some("broker-retire-stopped"),
            ("broker", "stop") => Some("broker-stop"),
            ("delegation", "mint") => Some("delegation-mint"),
            ("delegation", "revoke") => Some("delegation-revoke"),
            ("message", "audit") => Some("message-audit"),
            ("message", "send-companion") => Some(crate::coordination::companion::COMMAND),
            ("message", "send") => Some("message-send"),
            ("message", "transfer") => Some("message-transfer"),
            ("message", "peers") => Some("message-peers"),
            ("message", "delivery") => Some("message-delivery"),
            ("message", "defer-wake") => Some("message-defer-wake"),
            ("message", "inbox") => Some("message-inbox"),
            ("message", "show") => Some("message-show"),
            ("message", "ack") => Some("message-ack"),
            ("message", "reply") => Some("message-reply"),
            ("message", "wait") => Some("message-wait"),
            ("message", "reminder") => Some("message-reminder"),
            ("workspace", "set") => Some("workspace-set"),
            ("title", "set") => Some("title-set"),
            ("title", "auto") => Some("title-auto"),
            ("metadata", "attach") => Some("metadata-attach"),
            ("permission", "list") => Some("permission.list"),
            ("permission", "answer") => Some("permission.answer"),
            ("metadata", "show") => Some("metadata-show"),
            ("metadata", "set-label") => Some("metadata-set-label"),
            ("account", "show") => Some("account-show"),
            ("account", "switch") => Some("account-switch"),
            _ => None,
        }
    })
}

pub(crate) fn command_format(command: &Command) -> OutputFormat {
    match command {
        Command::Permission(args) => match &args.command {
            crate::cli::permission::Command::List(args) => args.format,
            crate::cli::permission::Command::Answer(args) => args.format,
            crate::cli::permission::Command::Wait(_) => OutputFormat::Text,
        },

        Command::Archive(args) => args.format(),
        Command::AuthAlert(args) => cli::auth_alert::format(args),
        Command::Rules(args) => args.format,
        Command::LifecyclePolicy(args) => args.format,
        Command::LifecycleDecide(_) => OutputFormat::Json,
        Command::Workspace(args) => crate::origin::format(args),
        Command::Readiness(args) => args.format,
        Command::Delegation(args) => crate::coordination::delegation::format(args),
        Command::AutoResume(args) => args.format,
        Command::PrepareShutdown(args) => args.format,
        Command::Title(args) => crate::session_title::target(args).format,
        Command::Start(args) => args.format,
        Command::Run(args) => args.format,
        Command::List(args) => args.format,
        Command::Board(args) => args.format,
        Command::Previews(args) => args.format,
        Command::Show(args) | Command::ContextUsage(args) | Command::Refresh(args) => args.format,
        Command::Logs(args) => args.format,
        Command::Diagnose(args) => args.format,
        Command::Input(args) => crate::send::input_origin::format(args),
        Command::Send(args) => args.format,
        Command::Attempt(args) => args.format(),
        Command::Notice(args) => args.format,
        Command::NoticeBatch(args) => args.format,
        Command::NoticeStore(args) => args.format(),
        Command::Drafts(args) => args.format(),
        Command::Glance(args) => args.format,
        Command::Resume(args) => args.format,
        Command::ResumeMove(args) => args.format(),
        Command::Restart(args) => args.format,
        Command::Clear(args) => args.conversation.format,
        Command::Rebind(args) => args.format,
        Command::Account(args) => match &args.command {
            cli::AccountCommand::Show(args) => args.format,
            cli::AccountCommand::Switch(args) => args.format,
        },
        Command::Activity(args) => match &args.command {
            cli::ActivityCommand::Event(args) => args.format,
            cli::ActivityCommand::Status(args) => args.format,
            cli::ActivityCommand::Hook(_) | cli::ActivityCommand::Notify(_) => OutputFormat::Text,
            cli::ActivityCommand::Doctor(args) => args.format,
            cli::ActivityCommand::Setup(args) => args.format,
        },
        Command::WorkContext(args) => match &args.command {
            cli::WorkContextCommand::Status(args) => args.format,
            cli::WorkContextCommand::Set(args) => args.format,
            cli::WorkContextCommand::Clear(args) => args.format,
            cli::WorkContextCommand::Advise(args) => args.format,
            cli::WorkContextCommand::Acknowledge(args) => args.format,
            cli::WorkContextCommand::Claim(args) => args.format,
            cli::WorkContextCommand::Show(args) => args.format,
            cli::WorkContextCommand::Check(args) => args.format,
            cli::WorkContextCommand::Renew(args) => args.format,
            cli::WorkContextCommand::Release(args) => args.format,
            cli::WorkContextCommand::Admit(args) => args.format,
            cli::WorkContextCommand::Complete(args) => args.format,
            cli::WorkContextCommand::Reconcile(args) => args.format,
        },
        Command::Broker(args) => match &args.command {
            cli::BrokerCommand::PrepareAdmissionProof(args) => args.format,
            cli::BrokerCommand::Proof(args) => args.format,
            cli::BrokerCommand::Identity(args) | cli::BrokerCommand::Status(args) => args.format,
            cli::BrokerCommand::Adopt(args) | cli::BrokerCommand::Reconcile(args) => args.format,
            cli::BrokerCommand::RetireStopped(args) => args.format,
            cli::BrokerCommand::Stop(args) => args.format,
            cli::BrokerCommand::Heartbeat(args) => args.format,
        },
        Command::Message(args) => match &args.command {
            cli::MessageCommand::Audit(args) => args.format,
            cli::MessageCommand::Peers(args) => args.format,
            cli::MessageCommand::Delivery(args) => args.format,
            cli::MessageCommand::DeferWake(args) => args.format,
            cli::MessageCommand::ServiceSend(args) => args.format,
            cli::MessageCommand::ServiceInbox(args) => args.credential.format,
            cli::MessageCommand::ServiceShow(args) => args.credential.format,
            cli::MessageCommand::ServiceAck(args) => args.credential.format,
            cli::MessageCommand::SendCompanion(args) => args.format,
            cli::MessageCommand::Send(args) => args.format,
            cli::MessageCommand::Forward(args) => args.format,
            cli::MessageCommand::Transfer(args) => args.format,
            cli::MessageCommand::Inbox(args) => args.format,
            cli::MessageCommand::Show(args) => args.format,
            cli::MessageCommand::Ack(args) => args.format,
            cli::MessageCommand::Reply(args) => args.format,
            cli::MessageCommand::Wait(args) => args.format,
            cli::MessageCommand::Reminder(args) => args.format,
        },
        Command::Metadata(args) => match &args.command {
            cli::MetadataCommand::Attach(args) => args.format,
            cli::MetadataCommand::Show(args) => args.format,
            cli::MetadataCommand::SetLabel(args) => args.format,
        },
        Command::Lineage(args) => match &args.command {
            cli::LineageCommand::SetParent(args) => args.format,
            cli::LineageCommand::Migrate(args) => args.format,
        },
        Command::Work(args) => match &args.command {
            cli::WorkCommand::Set(args) => args.format,
        },
        Command::Delete(args) => args.format,
        Command::Tmp(args) => match &args.command {
            cli::TmpCommand::Sweep(args) => args.format,
        },
        Command::Attach(_)
        | Command::Serve(_)
        | Command::ClaudeStructuredBridge { .. }
        | Command::AgyAcpBridge { .. }
        | Command::CodexAppServerProxy(_)
        | Command::Completion(_) => OutputFormat::Text,
    }
}
