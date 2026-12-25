//! Archive switches and directory (spec section "Switches").

use std::path::PathBuf;

use crate::row::{Cls, Row, Speaker, UNASSIGNED, sanitize_role};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveConfig {
    pub dir: PathBuf,
    /// Only sessions with one of these roles are archived.
    pub roles: Vec<String>,
    pub user: bool,
    pub final_answer: bool,
    pub mail_in: bool,
    pub mail_out: bool,
    pub notice: bool,
    /// Minutes between two reconcile runs of the daemon. `0` turns them off.
    pub reconcile_minutes: u32,
}

const ENV_PREFIX: &str = "AGENT_SESSION_ARCHIVE_";

impl ArchiveConfig {
    /// The defaults for `dir`: no role and no periodic reconcile run, `user` and
    /// `final` on, the rest off.
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            roles: Vec::new(),
            user: true,
            final_answer: true,
            mail_in: false,
            mail_out: false,
            notice: false,
            reconcile_minutes: 0,
        }
    }

    /// Resolve from an environment lookup and the optional config file text.
    /// A config file that does not parse is ignored.
    pub fn resolve(
        env: &dyn Fn(&str) -> Option<String>,
        file: Option<&str>,
        default_dir: PathBuf,
    ) -> Self {
        let mut config = Self::with_dir(default_dir);
        let table = file
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|table| table.get("archive").and_then(|v| v.as_table()).cloned());
        if let Some(table) = table {
            let flag = |key: &str| table.get(key).and_then(toml::Value::as_bool);
            config.user = flag("user").unwrap_or(config.user);
            config.final_answer = flag("final").unwrap_or(config.final_answer);
            config.mail_in = flag("mail_in").unwrap_or(config.mail_in);
            config.mail_out = flag("mail_out").unwrap_or(config.mail_out);
            config.notice = flag("notice").unwrap_or(config.notice);
            if let Some(roles) = table.get("roles").and_then(toml::Value::as_array) {
                config.roles = roles
                    .iter()
                    .filter_map(|role| role.as_str().map(str::to_owned))
                    .collect();
            }
            let minutes = table.get("reconcile_minutes");
            if let Some(minutes) = minutes.and_then(toml::Value::as_integer) {
                config.reconcile_minutes =
                    u32::try_from(minutes).unwrap_or(config.reconcile_minutes);
            }
            if let Some(dir) = table.get("dir").and_then(toml::Value::as_str) {
                config.dir = PathBuf::from(dir);
            }
        }
        let flag = |name: &str| env(&format!("{ENV_PREFIX}{name}")).and_then(|v| parse_flag(&v));
        config.user = flag("USER").unwrap_or(config.user);
        config.final_answer = flag("FINAL").unwrap_or(config.final_answer);
        config.mail_in = flag("MAIL_IN").unwrap_or(config.mail_in);
        config.mail_out = flag("MAIL_OUT").unwrap_or(config.mail_out);
        config.notice = flag("NOTICE").unwrap_or(config.notice);
        if let Some(roles) = env(&format!("{ENV_PREFIX}ROLES")) {
            config.roles = roles.split(',').map(|role| role.trim().into()).collect();
        }
        let minutes = env(&format!("{ENV_PREFIX}RECONCILE_MINUTES"));
        if let Some(minutes) = minutes.and_then(|value| value.trim().parse().ok()) {
            config.reconcile_minutes = minutes;
        }
        if let Some(dir) = env(&format!("{ENV_PREFIX}DIR")).filter(|v| !v.is_empty()) {
            config.dir = PathBuf::from(dir);
        }
        config
    }

    /// Resolve from the process environment and the config file on disk.
    pub fn from_env() -> Self {
        let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let home = env("HOME").map(PathBuf::from).unwrap_or_default();
        let base = |xdg: &str, fallback: &str| {
            env(xdg)
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(fallback))
        };
        let dir = base("XDG_DATA_HOME", ".local/share").join("agent-session/conversations");
        let file = base("XDG_CONFIG_HOME", ".config").join("agent-session/archive.toml");
        let text = std::fs::read_to_string(file).ok();
        Self::resolve(&env, text.as_deref(), dir)
    }

    /// Whether `row` may be stored: its role is on the list and its source is
    /// switched on.
    pub fn enabled(&self, row: &Row) -> bool {
        self.archives(&row.role) && self.source_enabled(row)
    }

    /// Whether sessions with `role` are archived. A role that cannot name a
    /// directory is stored as `_unassigned`, so the list never admits it.
    pub fn archives(&self, role: &str) -> bool {
        sanitize_role(role) != UNASSIGNED && self.roles.iter().any(|listed| listed == role)
    }

    /// Whether the source `row` belongs to is switched on.
    pub(crate) fn source_enabled(&self, row: &Row) -> bool {
        match (row.cls, row.speaker) {
            (Cls::Human, _) => self.user,
            (Cls::Final, _) => self.final_answer,
            (Cls::Peer, Speaker::User) => self.mail_in,
            (Cls::Peer, Speaker::Agent) => self.mail_out,
            (Cls::Notice, _) => self.notice,
        }
    }
}

fn parse_flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}
