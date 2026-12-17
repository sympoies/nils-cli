## 2026-12-17 - remote-cli: exec and shell --via crew run ssh on a verified crew route
<!-- devlog-id: 2026-12-17-remote-cli-crew-exec -->

### Result

- remote-cli exec and shell accept an opt-in --via crew: the host is resolved
  through the crew ssh service, its host key is scanned with ssh-keyscan and
  matched against crew's SHA256 fingerprint, and ssh runs with -F on a private
  config and a one-key known_hosts. The default ssh arguments are unchanged.
- Every unverifiable state (service failure, config that does not already set
  BatchMode, StrictHostKeyChecking, UpdateHostKeys and ConnectTimeout, scan
  failure, fingerprint mismatch) refuses before ssh starts, with no fallback to
  the user ssh config.

### Why / context

- Crew's config owns the safety directives and OpenSSH keeps the first value it
  sees, so the wrapper cannot override them and instead requires them. The
  effective HostName, Port and HostKeyAlias come from the same first-value
  rule. Crew sends a fingerprint, not a key, so the wrapper has to obtain the
  key itself.
- ssh-keyscan can exit non-zero while still printing a valid key (a key type
  the host lacks fails), so the exit status is ignored and the fingerprint
  decides. With HostKeyAlias set, OpenSSH looks the key up under the plain
  alias even on a non-default port, not as [alias]:port.

### Evidence

- Tier A tests first: crew_exec fails 9 of 10 before the change (--via
  unknown). It covers the exact ssh argv with no -o, the verbatim-then-wrapper
  config, one trusted key, 0700/0600 modes, stderr redaction, cleanup after a
  deadline and after SIGTERM, SIGINT and SIGHUP, and ssh never starting on each
  refusal.
- A loopback run against real OpenSSH (ssh-keyscan, ssh -F and an unprivileged
  sshd) ran a command with the matching fingerprint and refused a wrong one
  with crew-host-key-mismatch.

### Links

- <https://github.com/sympoies/nils-cli/issues/4466>

### Follow-ups

- The pilot on one macOS and one Linux host, with a rollback drill, stays open
  on the issue. The agent-only ssh wrapper that routes raw ssh to these entries
  is a separate slice.
