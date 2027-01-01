# Workspace Doc Retention Matrix v1

## Purpose

This matrix records finalized documentation ownership and retention decisions for the simplified
workspace architecture.

Decision fields:

- `scope`: `workspace-level` | `crate-local` | `transient-dev-record`
- `lifecycle`: `canonical` | `delete`
- `decision`: `keep` | `delete` | `move`

## Workspace-Level Inventory (Keep)

| Path | Scope | Lifecycle | Decision | Rationale |
| --- | --- | --- | --- | --- |
| `README.md` | `workspace-level` | `canonical` | `keep` | Workspace overview and contributor entrypoint. |
| `DEVELOPMENT.md` | `workspace-level` | `canonical` | `keep` | Maintenance principles, routine workflow, and canonical reference routing. |
| `AGENTS.md` | `workspace-level` | `canonical` | `keep` | Agent execution policy for this repository. |
| `docs/README.md` | `workspace-level` | `canonical` | `keep` | Workspace runbook and spec index grouped by reader task. |
| `BINARY_DEPENDENCIES.md` | `workspace-level` | `canonical` | `keep` | Shared runtime/tooling dependency contract. |
| `docs/devlog/README.md` | `workspace-level` | `canonical` | `keep` | Development log conventions, entry template, and month index. |
| `docs/devlog/YYYY-MM.md` | `workspace-level` | `canonical` | `keep` | Append-only monthly development log entries. |
| `docs/runbooks/cli-completion-development-standard.md` | `workspace-level` | `canonical` | `keep` | Canonical completion architecture and checks. |
| `docs/runbooks/cli-help-style-guide.md` | `workspace-level` | `canonical` | `keep` | Workspace help-text style and command-ordering guidance. |
| `docs/runbooks/crates-io-status-script-runbook.md` | `workspace-level` | `canonical` | `keep` | Workspace crates.io status workflow. |
| `docs/runbooks/markdown-template-development-standard.md` | `workspace-level` | `canonical` | `keep` | Shared Markdown template authoring and golden-test workflow. |
| `docs/runbooks/new-cli-crate-development-standard.md` | `workspace-level` | `canonical` | `keep` | New CLI crate standards. |
| `docs/runbooks/review-specialists-primitive.md` | `workspace-level` | `canonical` | `keep` | Shared specialist-review evidence contract. |
| `docs/runbooks/test-cleanup-governance.md` | `workspace-level` | `canonical` | `keep` | Stale-test lifecycle and CI guardrails. |
| `docs/runbooks/workspace-maintenance-reference.md` | `workspace-level` | `canonical` | `keep` | Detailed setup, validation, coverage, artifact, and publishing reference. |
| `docs/runbooks/delivery-and-releases.md` | `workspace-level` | `canonical` | `keep` | Delivery lanes, merge gates, and release flow. |
| `docs/specs/cli-output-contract-v1.md` | `workspace-level` | `canonical` | `keep` | Workspace CLI output envelope and exit-code contract. |
| `docs/specs/cli-service-json-contract-guideline-v1.md` | `workspace-level` | `canonical` | `keep` | Service-consumed CLI JSON contract guidance. |
| `docs/specs/completion-contract-template.md` | `workspace-level` | `canonical` | `keep` | Per-crate completion migration contract template. |
| `docs/specs/completion-coverage-matrix-v1.md` | `workspace-level` | `canonical` | `keep` | Completion obligations and enforcement metadata matrix. |
| `docs/specs/crate-cli-naming-convention-v1.md` | `workspace-level` | `canonical` | `keep` | Workspace crate and binary naming contract. |
| `docs/specs/crate-docs-placement-policy.md` | `workspace-level` | `canonical` | `keep` | Workspace docs placement policy. |
| `docs/specs/test-temp-directory-policy.md` | `workspace-level` | `canonical` | `keep` | Test temporary-directory ownership and leak prevention policy. |
| `docs/specs/third-party-artifacts-contract-v1.md` | `workspace-level` | `canonical` | `keep` | Third-party artifacts generation contract. |
| `docs/specs/workspace-ci-entrypoint-inventory-v1.md` | `workspace-level` | `canonical` | `keep` | CI owner-script inventory and keep/delete criteria. |
| `docs/specs/workspace-shared-crate-boundary-v1.md` | `workspace-level` | `canonical` | `keep` | Shared crate ownership boundaries. |
| `docs/specs/workspace-test-cleanup-lane-matrix-v1.md` | `workspace-level` | `canonical` | `keep` | Test cleanup sequencing and lane policy. |
| `docs/specs/workspace-doc-retention-matrix-v1.md` | `workspace-level` | `canonical` | `keep` | Doc ownership and retention source of truth (this file). |

## Crate-Local Inventory (Keep)

All paths below are classified as `scope=crate-local`, `lifecycle=canonical`, `decision=keep`.
Rationale: each file is owned by one crate and lives under `crates/<crate>/docs/**`.

This section is the authoritative crate-local docs inventory. It MUST match the canonical find
output exactly:

```bash
find crates -type f -name '*.md' \
  -not -path '*/tests/*' \
  -not -path '*/src/*' \
  -not -path '*/assets/*' \
  -not -path 'crates/*/README.md'
```

Top-level `crates/<crate>/README.md` files and `crates/<crate>/docs/README.md` index files are
tracked separately in the [Crate Top-Level README Inventory](#crate-top-level-readme-inventory-keep)
below; the canonical `find` glob `crates/*/README.md` excludes any `README.md` under a crate root
because BSD-style `-path` lets `*` cross slash boundaries.

- `crates/agent-hook/docs/reports/agent-hook-completion-migration-contract.md`
- `crates/agent-hook/docs/reports/dsh-finish-line-security-evidence.md`
- `crates/agent-hook/docs/specs/agent-hook-v1.md`
- `crates/agent-hook/docs/runbooks/commands.md`
- `crates/agent-hook/docs/specs/workspace-lease-v1.md`
- `crates/agent-hook/docs/specs/evaluation-and-degradation-v1.md`
- `crates/agent-hook/docs/specs/provider-setup-recovery-v1.md`
- `crates/agent-hook/docs/specs/dsh-finish-line-v1.md`
- `crates/agent-hook/docs/specs/data-policy-v1.md`
- `crates/agent-hook/docs/specs/finish-line-acceptance-v1.md`
- `crates/agent-runtime/docs/determinism.md`
- `crates/agent-session/docs/provider-turn-signal-evidence.md`
- `crates/agent-session/docs/reports/agent-session-completion-migration-contract.md`
- `crates/agent-session/docs/runbooks/auth-quarantine-acceptance.md`
- `crates/agent-session/docs/runbooks/claude-switch-refusal-acceptance.md`
- `crates/agent-session/docs/runbooks/codex-account-recovery-acceptance.md`
- `crates/agent-session/docs/runbooks/lifecycle-journal.md`
- `crates/agent-session/docs/runbooks/native-notice-acceptance.md`
- `crates/agent-session/docs/runbooks/operator-rules.md`
- `crates/agent-session/docs/runbooks/serve-daemon.md`
- `crates/agent-session/docs/runbooks/session-lifecycle.md`
- `crates/agent-session/docs/runbooks/state-retirement-inventory.md`
- `crates/agent-session/docs/runbooks/work-coordination.md`
- `crates/agent-session/docs/specs/activity-stream-v1.md`
- `crates/agent-session/docs/specs/agy-provider-design.md`
- `crates/agent-session/docs/specs/agy-capability-inventory.md`
- `crates/agent-session/docs/specs/control-plane-observation-v1.md`
- `crates/agent-session/docs/specs/lifecycle-decisions-v1.md`
- `crates/agent-session/docs/specs/mail-audit-v1.md`
- `crates/agent-session/docs/specs/native-busy-replies.md`
- `crates/agent-session/docs/specs/owner-prompt-intent.md`
- `crates/agent-session/docs/specs/send-composer-mailbox-design.md`
- `crates/agent-session/docs/specs/send-v1.md`
- `crates/agent-session/docs/specs/claude-auth-recovery-v1.md`
- `crates/agent-session/docs/specs/auth-failover-v1.md`
- `crates/agent-session/docs/specs/auth-alert-delivery-v1.md`
- `crates/agent-session/docs/specs/serve-api-v1.md`
- `crates/agent-session/docs/specs/broker-evidence-v1.md`
- `crates/agent-session/docs/specs/coordination-federation-v1.md`
- `crates/agent-session/docs/specs/coordination-interface-v1.md`
- `crates/agent-session/docs/specs/coordination-mailbox-v1.md`
- `crates/agent-session/docs/specs/coordination-runtime-v1.md`
- `crates/agent-session/docs/specs/coordination-schemas-v1.md`
- `crates/agent-session/docs/specs/serve-accounts-v1.md`
- `crates/agent-session/docs/specs/serve-history-v1.md`
- `crates/agent-session/docs/specs/history-change-stream-v1.md`
- `crates/agent-session/docs/specs/serve-mailbox-automation-v1.md`
- `crates/agent-session/docs/specs/serve-observation-v1.md`
- `crates/agent-session/docs/specs/serve-prompt-v1.md`
- `crates/agent-session/docs/specs/stale-drafts-v1.md`
- `crates/agent-session/docs/specs/serve-session-create-v1.md`
- `crates/agent-session/docs/specs/serve-session-modes-v1.md`
- `crates/agent-session/docs/specs/serve-terminal-v1.md`
- `crates/agent-session/docs/specs/serve-usage-v1.md`
- `crates/agent-session/docs/specs/history-images-v1.md`
- `crates/agent-memory/docs/specs/conversation-archive-v1.md`
- `crates/agent-session/docs/specs/history-row-classes-v1.md`
- `crates/agent-session/docs/specs/mailbox-read-events-v1.md`
- `crates/agent-session/docs/specs/resume-move-proof-v1.md`
- `crates/agent-session/docs/specs/console-resume-move-v1.md`
- `crates/agent-session/docs/specs/console-resume-move-transport-v1.md`
- `crates/agent-session/docs/specs/console-attested-create-v1.md`
- `crates/agent-session/docs/specs/console-succession-stop-v1.md`
- `crates/agent-session/docs/specs/domain-handover-v1.md`
- `crates/agent-session/docs/specs/scoped-worker-delegation-v1.md`
- `crates/agent-session/docs/specs/session-board-v1.md`
- `crates/agent-session/docs/specs/session-context-usage-v1.md`
- `crates/agent-session/docs/specs/session-metrics-v1.md`
- `crates/agent-session/docs/specs/session-coordination-v1.md`
- `crates/agent-session/docs/specs/session-lineage-work-v2.md`
- `crates/agent-session/docs/specs/session-maintenance-v1.md`
- `crates/agent-session/docs/specs/session-maintenance-v2.md`
- `crates/agent-session/docs/specs/session-notices-v1.md`
- `crates/agent-session/docs/specs/session-runtime-v1.md`
- `crates/agent-session/docs/specs/codex-approval-answers-design.md`
- `crates/agent-session/docs/specs/session-public-metadata-v1.md`
- `crates/agent-session/docs/specs/session-retitle-v2.md`
- `crates/agent-session/docs/specs/session-retitle-v3.md`
- `crates/agent-session/docs/specs/session-display-metadata-v1.md`
- `crates/agent-session/docs/turn-state-contract.md`
- `crates/agent-workflow-primitives/docs/specs/failed-final-validation-resolution-v1.md`
- `crates/agent-workflow-primitives/docs/specs/retained-test-first-evidence-v1.md`
- `crates/agent-workflow-primitives/docs/specs/test-first-evidence-mutation-receipt-v1.md`
- `crates/api-websocket/docs/specs/websocket-cli-contract-v1.md`
- `crates/api-websocket/docs/specs/websocket-request-schema-v1.md`
- `crates/claude-cli/docs/runbooks/usage-consumer.md`
- `crates/agy-cli/docs/specs/agy-cli.md`
- `crates/claude-cli/docs/specs/claude-cli-auth-reset-rate-limits-json-contract-v1.md`
- `crates/claude-cli/docs/specs/claude-cli-json-contract-v1.md`
- `crates/claude-cli/docs/specs/claude-cli-writer-receipt-v1.md`
- `crates/codex-cli/docs/runbooks/json-consumers.md`
- `crates/codex-cli/docs/specs/codex-cli-account-reset-rate-limits-json-contract-v1.md`
- `crates/codex-cli/docs/specs/codex-cli-account-select-json-contract-v1.md`
- `crates/codex-cli/docs/specs/codex-cli-diag-rate-limits-and-auth-json-contract-v1.md`
- `crates/codex-cli/docs/specs/execution-capsule-v1.md`
- `crates/forge-cli/docs/runbooks/pr-head-repair-loop.md`
- `crates/forge-cli/docs/runbooks/retired-coordinator-recovery.md`
- `crates/forge-cli/docs/runbooks/unavailable-review-publisher.md`
- `crates/forge-cli/docs/runbooks/webhook-migration-smoke.md`
- `crates/forge-cli/docs/specs/checks-scope-and-deadline-v1.md`
- `crates/forge-cli/docs/specs/forge-cli-spec-v1.md`
- `crates/forge-cli/docs/specs/forge-publication-admin-v1.md`
- `crates/forge-cli/docs/specs/forge-default-push-v1.md`
- `crates/forge-cli/docs/specs/forge-webhooks-v1.md`
- `crates/forge-cli/docs/specs/forge-checks-review-reads-v1.md`
- `crates/forge-cli/docs/specs/forge-github-app-permissions-v1.md`
- `crates/forge-cli/docs/specs/forge-review-state-v1.md`
- `crates/forge-cli/docs/specs/forge-run-rerun-v1.md`
- `crates/forge-cli/docs/specs/test-change-admission-v1.md`
- `crates/forge-cli/docs/specs/forge-review-publication-v1.md`
- `crates/forge-cli/docs/specs/forge-merge-v1.md`
- `crates/forge-cli/docs/specs/local-provider-contract-v1.md`
- `crates/forge-cli/docs/specs/pr-lifecycle-v1.md`
- `crates/forge-cli/docs/specs/search-completions-v1.md`
- `crates/git-cli/docs/specs/dirty-checkout-adoption-json-contract-v1.md`
- `crates/git-cli/docs/runbooks/governed-https-transport.md`
- `crates/git-cli/docs/specs/git-cli-remote-surfaces.md`
- `crates/git-cli/docs/specs/git-cli-worktree-convention.md`
- `crates/macos-agent/docs/runbooks/backend-upgrade-v1.md`
- `crates/macos-agent/docs/specs/macos-agent-journal-v2.md`
- `crates/nils-common/docs/specs/forge-identity-policy-v1.md`
- `crates/nils-common/docs/specs/markdown-helpers-contract-v1.md`
- `crates/research-cli/docs/specs/completion.md`
- `crates/research-cli/docs/specs/contract.md`
- `crates/nils-markdown/CHANGELOG.md`

## Crate Top-Level README Inventory (Keep)

All paths below are classified as `scope=crate-local`, `lifecycle=canonical`, `decision=keep`.
Rationale: every workspace member crate ships a top-level `README.md` (rendered on crates.io and
as the GitHub crate-directory landing page) and a `docs/README.md` index for crate-local docs.
These files are excluded from the canonical Crate-Local Inventory `find` pattern, so they are
tracked here.

Top-level crate READMEs (one per workspace member, 42 total):

- `crates/agent-hook/README.md`
- `crates/agent-memory/README.md`
- `crates/agent-out/README.md`
- `crates/agent-runtime/README.md`
- `crates/agent-scope-lock/README.md`
- `crates/agent-session/README.md`
- `crates/agent-workflow-primitives/README.md`
- `crates/api-gql/README.md`
- `crates/api-grpc/README.md`
- `crates/api-rest/README.md`
- `crates/api-test/README.md`
- `crates/api-testing-core/README.md`
- `crates/api-websocket/README.md`
- `crates/claude-cli/README.md`
- `crates/cli-template/README.md`
- `crates/codex-cli/README.md`
- `crates/devlog/README.md`
- `crates/docker-tools/README.md`
- `crates/forge-cli/README.md`
- `crates/fzf-cli/README.md`
- `crates/git-cli/README.md`
- `crates/git-lock/README.md`
- `crates/git-scope/README.md`
- `crates/git-summary/README.md`
- `crates/github-app-cli/README.md`
- `crates/image-processing/README.md`
- `crates/macos-agent/README.md`
- `crates/nils-build-info/README.md`
- `crates/nils-common/README.md`
- `crates/nils-evidence/README.md`
- `crates/nils-markdown/README.md`
- `crates/nils-provider-resume/README.md`
- `crates/nils-scrub/README.md`
- `crates/nils-term/README.md`
- `crates/nils-test-support/README.md`
- `crates/screen-record/README.md`
- `crates/secrets/README.md`
- `crates/semantic-commit/README.md`
- `crates/speech-test-cli/README.md`
- `crates/research-cli/README.md`
- `crates/web-evidence/README.md`
- `crates/zsh-kit/README.md`

Crate `docs/README.md` index files (one per workspace member, 42 total):

- `crates/agent-hook/docs/README.md`
- `crates/agent-memory/docs/README.md`
- `crates/agent-out/docs/README.md`
- `crates/agent-runtime/docs/README.md`
- `crates/agent-scope-lock/docs/README.md`
- `crates/agent-session/docs/README.md`
- `crates/agent-workflow-primitives/docs/README.md`
- `crates/api-gql/docs/README.md`
- `crates/api-grpc/docs/README.md`
- `crates/api-rest/docs/README.md`
- `crates/api-test/docs/README.md`
- `crates/api-testing-core/docs/README.md`
- `crates/api-websocket/docs/README.md`
- `crates/claude-cli/docs/README.md`
- `crates/cli-template/docs/README.md`
- `crates/codex-cli/docs/README.md`
- `crates/devlog/docs/README.md`
- `crates/docker-tools/docs/README.md`
- `crates/forge-cli/docs/README.md`
- `crates/fzf-cli/docs/README.md`
- `crates/git-cli/docs/README.md`
- `crates/git-lock/docs/README.md`
- `crates/git-scope/docs/README.md`
- `crates/git-summary/docs/README.md`
- `crates/github-app-cli/docs/README.md`
- `crates/image-processing/docs/README.md`
- `crates/macos-agent/docs/README.md`
- `crates/nils-build-info/docs/README.md`
- `crates/nils-common/docs/README.md`
- `crates/nils-evidence/docs/README.md`
- `crates/nils-markdown/docs/README.md`
- `crates/nils-provider-resume/docs/README.md`
- `crates/nils-scrub/docs/README.md`
- `crates/nils-term/docs/README.md`
- `crates/nils-test-support/docs/README.md`
- `crates/screen-record/docs/README.md`
- `crates/secrets/docs/README.md`
- `crates/semantic-commit/docs/README.md`
- `crates/speech-test-cli/docs/README.md`
- `crates/research-cli/docs/README.md`
- `crates/web-evidence/docs/README.md`
- `crates/zsh-kit/docs/README.md`

## Transient/Obsolete Inventory (Delete or Move)

All transient/obsolete entries previously tracked here have been removed from the working tree and
are kept off-tree by the `removed_transient_docs` allowlist in
`scripts/ci/docs-hygiene-audit.sh`. No active rows remain in this matrix.

If a new transient/obsolete artifact is added in the future, append it here with `scope`,
`lifecycle`, `decision`, `reason`, and an inbound-reference proof; update
`scripts/ci/docs-hygiene-audit.sh` to assert the file stays removed once delete is decided.
