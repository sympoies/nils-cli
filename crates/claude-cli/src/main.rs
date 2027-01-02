mod cli;
mod completion;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use nils_common::cli_contract::exit;

fn main() {
    let exit_code = run();
    std::process::exit(exit_code);
}

fn run() -> i32 {
    if std::env::args_os().nth(1).is_none() {
        let mut cmd = cli::Cli::command();
        if cmd.print_help().is_ok() {
            println!();
            return exit::SUCCESS;
        }
        return exit::RUNTIME;
    }

    let cli = match cli::Cli::try_parse_from(std::env::args()) {
        Ok(cli) => cli,
        Err(err) => {
            let code = match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => exit::SUCCESS,
                _ => exit::USAGE,
            };
            let _ = err.print();
            return code;
        }
    };

    match cli.command {
        Some(cli::Command::Agent(args)) => handle_agent(&args),
        Some(cli::Command::Auth(args)) => handle_auth(&args),
        Some(cli::Command::Config(args)) => handle_config(&args),
        Some(cli::Command::Diag(args)) => handle_diag(&args),
        Some(cli::Command::PromptSegment(args)) => handle_prompt_segment(&args),
        Some(cli::Command::Usage(args)) => handle_usage(&args),
        Some(cli::Command::Completion(args)) => completion::run(args.shell),
        None => {
            let mut cmd = cli::Cli::command();
            if cmd.print_help().is_ok() {
                println!();
                return exit::SUCCESS;
            }
            exit::RUNTIME
        }
    }
}

fn handle_agent(args: &cli::AgentArgs) -> i32 {
    match &args.command {
        Some(cli::AgentCommand::Prompt(options)) => claude_cli::agent::oneshot::run(
            &oneshot_options(claude_cli::agent::oneshot::AgentTask::Prompt, options),
        ),
        Some(cli::AgentCommand::Advice(options)) => claude_cli::agent::oneshot::run(
            &oneshot_options(claude_cli::agent::oneshot::AgentTask::Advice, options),
        ),
        Some(cli::AgentCommand::Knowledge(options)) => claude_cli::agent::oneshot::run(
            &oneshot_options(claude_cli::agent::oneshot::AgentTask::Knowledge, options),
        ),
        Some(cli::AgentCommand::Commit(options)) => {
            claude_cli::agent::commit::run(&claude_cli::agent::commit::CommitOptions {
                push: options.push,
                auto_stage: options.auto_stage,
                model: options.model.clone(),
                effort: options
                    .effort
                    .map(cli::AgentEffort::as_str)
                    .map(str::to_string),
                extra: options.extra.clone(),
            })
        }
        Some(cli::AgentCommand::Doctor { output }) => {
            claude_cli::agent::doctor::run(output.is_json())
        }
        Some(cli::AgentCommand::Resume { session_id, cd }) => {
            claude_cli::agent::resume::run(&claude_cli::agent::resume::ResumeOptions {
                session_id: session_id.clone(),
                cwd: cd.clone(),
            })
        }
        None => {
            let mut cmd = cli::Cli::command();
            if let Some(subcommand) = cmd.find_subcommand_mut("agent")
                && subcommand.print_help().is_ok()
            {
                println!();
                return exit::SUCCESS;
            }
            exit::RUNTIME
        }
    }
}

fn oneshot_options(
    task: claude_cli::agent::oneshot::AgentTask,
    options: &cli::AgentOneShotArgs,
) -> claude_cli::agent::oneshot::OneShotOptions {
    claude_cli::agent::oneshot::OneShotOptions {
        task,
        runtime: options.runtime.map(|runtime| match runtime {
            cli::AgentRuntimeMode::Safe => claude_cli::agent::oneshot::RuntimeMode::Safe,
            cli::AgentRuntimeMode::Inherited => claude_cli::agent::oneshot::RuntimeMode::Inherited,
        }),
        model: options.model.clone(),
        effort: options
            .effort
            .map(cli::AgentEffort::as_str)
            .map(str::to_string),
        ephemeral: options.ephemeral,
        input: options.input.clone(),
    }
}

fn handle_auth(args: &cli::AuthArgs) -> i32 {
    match &args.command {
        Some(cli::AuthCommand::Login {
            console,
            claudeai,
            email,
            sso,
        }) => claude_cli::auth::login(&claude_cli::auth::LoginOptions {
            console: *console,
            claudeai: *claudeai,
            email: email.clone(),
            sso: *sso,
        }),
        Some(cli::AuthCommand::Status { output }) => claude_cli::auth::status(output.is_json()),
        Some(cli::AuthCommand::Publish(args)) => claude_cli::auth::publication::publish(
            &args.snapshot,
            &args.into,
            match args.keychain {
                cli::KeychainArg::Auto => claude_cli::auth::keychain::Mode::Auto,
                cli::KeychainArg::Required => claude_cli::auth::keychain::Mode::Required,
                cli::KeychainArg::Off => claude_cli::auth::keychain::Mode::Off,
            },
            args.output.is_json(),
        ),
        Some(cli::AuthCommand::Logout) => claude_cli::auth::logout(),
        Some(cli::AuthCommand::Save {
            yes,
            name,
            output,
            discard_unsaved,
        }) => claude_cli::auth::profile::save(name, *yes, *discard_unsaved, output.is_json()),
        Some(cli::AuthCommand::Use {
            name,
            output,
            discard_unsaved,
        }) => claude_cli::auth::profile::use_profile(name, *discard_unsaved, output.is_json()),
        Some(cli::AuthCommand::Remove { yes, name, output }) => {
            claude_cli::auth::profile::remove(name, *yes, output.is_json())
        }
        Some(cli::AuthCommand::Current { output }) => {
            claude_cli::auth::profile::current(output.is_json())
        }
        Some(cli::AuthCommand::Refresh {
            discard_unsaved,
            names,
            accounts,
            output,
        }) => claude_cli::auth::profile::refresh(
            names,
            false,
            *discard_unsaved,
            accounts.accounts_dir.as_deref(),
            output.is_json(),
        ),
        Some(cli::AuthCommand::AutoRefresh { accounts, output }) => {
            claude_cli::auth::profile::refresh(
                &[],
                true,
                false,
                accounts.accounts_dir.as_deref(),
                output.is_json(),
            )
        }
        Some(cli::AuthCommand::Remote(remote)) => handle_auth_remote(remote),
        Some(cli::AuthCommand::ResetRateLimits {
            program,
            request_id,
            yes,
            output,
            profile,
        }) => {
            use claude_cli::auth::reset_rate_limits::{self, Program, ResetOptions};
            reset_rate_limits::run(&ResetOptions {
                program: match program {
                    cli::ResetProgramArg::JuniperTide => Program::JuniperTide,
                    cli::ResetProgramArg::CedarEmber => Program::CedarEmber,
                },
                request_id: request_id.clone(),
                yes: *yes,
                output_json: output.is_json(),
                profile: profile.clone(),
            })
        }
        None => print_subcommand_help("auth"),
    }
}

fn handle_auth_remote(args: &cli::AuthRemoteArgs) -> i32 {
    use claude_cli::auth::{keychain, remote};
    match &args.command {
        Some(cli::AuthRemoteCommand::Pull {
            ssh,
            name,
            current,
            all,
            into,
            access_only,
            write_active,
            discard_unsaved,
            keychain: keychain_arg,
            output,
        }) => remote::pull(&remote::PullOptions {
            ssh,
            name: name.as_deref(),
            current: *current,
            all: *all,
            into: into.as_deref(),
            access_only: *access_only,
            write_active: *write_active,
            discard_unsaved: *discard_unsaved,
            keychain: match keychain_arg {
                cli::KeychainArg::Auto => keychain::Mode::Auto,
                cli::KeychainArg::Required => keychain::Mode::Required,
                cli::KeychainArg::Off => keychain::Mode::Off,
            },
            output_json: output.is_json(),
        }),
        Some(cli::AuthRemoteCommand::Export {
            name,
            current,
            all,
            access_only,
            allow_tty,
        }) => remote::export(name.as_deref(), *current, *all, *access_only, *allow_tty),
        None => {
            let mut cmd = cli::Cli::command();
            if let Some(auth) = cmd.find_subcommand_mut("auth")
                && let Some(remote) = auth.find_subcommand_mut("remote")
                && remote.print_help().is_ok()
            {
                println!();
                return exit::SUCCESS;
            }
            exit::RUNTIME
        }
    }
}

fn handle_config(args: &cli::ConfigArgs) -> i32 {
    match &args.command {
        Some(cli::ConfigCommand::Show) => claude_cli::config::show(),
        Some(cli::ConfigCommand::Set { key, value }) => claude_cli::config::set(key, value),
        None => print_subcommand_help("config"),
    }
}

fn handle_diag(args: &cli::DiagArgs) -> i32 {
    match &args.command {
        Some(cli::DiagCommand::RateLimits(rate_args)) => {
            claude_cli::rate_limits::run(&claude_cli::rate_limits::RateLimitsOptions {
                json: rate_args.output.is_json(),
                cached: rate_args.cached,
                one_line: rate_args.one_line,
                all: rate_args.all,
                async_mode: rate_args.async_mode,
                watch: rate_args.watch,
                jobs: rate_args.jobs.clone(),
                secret: rate_args.profile.clone(),
                ..Default::default()
            })
        }
        None => print_subcommand_help("diag"),
    }
}

fn print_subcommand_help(name: &str) -> i32 {
    let mut cmd = cli::Cli::command();
    if let Some(subcommand) = cmd.find_subcommand_mut(name)
        && subcommand.print_help().is_ok()
    {
        println!();
        return exit::SUCCESS;
    }
    exit::RUNTIME
}

fn handle_usage(args: &cli::UsageArgs) -> i32 {
    claude_cli::prompt_segment::usage::run(&claude_cli::prompt_segment::usage::UsageOptions {
        source: match args.source {
            cli::UsageSource::Auto => claude_cli::prompt_segment::usage::UsageSource::Auto,
            cli::UsageSource::Oauth => claude_cli::prompt_segment::usage::UsageSource::Oauth,
            cli::UsageSource::Cli => claude_cli::prompt_segment::usage::UsageSource::Cli,
            cli::UsageSource::Cache => claude_cli::prompt_segment::usage::UsageSource::Cache,
        },
        output_json: args.output.is_json(),
        clear_cache: args.clear_cache,
        debug: args.debug,
    })
}

fn handle_prompt_segment(args: &cli::PromptSegmentArgs) -> i32 {
    if args.is_enabled {
        return claude_cli::prompt_segment::check();
    }

    match &args.command {
        Some(cli::PromptSegmentCommand::Check) => claude_cli::prompt_segment::check(),
        Some(cli::PromptSegmentCommand::Status { output }) => {
            claude_cli::prompt_segment::status(output.is_json())
        }
        None => {
            claude_cli::prompt_segment::run(&claude_cli::prompt_segment::PromptSegmentOptions {
                no_5h: args.no_5h,
                ttl: args.ttl.clone(),
                time_format: args.time_format.clone(),
                show_timezone: args.show_timezone,
                refresh: args.refresh,
            })
        }
    }
}
