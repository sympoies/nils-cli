use super::*;

pub(super) fn run_attach(context: &CliContext, args: cli::AttachArgs) -> i32 {
    match load_session_record(context, &args.id) {
        Ok(record) => {
            if let Err(error) =
                claude_structured::refuse(&record).and_then(|_| agy::check_attach(context, &record))
            {
                return render_error("attach", OutputFormat::Text, error);
            }
            let tmux_bin = resolve_tmux_bin(args.tmux_bin.as_deref());
            // tmux refuses a nested client while TMUX names the server the
            // calling shell is already attached to.
            let status = ProcessCommand::new(&tmux_bin)
                .arg("attach-session")
                .args(agy::local_attach_flags(&record))
                .arg("-t")
                .arg(&record.tmux_session)
                .env_remove("TMUX")
                .status();
            match status {
                Ok(status) if status.success() => exit::SUCCESS,
                Ok(status) => {
                    eprintln!("error: tmux attach failed with status {status}");
                    exit::RUNTIME
                }
                Err(err) => {
                    eprintln!("error: failed to run {}: {err}", tmux_bin.display());
                    exit::RUNTIME
                }
            }
        }
        Err(err) => render_error("attach", OutputFormat::Text, err),
    }
}
