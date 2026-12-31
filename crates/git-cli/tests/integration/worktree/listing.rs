//! Inject the available listing budget at the Git output boundary. The real
//! CLI still enforces 8 MiB, including in the queue. Only the number of
//! filesystem entries needed to cross that limit changes.
use super::{RemovalFixture, fs};

pub(super) const FULL: usize = 8 * 1024 * 1024;

pub(super) fn bound() -> usize {
    // The scheduled Linux full-validation job runs the original fixtures.
    if cfg!(target_os = "linux") && std::env::var("GITHUB_EVENT_NAME").as_deref() == Ok("schedule")
    {
        FULL
    } else {
        64 * 1024
    }
}

pub(super) enum Output {
    Stage,
    Record,
}

pub(super) fn reserve(fixture: &RemovalFixture, bound: usize, output: Output) {
    if bound == FULL {
        return;
    }
    // Prefix only the relevant probe. Complete non-gitlink stage rows leave
    // the scan result unchanged, as does leading whitespace for the JSON.
    let (args, row) = match output {
        Output::Stage => (
            "ls-files --stage -z",
            format!("100644 {} 0\t{}\0", "1".repeat(40), "x".repeat(205)),
        ),
        Output::Record => ("show -s --format=%B", " ".to_owned()),
    };
    let reserved = FULL - bound;
    let prefix = row.repeat(reserved / row.len());
    assert_eq!(prefix.len(), reserved);
    fs::write(fixture.probes.path().join("git.prefix"), prefix).unwrap();
    fixture.probes.write_exe(
        "git",
        &format!(
            r#"#!/bin/sh
set -eu
if [ "${{1-}} ${{2-}} ${{3-}}" = "{args}" ]; then
    cat "$0.prefix"
    : > "$0.used"
fi
exec /usr/bin/git "$@"
"#
        ),
    );
}

pub(super) fn assert_reserved(fixture: &RemovalFixture, bound: usize) {
    if bound != FULL {
        assert!(
            fixture.probes.path().join("git.used").exists(),
            "missing listing prefix"
        );
    }
}
