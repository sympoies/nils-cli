## 2026-12-23 - Prove a prompt unsent for every refusal before its first Enter
<!-- devlog-id: 2026-12-23-unsent-proof-earlier-refusal-5129 -->

### Result

- A guarded send of one prompt and Enter reports `not_sent: true` when any check
  refuses after the paste and before the first Enter, and the cleanup then
  deletes the pasted text. Before, only the last check for Enter and structured
  prompts reported it.
- The proof is unchanged. Without `paste_removed: true`, the reply stays as it
  was.
- When the cleanup finds the composer already empty, the claim now reads back as
  `unknown`. Before, it read back as `not_submitted` after such a refusal.

### Why / context

- With `--require-idle`, the idle check sees a waiting provider hook before the
  last check for Enter does. The prompt was pasted, removed and never submitted,
  but the reply did not say so, and the caller could not deliver it again.
- A terminal Enter before that check leaves an empty composer. The cleanup then
  deletes nothing, so the reply has no `not_sent` and the outcome is unknown.

### Evidence

- Without the change, the `--require-idle` test failed because `not_sent` was
  missing, and the test for a terminal Enter failed because the claim read back
  as `not_submitted`.

### Links

- <https://github.com/sympoies/nils-cli/issues/5129>
- <https://github.com/sympoies/nils-cli/pull/5130>
