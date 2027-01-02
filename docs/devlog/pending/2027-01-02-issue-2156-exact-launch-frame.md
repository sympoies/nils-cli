## 2027-01-02 - Match the exact first launch notice frame
<!-- devlog-id: 2027-01-02-issue-2156-exact-launch-frame -->

### Result

- Launch history checks the same Claude paste bytes during discovery and
  projection. Codex refuses a partial or reconstructed input.

### Why / context

- Claude can add one trailing newline inside a paste envelope. A general
  history projection can hide an image or join separate text parts, so it
  cannot prove an exact startup submission.

### Evidence

- Synthetic tests reproduced a missed Claude notice and a false Codex match on
  the same baseline. The direct start fixture confirmed both providers already
  stage encoded notice bytes.

### Links

- <https://github.com/sympoies/nils-cli/issues/2156>
