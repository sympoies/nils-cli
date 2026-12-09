## 2026-12-09 - remote-cli crew resolve: crew client, validation, read-only route lookup
<!-- devlog-id: 2026-12-09-issue-4466-remote-cli-crew-resolve -->

### Result

- remote-cli gains a read-only `crew resolve <target>` subcommand: a blocking
  HTTPS client for the crew ssh service (bearer token from a token file,
  redirects off, bounded timeouts), response parsing isolated in crew/wire.rs,
  and a fail-closed allowlist validator for crew-served ssh config. No ssh is
  started; exec and shell are unchanged.
- The keyscan-and-compare host-key verification moves to the next slice;
  resolve only checks that host_key is a SHA256 fingerprint.

### Why / context

- Issue #4466 routes agent ssh through crew; the first slice lands the client
  and trust-boundary validation on their own so the later transport slice only
  composes ssh -F from an already validated route.
- Operator-owned environment (URL, from selector, token file) fixes the
  selector and credentials; the caller can only name a target, and every
  failure is a fixed error code with no URL, token, body or config text.

### Evidence

- cargo test -p nils-remote-cli: 14 loopback-stub integration tests and 13 unit
  tests pass; existing exec/shell tests unchanged.

### Links

- sympoies/nils-cli#4466
