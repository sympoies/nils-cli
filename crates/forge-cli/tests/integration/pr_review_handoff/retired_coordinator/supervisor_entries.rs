use super::*;
use pretty_assertions::assert_eq;

fn recover(entries: &str, format: &str) -> super::super::super::support::CmdOutput {
    let seeded = records(retired_coordinator_handoff(), None);
    let stub = coordinator_board(
        writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded),
        "stopped",
        "",
    );
    let global = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&global).unwrap();
    let actor = review_state::sha256_digest(b"successor-session");
    fs::write(
        global.join("config.toml"),
        format!("[review_handoff]\nsupervisors = ['{actor}']"),
    )
    .unwrap();
    let args = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        format,
        "pr",
        "review-handoff",
        "recover",
        "7",
        "--expected-head",
        HEAD,
        "--expected-state",
        &seeded[0].record_digest,
        "--base-sha",
        OLD,
        "--reason",
        "coordinator-retired",
    ];
    run_with_supervisor_entries(&stub, &args, entries, "origin", "2h")
}

#[test]
fn mixed_policy_authorizes_only_an_exact_base_selector_through_append() {
    let actor = review_state::sha256_digest(b"successor-session");
    let out = recover(&format!("['role:bad role', '{actor}']"), "json");
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["handoff"]["coordinator_digest"], actor);
    assert_eq!(data["handoff"]["assignment_generation"], 2);
}

#[test]
fn malformed_selectors_cannot_authorize_by_repair_or_global_fallback() {
    let actor = review_state::sha256_digest(b"successor-session");
    let other = review_state::sha256_digest(b"another-actor");
    for (entries, message) in [
        (
            format!("[' {actor}', '{other}', 1]"),
            "ignored malformed entries at indexes 0, 2",
        ),
        (
            format!("['role:build-captain', '{actor} ']"),
            "ignored malformed entries at indexes 1",
        ),
        (
            format!("['{actor} ', 'role:bad role']"),
            "supervisor selectors are invalid",
        ),
        (format!("'{actor}'"), "supervisor selectors are invalid"),
    ] {
        for format in ["text", "json"] {
            let out = recover(&entries, format);
            let output = format!("{}{}", out.stdout, out.stderr);
            assert_eq!(out.code, 65, "{output}");
            assert!(output.contains(message), "{output}");
            for raw in [&*actor, &*other, "build-captain", "bad role"] {
                assert!(!output.contains(raw), "{output}");
            }
            if format == "json" {
                assert_eq!(
                    parse_envelope(&out.stdout)["error"]["code"],
                    "review_writer_conflict"
                );
            }
        }
    }
}
