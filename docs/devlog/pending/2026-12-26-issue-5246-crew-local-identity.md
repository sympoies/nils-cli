## 2026-12-26 - remote-cli crew route takes its key from the local ssh configuration
<!-- devlog-id: 2026-12-26-issue-5246-crew-local-identity -->

### Result

- `exec --via crew` and `shell --via crew` read `IdentityFile` and
  `IdentitiesOnly` for the alias from `ssh -G` and add them to the private
  config. Unusable or unreadable settings are refused as `crew-local-identity`
  before the key scan and the ssh login. A crew config that sets either
  directive is refused.

### Why / context

- The private `-F` config hides the user ssh configuration, and crew never
  sends key paths, so a client without an ssh-agent had no key to offer.
  OpenSSH logs a missing key at INFO level once `IdentityFile` is set in a
  config, with `~/` expanded from the passwd entry and non-ASCII bytes in octal
  outside a UTF-8 locale. Captured stderr is therefore redacted in all of these
  forms.

### Evidence

- Before the change the new refusal, composition and redaction tests failed on
  their assertions; after it `cargo test --locked -p nils-remote-cli` passed.
- OpenSSH 10.5p1 `ssh -F <composed config> -G` read back every copied value
  literally, including a path with a space. No login to a real host was run.

### Links

- <https://github.com/sympoies/nils-cli/issues/5246>
