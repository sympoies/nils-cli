## 2027-01-02 - Verify the per-account Keychain item in Claude writer receipts
<!-- devlog-id: 2027-01-02-claude-writer-keychain -->

### Result

- An explicit v2 snapshot request records the outcome for the exact config
  directory. Required writes need a matching readback before completion.

### Why / context

- A successful write can leave a stale or missing item. The v1 key set is
  exact, so existing callers receive the same bytes and perform no extra read.

### Evidence

- Synthetic CLI tests cover directory selection, failed and interrupted
  readback, redaction, file rechecks and v1 mode results.

### Links

- <https://github.com/sympoies/nils-cli/issues/5319>
