//! A bridge owns one ACP child at a time. Initial launch and replacement
//! share admission, environment construction and process containment.
use super::*;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};

pub(super) struct Provider {
    pub(super) child: Child,
    pub(super) input: ChildStdin,
    pub(super) frames: protocol::FrameReader<BufReader<ChildStdout>>,
    pub(super) policy: approval::Policy,
}

impl Provider {
    pub(super) fn launch(
        context: &CliContext,
        record: &SessionRecord,
        home: &Path,
        access_only: bool,
    ) -> Result<Self, CliError> {
        let binding = control::Binding::from_record(record)?;
        let path = record
            .agent_bin
            .as_deref()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(launch::executable_unavailable)?;
        let expected = record
            .runtime
            .as_ref()
            .and_then(|rt| rt.extra.get(BINARY_KEY));
        let cwd = Path::new(&record.cwd);
        let workspace = config::verify(context, cwd, home)?;
        launch::verify_binary(path, workspace)?;
        if expected != Some(&binary_identity(path)?) {
            return Err(launch::executable_unavailable());
        }
        let mut provider = child_command(path, cwd, home);
        let mut launch_env = crate::launch_env::from_record(record)?;
        launch_env.remove(MODEL_ENV);
        // The bridge verified this exact managed runtime. Give the child the
        // same mailbox identity as the pane without inheriting daemon credentials.
        provider
            .envs(&launch_env)
            .env("AGENT_SESSION_ID", &record.id)
            .env("AGENT_SESSION_RUNTIME_ID", &binding.launch_id)
            .env("AGENT_SESSION_STATE_DIR", &context.state_dir)
            .env("AGENT_SESSION_BIN", crate::current_runtime_helper()?)
            .env(
                crate::coordination::CAPABILITY_ENV,
                crate::coordination::capability_path(context, &record.id, &binding.launch_id),
            );
        provider.args(["acp", launch::LAUNCH_FLAG]);
        if access_only {
            provider.arg("--process-per-session");
        }
        let policy = approval::Policy::load(context, &record.id, workspace)?;
        let mut child = tokio::process::Command::from(provider)
            .current_dir(&record.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| protocol::provider_unavailable())?;

        let input = child
            .stdin
            .take()
            .ok_or_else(protocol::provider_unavailable)?;
        let output = child
            .stdout
            .take()
            .ok_or_else(protocol::provider_unavailable)?;
        Ok(Self {
            child,
            input,
            frames: protocol::FrameReader::new(BufReader::new(output)),
            policy,
        })
    }

    pub(super) fn identity(
        &self,
        record: &SessionRecord,
    ) -> Result<crate::TmuxProcessIdentity, CliError> {
        let pid = self.child.id().ok_or_else(protocol::provider_unavailable)?;
        control::capture_process(record, pid as libc::pid_t)
    }

    pub(super) async fn stop(&mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(CONTROL_TIMEOUT, self.child.wait()).await;
    }
}
