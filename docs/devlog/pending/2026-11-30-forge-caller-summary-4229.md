## 2026-11-30 - forge-cli summarizes audited usage by principal and caller label
<!-- devlog-id: 2026-11-30-forge-caller-summary-4229 -->

### Result

- New read-only `forge-cli identity usage [--since <WHEN>] [--until <WHEN>]` groups
  audited provider calls by principal and `caller_site` over the window
  `[since, until)` (default: the last 24 hours). Text and JSON output; an unset
  label is `(unset)` in text and `null` in JSON. `calls` counts `authorized`
  records, `refused` counts other non-follow-up records, and `unparsed_records`
  reports lines that could not be read. It reads the active file and its rotated
  copies and never writes an audit record.
- Bounds are RFC 3339 timestamps or ages (`30m`, `24h`, `7d`); anything else, or
  `since >= until`, is refused with `usage_window_invalid` (exit 65).
- A non-UTF-8 `FORGE_CALLER_SITE` is now refused with `caller_site_invalid`
  instead of being treated as unset (the caller-label review follow-up).

### Why / context

- The caller label alone did not let an operator see which caller consumes a shared
  principal's quota; this is the remaining acceptance of the caller-label issue.
- The reader lives in a new `nils-common` module next to the audit writer so the
  record shape is read where it is written. The identity CLI types moved to a new
  `cli/identity.rs` module so `cli.rs` stays within its size baseline (row refreshed
  downward, 2267 to 2231 lines).
- Rotation keeps at most five files, so a window older than the oldest retained
  record is incomplete; this is documented in the identity policy spec.

### Evidence

- Tier A (non-UTF-8 label): red first, retained with `test-first-evidence`.
  `identity_caller_site::non_utf8_env_label_is_refused_before_any_provider_call`
  failed before the fix (`assertion left != right failed: Some(0)`, the run exited 0
  and treated the label as unset) and passes after it.
- Tier B (summary): `nils-common` `forge_identity::usage` unit tests (grouping by
  principal and label across active and rotated files, window start inclusive and
  end exclusive, null label including records without the key, refusals, unparsed
  lines, missing trail) and `forge-cli` `identity_usage` integration tests (JSON
  shape and no audit write, text output, invalid window, empty trail) plus a
  round trip through the real writer pass.
- Workspace-crate run, `cargo nextest run --no-fail-fast -p nils-forge-cli -p
  nils-common`: 2895 run, 2888 passed, 7 failed
  (`forge_identity_https` / `forge_identity_network` helper cases, one
  `repo_push_default` credential-redaction case, one `pr_review_handoff`
  deleted-producer case). These exercise code this change does not modify; they were
  not re-run against the base commit. Four identity policy cases that shell out to
  `git` failed in one earlier parallel run and passed alone and in the later run.
- `nils-cli-checks-entrypoint.sh --local-fast`: every audit stage passed (markdown
  lint, file-size, docs, public boundary, output contract). The fail-fast test stage
  stopped at an unrelated `nils-agent-session` tmux inventory case after 3661
  passed.
- Measurement: a full 20 MiB trail (five files, 46,090 records) summarizes in about
  0.54 s wall time on a debug build; the command adds no provider call.
- Repo gates: `file-size-audit.sh --strict`, `markdownlint-audit.sh --strict`,
  completion syntax (`zsh -n`, `bash -n`) and regenerated completions pass.
