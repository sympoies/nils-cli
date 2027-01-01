use super::{BRIDGE, CAPTURE, Error, control, environment, is_ours, protocol, turns};
use crate::structured_runtime::{startup_settle, turn::View};
use crate::{AgentKind, CliContext, CliError, SessionRecord};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::BufReader, sync::mpsc};

pub(super) fn socket(context: &CliContext, record: &SessionRecord) -> Result<PathBuf, CliError> {
    let invalid = || Error::Binding.cli();
    if !is_ours(record) {
        return Err(invalid());
    }
    let dir =
        crate::codex_app_server::private_runtime_dir(&context.state_dir).map_err(|_| invalid())?;
    let path = dir.join(control::socket_name(context, record).map_err(|_| invalid())?);
    if path.as_os_str().len() > crate::codex_app_server::UNIX_SOCKET_PATH_BUDGET {
        return Err(invalid());
    }
    Ok(path)
}

fn refusal_path(context: &CliContext, record: &SessionRecord) -> Option<PathBuf> {
    let name = control::socket_name(context, record).ok()?;
    Some(
        crate::session_dir(context, &record.id)
            .join("coordination")
            .join(format!("{name}.error")),
    )
}

pub(crate) fn check_admission(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    if is_ours(record)
        && let Some(path) = refusal_path(context, record)
        && let Ok(bytes) = crate::coordination::read_private_file(&path, 128)
    {
        let error: Error = serde_json::from_slice(&bytes).unwrap_or(Error::Protocol);
        return Err(error.cli());
    }
    Ok(())
}

pub(super) fn wait_ready(context: &CliContext, record: &mut SessionRecord) -> Result<(), Error> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let path = refusal_path(context, record).ok_or(Error::Binding)?;
    loop {
        if let Ok(bytes) = crate::coordination::read_private_file(&path, 128) {
            return Err(serde_json::from_slice(&bytes).unwrap_or(Error::Protocol));
        }
        if let Ok(status) = control::inspect_launch(context, record) {
            control::publish(record, &status).map_err(|_| Error::Binding)?;
            record
                .runtime
                .as_mut()
                .ok_or(Error::Binding)?
                .extra
                .insert("billing_mode".into(), serde_json::json!("subscription"));
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::Unavailable);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) fn run_bridge(context: &CliContext, id: &str) -> i32 {
    let Ok(record) = crate::load_session_record(context, id) else {
        return crate::exit::RUNTIME;
    };
    let Some(runtime) = record.runtime.as_ref() else {
        return crate::exit::RUNTIME;
    };
    if !is_ours(&record)
        || record.id != id
        || crate::non_empty_env("AGENT_SESSION_ID").as_deref() != Some(id)
        || crate::non_empty_env("AGENT_SESSION_RUNTIME_ID").as_deref() != Some(&runtime.launch_id)
        || !crate::launch_gate_path(&context.state_dir, &record).is_file()
        || std::env::current_dir().ok().as_deref() != Some(Path::new(&record.cwd))
    {
        return crate::exit::RUNTIME;
    }
    crate::agy::protocol::prepare_pane();
    let Ok(bridge) = control::capture_process(&record, std::process::id() as libc::pid_t) else {
        return crate::exit::RUNTIME;
    };
    let Ok(name) = control::socket_name(context, &record) else {
        return crate::exit::RUNTIME;
    };
    let Ok(_lease) = crate::coordination::lock_private_store(context, &format!("{name}.lock"))
    else {
        return crate::exit::RUNTIME;
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Unavailable)
        .and_then(|rt| rt.block_on(run(context, &record, bridge)));
    if let Err(error) = result {
        if let Some(path) = refusal_path(context, &record)
            && let Ok(bytes) = serde_json::to_vec(&error)
        {
            let _ = crate::write_private_file(&path, &bytes);
        }
        eprintln!("{}", error.cli().code());
        return crate::exit::RUNTIME;
    }
    crate::exit::SUCCESS
}

async fn run(
    context: &CliContext,
    record: &SessionRecord,
    bridge: crate::TmuxProcessIdentity,
) -> Result<(), Error> {
    let binding = control::Binding::from_record(record).map_err(|_| Error::Binding)?;
    let socket = socket(context, record).map_err(|_| Error::Binding)?;
    control::check_socket_location(context, record, &socket).map_err(|_| Error::Binding)?;
    if socket.symlink_metadata().is_ok() {
        return Err(Error::Binding);
    }
    let id = &record
        .provider_resume
        .as_ref()
        .filter(|resume| {
            resume.provider == record.agent
                && resume.capture_method == CAPTURE
                && resume.resume_args.is_empty()
                && (BRIDGE.valid_conversation)(&resume.session_id)
        })
        .ok_or(Error::Binding)?
        .session_id;
    let _writer = crate::start_resume::conversation_lock(context, AgentKind::Claude, id)
        .map_err(|_| Error::Writer)?;
    // Resolve once for both invocations without copying a private install
    // location into the session record.
    let name = record.agent_bin.as_deref().ok_or(Error::Binding)?;
    let path = Path::new(name);
    let binary = if path.components().count() == 1 {
        nils_common::process::find_in_path(name)
    } else {
        Some(path.to_owned())
    }
    .and_then(|path| path.canonicalize().ok())
    .ok_or(Error::Unavailable)?;
    let path = binary.as_path();
    let mut probe = environment::command(context, record, path)?;
    probe.arg("--version");
    let version = crate::run_output_with_timeout_and_strict_cap(probe, protocol::DEADLINE, 1024)
        .map_err(|_| Error::Version)?;
    if !version.status.success() {
        return Err(Error::Version);
    }
    protocol::check_version(
        std::str::from_utf8(&version.stdout)
            .map_err(|_| Error::Version)?
            .split_whitespace()
            .next()
            .ok_or(Error::Version)?,
    )?;
    let mut child = tokio::process::Command::from(environment::command(context, record, path)?)
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--replay-user-messages",
            "--permission-prompt-tool",
            "stdio",
            "--session-id",
            id,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let result = async {
        let child_pid = child.id().ok_or(Error::Unavailable)? as libc::pid_t;
        let processes = control::Processes {
            bridge,
            child: control::capture_process(record, child_pid).map_err(|_| Error::Binding)?,
        };
        let mut input = child.stdin.take().ok_or(Error::Unavailable)?;
        let mut output = BufReader::new(child.stdout.take().ok_or(Error::Unavailable)?);
        protocol::handshake(&mut input, &mut output, id).await?;
        let status = control::BridgeStatus {
            binding, processes, model: None, conversation_id: id.clone(),
        };
        let view = Arc::new(Mutex::new(View::Idle));
        let (commands, rx) = mpsc::channel(1);
        let control = control::Control {
            spec: &BRIDGE,
            view: view.clone(),
            commands,
            conversation: crate::agy::clear::Conversation::new(id),
        };
        let listener = control::Listener::bind(&socket).map_err(|_| Error::Binding)?;
        if record.prompt_file.is_none() {
            startup_settle::spawn(context.clone(), record.clone(), view.clone());
        }
        tokio::select! {
            result = listener.serve(context, &record.id, &status, &control) => result.map_err(|_| Error::Unavailable),
            result = turns::run(context, record, &status, view, rx, &mut input, &mut output) => result,
            _ = child.wait() => Err(Error::Unavailable),
        }
    }.await;
    // Reap this exact child before releasing the conversation lease.
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}
