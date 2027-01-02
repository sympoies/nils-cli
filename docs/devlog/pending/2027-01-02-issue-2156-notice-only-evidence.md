## 2027-01-02 - Preserve launch notice presentation across submission tracking
<!-- devlog-id: 2027-01-02-issue-2156-notice-only-evidence -->

### Result

- History uses pinned notice evidence for display without inferring successful
  submission. Codex can pin a pending notice before resume advances the launch
  generation.

### Why / context

- The notice writer recorded launch intent before delivery. Requiring
  submission fields on every notice hid existing bindings and blocked late
  conversation capture.

### Evidence

- Synthetic fixtures reproduced a Claude notice shown as user input and a Codex
  resume rejected with launch-notice-invalid. The submitted resume control
  passed.

### Links

- <https://github.com/sympoies/nils-cli/pull/5769>
