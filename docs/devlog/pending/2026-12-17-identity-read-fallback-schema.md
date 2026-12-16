## 2026-12-17 - Identity policy read_fallback schema
<!-- devlog-id: 2026-12-17-identity-read-fallback-schema -->

### Result

- Identity policy principals accept an optional `read_fallback = "<principal-id>"`.
  Validation refuses a self reference, an unknown principal, a chain, and a
  fallback that can only use credentials the primary already uses.
- `Policy::resolve_read_fallback` and `LoadedPolicy::authorize_read_fallback`
  resolve and authorize the one read-only fallback selection. No forge-cli
  behaviour changes in this step.


### Why / context

- First of four steps for #4826: when the provider rate-limits a read, retry once
  as a distinct configured principal. The mapping comes only from policy; no
  mapping ships with the tool.


### Evidence

- `forge_identity_read_fallback` integration tests in nils-common cover
  validation, resolution, the same-credential skip, the audit record and that a
  write selection never reaches the fallback.

