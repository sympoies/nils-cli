## 2026-12-14 - Claude same-account recheck restarts a failed runtime after a newer publication
<!-- devlog-id: 2026-12-14-issue-4720-recheck-restart -->

### Result

- The operator recheck (account switch to the bound Claude account) of a failed
  current runtime with a strictly newer publication now runs the guarded
  same-account restart (idle, empty composer, sealed /exit, no --force) under
  the auth-recovery operation lock and returns auth_recheck state restarted
  once the replacement is ready and unquarantined.
- Recheck refusals carry state, restart_performed and last_published_at:
  waiting_for_credential_sync, restart_deferred with blocking_reason,
  restart_failed (same_account_restart_failed), provider_verification_required,
  recovery_in_progress and preflight_refused. A carried-only release returns
  state released. The CLI and the serve account route both expose auth_recheck.
- The scheduled recheck never restarts; its attempt results are unchanged. A
  failed runtime without a launch publication checkpoint is not restarted and
  reports provider_verification_required (documented contract gap). The daemon
  automatic restart (issue item 3) stays deferred under the issue's scope hold.

### Why / context

- A quarantined Claude session whose current runtime failed stayed stuck after
  a same-account credential refresh: every recheck outcome was a refusal and
  the recommended guarded restart was never performed.

### Evidence

- Seven recheck contract tests failed before the change and pass after it; the
  18 existing recheck and scheduled-recheck tests pass unmodified.

### Links

- <https://github.com/sympoies/nils-cli/issues/4720>
