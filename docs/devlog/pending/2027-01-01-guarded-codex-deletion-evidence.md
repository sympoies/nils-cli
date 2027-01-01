## 2027-01-01 - Publish private Codex evidence after guarded deletion
<!-- devlog-id: 2027-01-01-guarded-codex-deletion-evidence -->

### Result

- Guarded deletion stages verified stop evidence and publishes it after broker
  revocation and the session directory rename. Deleted-source resume remains
  closed.

### Why / context

- Idle teardown can discard earlier process boundaries. Keeping those
  boundaries with the launch identity makes a storage failure retryable with
  the stopped guard.

### Evidence

- Synthetic CLI and unit tests verified stopped retry, interruption on both
  sides of rename, failed publication, same-conversation replacement and lost
  responses.

### Links

- <https://github.com/sympoies/nils-cli/issues/5315>
