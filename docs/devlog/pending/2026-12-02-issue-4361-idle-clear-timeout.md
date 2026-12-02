## 2026-12-02 - Preserve idle clear timeout diagnostics
<!-- devlog-id: 2026-12-02-issue-4361-idle-clear-timeout -->

### Result

- Idle clear timeouts include the last refusal, explain absent state, and
  identify a timed-out Claude status probe.

### Why / context

- The current stopped-turn proof path clears a session with a large synthetic
  transcript and fake provider. The external provider status command remains
  an unmeasured boundary.

### Evidence

- The 1 GiB synthetic fixture passed against the baseline; busy and sleeping
  provider fixtures reproduced the missing diagnostics.

### Links

- <https://github.com/sympoies/nils-cli/issues/4361>
