## 2026-12-07 - agy ACP capability inventory record
<!-- devlog-id: 2026-12-07-issue-4391-agy-capability-inventory -->

### Result

- Committed the sanitized agy 1.5.22 ACP capability inventory as
  crates/agent-session/docs/specs/agy-capability-inventory.md, ten observed
  rows with supported, not supported, and unknown verdicts plus a gate
  summary against the design's five capability gates, and linked it from the
  provider design capability inventory gates section.

### Why / context

- Issue #4391 acceptance requires a sanitized per-row record committed under
  the crate docs; the observations existed only as an issue comment, and
  implementation slices cite the rows they depend on.

### Evidence

- bash scripts/ci/nils-cli-checks-entrypoint.sh --docs-only

### Links

- <https://github.com/sympoies/nils-cli/issues/4391>
