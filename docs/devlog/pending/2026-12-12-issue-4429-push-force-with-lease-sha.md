## 2026-12-12 - git-cli push: pin force-with-lease to an explicit expected SHA
<!-- devlog-id: 2026-12-12-issue-4429-push-force-with-lease-sha -->

### Result

- git-cli push accepts `--force-with-lease=<ref>:<expected-sha>`, pinning the
  lease to one exact remote value; the bare --force-with-lease form is
  byte-for-byte unchanged.
- <ref> must name the checked-out branch; anything else refuses as
  lease-ref-mismatch before any network call, and the destination refspec is
  always refs/heads/<branch>:refs/heads/<branch>.
- Git enforces the fence via `--force-with-lease=refs/heads/<branch>:<sha>`; a
  stale lease refuses as lease-expected-mismatch (exit 65) with details {ref,
  expected, observed} after a confirmed post-failure remote read.
- The push JSON result always includes expected_remote_sha (the normalized
  expected SHA, null for the bare form and for no lease); the schema stays
  cli.git-cli.push.v1.

### Why / context

- The bare-form lease compares against the remote-tracking ref, which a
  concurrent git fetch moves, so a push approved at one expected SHA could be
  enforced against a different value (issue #4429).

### Evidence

- Test-first: the lease parse/output tests (2 lib, 6 integration) were
  recorded red against the unimplemented change, then turned green; a seventh
  integration test pins the absent-remote-ref branch (observed null).
- Local gate: bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast
  passes 537/537 git-cli tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4429>
