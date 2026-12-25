//! Reconcile and the daemon store only sessions whose role is on the configured
//! list. Synthetic transcripts only.

use pretty_assertions::assert_eq;
use serde_json::json;

use super::archive_commands::{Host, text, tree};
use super::archive_reconcile::{eventually, serve};

type Writer = fn(&Host);

const WRITERS: [(&str, Writer); 2] = [("reconcile", reconcile), ("daemon", daemon)];

/// The role of a session, the `[archive]` table and whether it is archived.
const CASES: [(Option<&str>, &str, bool); 5] = [
    (Some("role-a"), "roles = [\"role-c\", \"role-a\"]", true),
    (Some("role-b"), "roles = [\"role-a\"]", false),
    (None, "roles = [\"role-a\"]", false),
    (Some("role-a"), "roles = []", false),
    (Some("role-a"), "", false),
];

fn reconcile(host: &Host) {
    host.reconcile(&["--changed"]);
}

fn daemon(host: &Host) {
    let known = host.path("state/archive-reconcile/unchanged.json");
    let before = std::fs::read(&known).ok();
    let (_daemon, _) = serve(host, Some("15"));
    eventually("the first run ends", || {
        std::fs::read(&known).is_ok_and(|now| Some(now) != before)
    });
}

fn session(role: Option<&str>) -> Host {
    let host = Host::new();
    host.record("one", "claude", role, "prov-a");
    host.transcript("prov-a", &[("ask", "question"), ("say", "answer")]);
    host
}

#[test]
fn each_writer_stores_only_a_role_on_the_list() {
    for (name, write) in WRITERS {
        for (role, table, archived) in CASES {
            let host = session(role);
            host.archived_roles(table);
            write(&host);
            let expected = match role {
                Some(role) if archived => {
                    vec![
                        text(role, "human", "question"),
                        text(role, "final", "answer"),
                    ]
                }
                _ => vec![],
            };
            assert_eq!(host.texts(), expected, "{name} {role:?} {table}");
            assert_eq!(host.path("archive").exists(), archived, "{name} {table}");
            assert_eq!(tree(&host.path("archive.spool")).len(), 0, "{name}");
        }
    }
}

#[test]
fn a_role_that_leaves_the_list_keeps_its_rows_and_adds_none() {
    for (name, write) in WRITERS {
        let host = session(Some("role-a"));
        host.archived_roles("roles = [\"role-a\"]");
        write(&host);
        let archive = tree(&host.path("archive"));
        assert_eq!(host.rows().len(), 2, "{name}");

        host.archived_roles("roles = [\"role-b\"]");
        let next = json!({"hook_event_name": "UserPromptSubmit", "session_id": "prov-a",
            "prompt_id": "p-2", "prompt": "next question"});
        host.hook("one", &next, true, &[]);
        host.transcript(
            "prov-a",
            &[
                ("ask", "question"),
                ("say", "answer"),
                ("ask", "next question"),
                ("say", "next answer"),
            ],
        );
        write(&host);
        assert_eq!(tree(&host.path("archive")), archive, "{name}");
        assert_eq!(tree(&host.path("archive.spool")).len(), 0, "{name}");
    }
}
