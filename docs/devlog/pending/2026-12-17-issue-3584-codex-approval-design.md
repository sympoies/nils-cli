## 2026-12-17 - Record the Codex approval answer design
<!-- devlog-id: 2026-12-17-issue-3584-codex-approval-design -->

### Result

- Added the Codex approval answer design note for #3584: a single-answerer
  model where the per-session proxy holds one answer slot per approval
  occurrence, the narrow exception it requires to the metadata-only proxy
  contract, the operator-only authorization and content-free audit record, the
  named failure modes, and a probe-gated adoption recommendation for the
  allow/deny slice of the three requestApproval methods. Design only; the
  maintainer decides adoption.

### Why / context

- Codex approvals could only be answered with blind keystrokes; answering via
  the app-server makes the proxy an answerer, which conflicts with the
  metadata-only principle unless the contract is explicitly narrowed. The
  design reuses the implemented Claude permission answer contract patterns:
  operator auth, strict bodies, honest receipts, a version fence, and no
  automatic approval policy.

### Evidence

- Design only; docs-only local checks (checks entrypoint --docs-only) passed on
  the design branch.

### Links

- <https://github.com/sympoies/nils-cli/issues/3584>
