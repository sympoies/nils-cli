use super::*;

pub(in crate::serve) fn state(
    state_dir: &Path,
    token: Option<&str>,
    tmux_bin: PathBuf,
) -> Arc<ServeState> {
    state_with_activity_broker(
        state_dir,
        token,
        tmux_bin,
        ActivityBroker::for_test(MACHINE),
    )
}

pub(super) fn state_with_activity_broker(
    state_dir: &Path,
    token: Option<&str>,
    tmux_bin: PathBuf,
    activity_broker: Arc<ActivityBroker>,
) -> Arc<ServeState> {
    state_with_dependencies(state_dir, token, tmux_bin, activity_broker, None)
}

pub(super) fn state_with_session_collector(
    state_dir: &Path,
    token: Option<&str>,
    tmux_bin: PathBuf,
    session_collector: SessionCollector,
) -> Arc<ServeState> {
    state_with_dependencies(
        state_dir,
        token,
        tmux_bin,
        ActivityBroker::for_test(MACHINE),
        Some(session_collector),
    )
}
pub(super) fn state_with_dependencies(
    state_dir: &Path,
    token: Option<&str>,
    tmux_bin: PathBuf,
    activity_broker: Arc<ActivityBroker>,
    session_collector: Option<SessionCollector>,
) -> Arc<ServeState> {
    let tmux_cache = Arc::new(crate::glance::ReadCache::default());
    let launch_profiles = AgentLaunchProfiles::default();
    let history_catalog = Arc::new(HistoryCatalog::new(
        launch_profiles.history_sources(),
        provider_history::archive_root(state_dir),
        provider_history::star_root(state_dir),
    ));
    Arc::new(ServeState {
        context: CliContext {
            state_dir: state_dir.to_path_buf(),
            host: None,
        },
        machine: MACHINE.to_string(),
        token: token.map(str::to_string),
        attested_create_token: None,
        board: false,
        federation: None,
        service_files: Default::default(),
        mailbox_service_workers: Arc::new(tokio::sync::Semaphore::new(16)),
        max_attachment_bytes: DEFAULT_MAX_ATTACHMENT_BYTES,
        tmux_bin,
        attach_brokers: AttachBrokerRegistry::default(),
        provider_prompt_discovery: Arc::new(ProviderPromptDiscoveryRegistry::default()),
        reply_observer: Default::default(),
        activity_broker,
        codex_controls: Arc::new(StdMutex::new(HashMap::new())),
        account_switches: AccountSwitchRegistry::default(),
        session_collector: session_collector
            .unwrap_or_else(|| crate::session_views::serve_collector(tmux_cache.clone())),
        tmux_cache,
        launch_profiles,
        history_catalog,
        retitle: Arc::new(crate::retitle::RetitleService::from_environment()),
        retitle_v3_manual_waiters: Arc::new(StdMutex::new(HashMap::new())),
        retitle_v3_continuations: Arc::new(StdMutex::new(HashSet::new())),
        managed_history_titles: Arc::new(StdMutex::new(ManagedHistoryTitleCache::default())),
        coordination_wait_workers: Arc::new(tokio::sync::Semaphore::new(
            COORDINATION_WAIT_WORKER_LIMIT,
        )),
        coordination_notification_wake: Arc::new(tokio::sync::Notify::new()),
        remote_outbox_wake: Arc::new(tokio::sync::Notify::new()),
        provider_usage: Arc::new(crate::usage::UsageService::from_environment()),
        board_programs: Arc::new(crate::board::ProgramCache::from_environment()),
    })
}

pub(super) fn state_with_absent_tmux(dir: &Path, log: &Path) -> Arc<ServeState> {
    let tmux = executable(
        &dir.join("tmux"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> {}
printf 'no server running on fixture socket\n' >&2
exit 1
"#,
            shell_words::quote(&log.to_string_lossy()),
        ),
    );
    state(dir, Some(TOKEN), tmux)
}

pub(super) fn attach_input<'a>(context: &'a CliContext, tmux: &'a Path) -> AttachInput<'a> {
    AttachInput {
        context,
        tmux,
        cache: Arc::default(),
    }
}

pub(in crate::serve) fn seed_session_with_runtime(
    state_dir: &Path,
    id: &str,
    agent: &str,
    tmux_session: &str,
) {
    super::seed_session(state_dir, id, agent, tmux_session);
    let record_path = state_dir.join("sessions").join(id).join("session.json");
    let mut record: Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    record["runtime"] = json!({
        "kind": "tmux",
        "tmux_session": tmux_session,
        "generation": 1,
        "started_at": "2000-01-01T00:00:00Z",
        "launch_id": format!("launch-{id}")
    });
    std::fs::write(record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
}
