//! Normalize a fresh selection before Console fingerprinting or local launch.
use crate::{AgentKind, CliError, launch_env};

pub(crate) fn select_model(
    agent: AgentKind,
    fresh: bool,
    model: String,
    switches: &mut launch_env::LaunchEnv,
) -> Result<(), CliError> {
    if agent != AgentKind::Agy || !fresh {
        return Err(CliError::usage(
            "agy-model-unsupported",
            "model selection requires a fresh agy start",
            None,
        ));
    }
    if switches.contains_key(super::MODEL_ENV) {
        return Err(CliError::usage(
            "launch-env-key-duplicate",
            "select the agy model only once",
            None,
        ));
    }
    switches.insert(super::MODEL_ENV.into(), model);
    launch_env::validate(switches)
}
