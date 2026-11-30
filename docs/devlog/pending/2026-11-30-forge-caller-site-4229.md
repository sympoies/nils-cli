## 2026-11-30 - forge-cli records an optional caller label in identity audit records
<!-- devlog-id: 2026-11-30-forge-caller-site-4229 -->

### Result

- `forge-cli` accepts a global `--caller-site <label>` flag and a `FORGE_CALLER_SITE`
  environment value (the flag wins). Every identity audit record now carries
  `caller_site`, the label or an explicit `null`.
- A label is 1-64 bytes of `[a-z0-9._:-]`; anything else is refused with the
  `caller_site_invalid` validation error (exit 65) before identity resolution,
  any provider call, or any audit write.

### Why / context

- Background jobs that share one principal or GitHub App could not be told apart,
  so per-caller consumption of the shared quota was invisible.
- All audit writers funnel through one append function in `nils-common`, so the
  label is injected there once; the cross-process cache keys are unchanged.
- The read-only per-caller summary from the issue is not part of this change; it
  is left to a follow-up on the issue.
- To keep `cli.rs` within its size baseline, the parse-error helpers moved to a new
  module and the baseline row was refreshed downward.

### Evidence

- Tier B (feature): tests were written with the implementation, so there is no
  retained red record; the first run of the five integration tests had four green
  and one red caused by a wrong assertion field (`kind` instead of `code`), fixed
  before delivery.
- Green: `cargo nextest` for `identity_caller_site` (env, flag, flag over env,
  absent label as `null` with other fields intact, invalid flag or env refused
  with no provider call and no audit write): 5 passed. `nils-common`
  `caller_site` unit tests: 2 passed.
- Repo gates: `markdownlint-audit.sh --strict`, `file-size-audit.sh --strict`
  and `completion-freshness-audit.sh --bin forge-cli` pass; `cargo fmt` clean.
- Full workspace nextest on a shared host: 11154 run, 53 failed, none in
  `forge-cli` or `nils-common`; the failures are in crates this change does not
  touch (host tool and path-length dependent), and the git-cli gpg-socket case
  passes when run alone.
- Measurement: no provider calls added; the label is read once per invocation.
