use serde_json::Value;

use crate::cli::ToolProfile;
use crate::error::CliError;

const HARD_DENIED_COMMON: &[&str] = &[
    "agent",
    "analyze",
    "audio",
    "browser",
    "clipboard",
    "config",
    "credentials",
    "image",
    "mcp_agent",
    "shell",
];

const HARD_DENIED_CLI: &[&str] = &[
    "bridge",
    "clean",
    "daemon",
    "mcp",
    "open",
    "permissions",
    "run",
];

const ADMITTED_CLI: &[&str] = &[
    "action",
    "app",
    "capture",
    "click",
    "dialog",
    "dock",
    "drag",
    "menu",
    "menubar",
    "move",
    "paste",
    "press",
    "screen",
    "scroll",
    "see",
    "set_value",
    "space",
    "tools",
    "type",
    "verify",
    "window",
];

const REVIEWED_CAPTURE_SUBCOMMANDS: &[&str] = &["live", "video"];

const HARD_DENIED_OPTIONS: &[&str] = &[
    "analyze",
    "api_key",
    "credential",
    "credentials",
    "model",
    "provider",
];

const OBSERVE: &[&str] = &["see", "inspect_ui", "permissions", "sleep", "verify_state"];

const INTERACT: &[&str] = &[
    "see",
    "inspect_ui",
    "permissions",
    "sleep",
    "verify_state",
    "click",
    "type",
    "press",
    "scroll",
    "drag",
    "move",
    "set_value",
    "action",
    "window",
    "app",
    "menu",
];

const EXTENDED: &[&str] = &[
    "see",
    "inspect_ui",
    "permissions",
    "sleep",
    "verify_state",
    "click",
    "type",
    "press",
    "scroll",
    "drag",
    "move",
    "set_value",
    "action",
    "window",
    "app",
    "menu",
    "dialog",
    "dock",
    "space",
    "capture",
    "paste",
];

pub fn validate_exec_argv(argv: &[String]) -> Result<(), CliError> {
    let command = argv
        .first()
        .filter(|value| !value.starts_with('-'))
        .map(|value| normalize_tool(value))
        .ok_or_else(|| {
            CliError::usage(
                "Peekaboo argv must start with a command; leading global options are not admitted",
            )
        })?;
    if is_cli_hard_denied(&command) {
        return Err(policy_error(format!(
            "Peekaboo command `{command}` is disabled by the adapter safety ceiling"
        )));
    }
    if !ADMITTED_CLI.contains(&command.as_str()) {
        return Err(policy_error(format!(
            "Peekaboo command `{command}` is not in the pinned adapter allowlist"
        )));
    }
    if command == "capture" {
        let subcommand = argv.get(1).map(|value| normalize_tool(value));
        if subcommand
            .as_deref()
            .is_none_or(|value| !REVIEWED_CAPTURE_SUBCOMMANDS.contains(&value))
        {
            return Err(policy_error(
                "Peekaboo capture subcommand is not in the pinned adapter allowlist",
            ));
        }
    }
    if command == "screen" {
        let subcommand = argv.get(1).map(|value| normalize_tool(value));
        if subcommand.as_deref() != Some("list") {
            return Err(policy_error(
                "Peekaboo screen subcommand is not in the pinned adapter allowlist",
            ));
        }
    }
    if command == "verify"
        && argv.iter().skip(1).any(|value| {
            let normalized = normalize_tool(
                value
                    .trim_start_matches('-')
                    .split('=')
                    .next()
                    .unwrap_or(value),
            );
            normalized == "screenshot"
        })
    {
        return Err(policy_error(
            "Peekaboo verify screenshots are disabled; use an adapter-owned observation artifact",
        ));
    }
    if command == "see" && see_saves_to_default_directory(argv) {
        return Err(policy_error(
            "Peekaboo `see` without an output path would save this capture in the default directory, the user's Desktop",
        )
        .with_hint(
            "Add `--path <file>.png` with a private path on the target host. If you need the element map and no image file, use `--json` without `--no-elements`, `--region`, or `--mode area|multi`.",
        ));
    }
    if argv.iter().skip(1).any(|value| denied_option(value)) {
        return Err(policy_error(format!(
            "Peekaboo command `{command}` requests an AI/provider capability disabled by the adapter safety ceiling"
        )));
    }
    Ok(())
}

/// Without an output path, Peekaboo 4.11.1 saves pixel-only captures in its
/// default directory (`~/Desktop`) and reports null paths. Other captures go
/// there too unless JSON output selects a temporary file.
///
/// Peekaboo keeps the last value of a repeated option, across its aliases. Rather
/// than model that order, any `area`/`multi` mode counts as pixel-only and any
/// blank output value counts as no path.
fn see_saves_to_default_directory(argv: &[String]) -> bool {
    let options: Vec<&str> = argv
        .iter()
        .skip(1)
        .map(String::as_str)
        .take_while(|value| *value != "--")
        .collect();
    let flag = |names: &[&str]| options.iter().any(|value| names.contains(value));
    let values = |names: &[&str]| -> Vec<&str> {
        options
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                if names.contains(value) {
                    return options.get(index + 1).copied();
                }
                value
                    .split_once('=')
                    .filter(|(name, _)| names.contains(name))
                    .map(|(_, value)| value)
            })
            .collect()
    };
    let paths = values(&["--path", "--save", "--output", "-o"]);
    if flag(&["--help", "-h", "--no-screenshot"])
        || (!paths.is_empty() && paths.iter().all(|path| !path.is_empty()))
    {
        return false;
    }
    let pixel_only = flag(&["--no-elements"])
        || !values(&["--region"]).is_empty()
        || values(&["--mode"])
            .iter()
            .any(|mode| matches!(*mode, "area" | "multi"));
    pixel_only || !flag(&["--json", "-j", "--json-output", "--jsonOutput"])
}

pub fn exec_command(argv: &[String]) -> Option<String> {
    argv.first().map(|value| normalize_tool(value))
}

pub fn mutating_command(command: &str) -> bool {
    matches!(
        normalize_tool(command).as_str(),
        "action"
            | "click"
            | "type"
            | "press"
            | "scroll"
            | "drag"
            | "move"
            | "set_value"
            | "window"
            | "app"
            | "menu"
            | "menubar"
            | "dialog"
            | "dock"
            | "space"
            | "capture"
            | "paste"
    )
}

pub fn mutating_invocation(argv: &[String]) -> bool {
    let informational = argv
        .iter()
        .skip(1)
        .take_while(|value| value.as_str() != "--")
        .any(|value| matches!(value.as_str(), "--help" | "-h"));
    !informational
        && !read_only_family_invocation(argv)
        && exec_command(argv).as_deref().is_some_and(mutating_command)
}

pub(crate) fn read_only_family_invocation(argv: &[String]) -> bool {
    let Some(command) = argv.first().map(|value| normalize_tool(value)) else {
        return false;
    };
    let Some(subcommand) = argv.get(1).map(|value| normalize_tool(value)) else {
        return false;
    };
    matches!(command.as_str(), "app" | "screen" | "window") && subcommand == "list"
}

pub fn snapshot_lineage(argv: &[String]) -> Option<String> {
    argv.iter().enumerate().find_map(|(index, value)| {
        if value == "--snapshot" {
            return argv
                .get(index + 1)
                .filter(|candidate| !candidate.trim().is_empty() && !candidate.starts_with('-'))
                .cloned();
        }
        value
            .strip_prefix("--snapshot=")
            .filter(|candidate| !candidate.trim().is_empty())
            .map(str::to_owned)
    })
}

pub fn allowed_tools(profile: ToolProfile) -> &'static [&'static str] {
    match profile {
        ToolProfile::Observe => OBSERVE,
        ToolProfile::Interact => INTERACT,
        ToolProfile::Extended => EXTENDED,
    }
}

pub fn allowed_tools_csv(profile: ToolProfile) -> String {
    allowed_tools(profile).join(",")
}

pub fn denied_tools_csv() -> String {
    HARD_DENIED_COMMON.join(",")
}

pub fn disabled_capabilities() -> Vec<&'static str> {
    let mut disabled = HARD_DENIED_COMMON.to_vec();
    disabled.extend(["permission_mutation", "http_mcp", "sse_mcp"]);
    disabled.sort_unstable();
    disabled.dedup();
    disabled
}

pub fn tool_allowed(profile: ToolProfile, tool: &str) -> bool {
    let normalized = normalize_tool(tool);
    !is_common_hard_denied(&normalized) && allowed_tools(profile).contains(&normalized.as_str())
}

pub fn mcp_call_allowed(profile: ToolProfile, tool: &str, request: &Value) -> bool {
    let normalized = normalize_tool(tool);
    tool_allowed(profile, &normalized)
        && (normalized != "permissions" || !contains_permission_mutation(request))
        && !accepts_unverified_dispatch(request)
}

/// Peekaboo 4.11.1 MCP `click` and `press` can report an unverified dispatch as
/// success. Only the strict default stays admitted.
fn accepts_unverified_dispatch(request: &Value) -> bool {
    request
        .pointer("/params/arguments/accept_dispatched")
        .is_some_and(|value| value != &Value::Bool(false))
}

fn contains_permission_mutation(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.values().any(contains_permission_mutation),
        Value::Array(values) => values.iter().any(contains_permission_mutation),
        Value::String(value) => matches!(
            normalize_tool(value).as_str(),
            "grant" | "request" | "reset" | "authorize" | "open_settings"
        ),
        _ => false,
    }
}

pub fn normalize_tool(value: &str) -> String {
    value.trim().to_ascii_lowercase().replace('-', "_")
}

fn is_common_hard_denied(tool: &str) -> bool {
    HARD_DENIED_COMMON.contains(&tool)
}

fn is_cli_hard_denied(tool: &str) -> bool {
    is_common_hard_denied(tool) || HARD_DENIED_CLI.contains(&tool)
}

fn denied_option(value: &str) -> bool {
    let option = value
        .trim_start_matches('-')
        .split('=')
        .next()
        .map(normalize_tool)
        .unwrap_or_default();
    HARD_DENIED_OPTIONS.contains(&option.as_str())
}

fn policy_error(message: impl Into<String>) -> CliError {
    CliError::policy(message).with_operation("policy")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ToolProfile, allowed_tools, mcp_call_allowed, mutating_invocation, tool_allowed,
        validate_exec_argv,
    };

    #[test]
    fn help_and_version_invocations_are_informational_but_real_actions_still_mutate() {
        assert!(!mutating_invocation(&["click".into(), "--help".into()]));
        assert!(!mutating_invocation(&["type".into(), "-h".into()]));
        assert!(!mutating_invocation(&[
            "capture".into(),
            "live".into(),
            "--help".into()
        ]));
        assert!(!mutating_invocation(&[
            "app".into(),
            "launch".into(),
            "--help".into()
        ]));
        assert!(!mutating_invocation(&[
            "window".into(),
            "move".into(),
            "-h".into()
        ]));
        assert!(!mutating_invocation(&[
            "click".into(),
            "--on".into(),
            "B1".into(),
            "--help".into()
        ]));
        assert!(mutating_invocation(&[
            "type".into(),
            "--".into(),
            "--help".into()
        ]));
        assert!(mutating_invocation(&["app".into(), "--version".into()]));
        assert!(mutating_invocation(&["window".into(), "-V".into()]));
        assert!(mutating_invocation(&[
            "click".into(),
            "--on".into(),
            "1".into()
        ]));
        assert!(mutating_invocation(&["type".into(), "9".into()]));
    }

    #[test]
    fn read_only_family_subcommands_do_not_require_postconditions() {
        assert!(!mutating_invocation(&["app".into(), "list".into()]));
        assert!(!mutating_invocation(&[
            "window".into(),
            "list".into(),
            "--app".into(),
            "Calculator".into()
        ]));
        assert!(mutating_invocation(&[
            "app".into(),
            "launch".into(),
            "Calculator".into()
        ]));
        assert!(mutating_invocation(&[
            "window".into(),
            "move".into(),
            "--app".into(),
            "Calculator".into()
        ]));
    }

    #[test]
    fn hard_denials_apply_to_cli() {
        assert!(validate_exec_argv(&["see".into(), "--json".into()]).is_ok());
        assert!(
            validate_exec_argv(&["see".into(), "--analyze".into(), "describe".into()]).is_err()
        );
        assert!(validate_exec_argv(&["see".into(), "--analyze=describe".into()]).is_err());
        assert!(validate_exec_argv(&["future-unsafe-command".into()]).is_err());
        assert!(validate_exec_argv(&["browser".into(), "status".into()]).is_err());
        assert!(validate_exec_argv(&["permissions".into(), "grant".into()]).is_err());
        assert!(validate_exec_argv(&["bridge".into(), "status".into()]).is_err());
        assert!(validate_exec_argv(&["run".into(), "unreviewed.json".into()]).is_err());
        assert!(
            validate_exec_argv(&[
                "capture".into(),
                "action".into(),
                "--".into(),
                "/bin/sh".into(),
                "-c".into(),
                "touch owned".into(),
            ])
            .is_err()
        );
        for subcommand in ["live", "video"] {
            assert!(
                validate_exec_argv(&["capture".into(), subcommand.into(), "--help".into()]).is_ok(),
                "reviewed capture subcommand {subcommand} must remain admitted"
            );
        }
        assert!(
            validate_exec_argv(&[
                "--bridge-socket".into(),
                "/private/path".into(),
                "see".into()
            ])
            .is_err()
        );
    }

    #[test]
    fn profiles_are_monotonic_but_never_admit_hard_denials() {
        assert!(
            allowed_tools(ToolProfile::Observe).len() < allowed_tools(ToolProfile::Interact).len()
        );
        assert!(
            allowed_tools(ToolProfile::Interact).len() < allowed_tools(ToolProfile::Extended).len()
        );
        for profile in [
            ToolProfile::Observe,
            ToolProfile::Interact,
            ToolProfile::Extended,
        ] {
            assert!(!tool_allowed(profile, "shell"));
            assert!(!tool_allowed(profile, "browser"));
            assert!(!tool_allowed(profile, "image"));
            assert!(!tool_allowed(profile, "clipboard"));
        }
    }

    #[test]
    fn profiles_are_exactly_the_documented_upstream_tool_sets() {
        assert_eq!(
            allowed_tools(ToolProfile::Observe),
            ["see", "inspect_ui", "permissions", "sleep", "verify_state"]
        );
        assert_eq!(
            &allowed_tools(ToolProfile::Interact)[5..],
            [
                "click",
                "type",
                "press",
                "scroll",
                "drag",
                "move",
                "set_value",
                "action",
                "window",
                "app",
                "menu",
            ]
        );
        assert_eq!(
            &allowed_tools(ToolProfile::Extended)[16..],
            ["dialog", "dock", "space", "capture", "paste"]
        );
    }

    #[test]
    fn removed_peekaboo_v3_cli_commands_are_not_admitted() {
        for command in [
            "hotkey",
            "inspect-ui",
            "list",
            "perform-action",
            "run",
            "sleep",
            "swipe",
        ] {
            assert!(
                validate_exec_argv(&[command.into(), "--help".into()]).is_err(),
                "removed Peekaboo v3 command remained admitted: {command}",
            );
        }
        for command in ["action", "press", "verify"] {
            assert!(
                validate_exec_argv(&[command.into(), "--help".into()]).is_ok(),
                "Peekaboo v4 command was not admitted: {command}",
            );
        }
        assert!(validate_exec_argv(&["screen".into(), "list".into(), "--json".into()]).is_ok());
        assert!(validate_exec_argv(&["screen".into(), "capture".into()]).is_err());
    }

    #[test]
    fn verify_cannot_write_a_caller_selected_screenshot() {
        assert!(
            validate_exec_argv(&[
                "verify".into(),
                "--app".into(),
                "Calculator".into(),
                "--window-exists".into(),
            ])
            .is_ok()
        );
        for option in ["--screenshot", "--screenshot=/tmp/verify.png"] {
            assert!(
                validate_exec_argv(&["verify".into(), option.into(), "/tmp/verify.png".into()])
                    .is_err(),
                "verify screenshot option remained admitted: {option}"
            );
        }
    }

    #[test]
    fn see_requires_an_output_path_only_when_peekaboo_would_use_its_default_directory() {
        let admitted = |line: &str| {
            let argv: Vec<String> = line.split(' ').map(str::to_owned).collect();
            validate_exec_argv(&argv).is_ok()
        };
        let leaked: Vec<&str> = [
            "see --app Calculator",
            "see --app Calculator --tree",
            "see --window-id 101 --no-elements --json",
            "see --mode=area --region 0,0,10,10 --json",
            "see --region 0,0,10,10 --json",
            "see --app Calculator --mode multi --json",
            "see --app Calculator --no-elements --path= --json",
            "see --mode window --mode multi --json",
            "see --mode multi --mode window --json",
            "see --mode=window --mode=area --json",
            "see --window-id 101 --no-elements --path /private/a.png --path= --json",
            "see --window-id 101 --no-elements --save /private/a.png --output= --json",
        ]
        .into_iter()
        .filter(|line| admitted(line))
        .collect();
        assert!(leaked.is_empty(), "implicit writes admitted: {leaked:#?}");
        for line in [
            "see --app Calculator --json",
            "see --app Calculator -j",
            "see --app Calculator --mode window --json-output",
            "see --app Calculator --tree --no-screenshot",
            "see --no-elements --help",
            "see --window-id 101 --no-elements --path /private/a.png",
            "see --window-id 101 --no-elements --path=/private/a.png",
            "see --window-id 101 --no-elements --save /private/a.png",
            "see --window-id 101 --no-elements --output /private/a.png",
            "see --window-id 101 --no-elements -o /private/a.png",
            "see --window-id 101 --no-elements --path /private/a.png --path /private/b.png",
            "see --app Calculator --mode window --mode window --json",
        ] {
            assert!(
                admitted(line),
                "capture without a Desktop write refused: {line}"
            );
        }
    }

    #[test]
    fn mcp_click_and_press_cannot_accept_an_unverified_dispatch() {
        for tool in ["click", "press"] {
            let admitted = |arguments: serde_json::Value| {
                mcp_call_allowed(
                    ToolProfile::Interact,
                    tool,
                    &json!({"params":{"name":tool,"arguments":arguments}}),
                )
            };
            assert!(admitted(json!({})), "{tool} must stay admitted");
            assert!(
                admitted(json!({"accept_dispatched":false})),
                "{tool} strict default must stay admitted"
            );
            for value in [json!(true), json!("true"), json!(1)] {
                assert!(
                    !admitted(json!({"accept_dispatched":value})),
                    "{tool} accepted an unverified dispatch: {value}"
                );
            }
        }
    }

    #[test]
    fn mcp_permission_status_is_observable_but_mutation_is_never_admitted() {
        assert!(mcp_call_allowed(
            ToolProfile::Observe,
            "permissions",
            &json!({"params":{"name":"permissions","arguments":{"action":"status"}}})
        ));
        assert!(!mcp_call_allowed(
            ToolProfile::Extended,
            "permissions",
            &json!({"params":{"name":"permissions","arguments":{"action":"grant"}}})
        ));
    }
}
