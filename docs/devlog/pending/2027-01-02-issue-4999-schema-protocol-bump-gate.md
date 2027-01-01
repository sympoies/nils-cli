## 2027-01-02 - Release gate for lineage, protocol and wire-schema bumps
<!-- devlog-id: 2027-01-02-issue-4999-schema-protocol-bump-gate -->

### Result

- Added a Schema/protocol bump gate to docs/runbooks/delivery-and-releases.md:
  a release that bumps a lineage, protocol or wire-schema version must record a
  migration plan, a cross-version plan (adjacent-version wire compatibility
  window or an explicit fleet cut-over) and a live-session guard before the
  release is cut; the release-owner checklist now links the gate before opening
  the version-bump PR.

### Why / context

- The v1.47.11 lineage v2 rollout shipped without a cross-version plan:
  host-by-host upgrading broke cross-host dispatch with lineage-invalid, and
  the migrate step stopped running sessions' broker heartbeats (#4996, #4997).
  The gate makes migration, mixed-version and live-session safety a required
  part of the release flow.

### Evidence

- bash scripts/ci/nils-cli-checks-entrypoint.sh --docs-only passed in the
  delivery worktree (docs placement, docs hygiene, own-compat, markdown lint,
  CLI output contract, fixture lint, public boundary and docs-prose audits all
  PASS).

### Links

- <https://github.com/sympoies/nils-cli/issues/4999>
