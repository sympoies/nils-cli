//! Parse-error rendering helpers for the forge-cli front end.
use nils_common::cli_contract::OutputFormat;
use std::ffi::OsString;

/// Scan raw argv for `--format json`, `--format=json`, or the (forbidden but
/// pre-parse-time) `--json` token so parse errors render as the JSON envelope
/// when the caller asked for JSON.
pub(super) fn detect_format_from_argv(argv: &[OsString]) -> OutputFormat {
    let mut iter = argv.iter().skip(1);
    while let Some(arg) = iter.next() {
        let Some(s) = arg.to_str() else { continue };
        if s == "--format"
            && let Some(next) = iter.next()
            && let Some(value) = next.to_str()
            && value.eq_ignore_ascii_case("json")
        {
            return OutputFormat::Json;
        }
        if let Some(rest) = s.strip_prefix("--format=")
            && rest.eq_ignore_ascii_case("json")
        {
            return OutputFormat::Json;
        }
    }
    OutputFormat::Text
}

/// Reduce clap's multi-line error rendering to a single, terse message
/// suitable for the envelope's `error.message` field.
pub(super) fn render_clap_message(err: &clap::Error) -> String {
    err.to_string()
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            let line = line.trim();
            line.strip_prefix("error:")
                .map(str::trim)
                .unwrap_or(line)
                .to_string()
        })
        .unwrap_or_else(|| "command-line parse failed".to_string())
}
