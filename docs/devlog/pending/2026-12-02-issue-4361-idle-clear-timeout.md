## 2026-12-02 - Preserve idle clear timeout diagnostics
<!-- devlog-id: 2026-12-02-issue-4361-idle-clear-timeout -->

### Result

- Idle clear timeouts include the last refusal, explain absent state, and
  identify a timed-out Claude status probe.

### Why / context

- The idle guard invokes the external provider status command; its transcript
  cost and behavior on a large real transcript remain unmeasured. Open tool
  calls can separately keep an apparently idle session from clearing.

### Evidence

- Busy and sleeping fake-provider fixtures reproduced the missing diagnostics
  and the distinction between the wait deadline and a full probe timeout.

### Links

- <https://github.com/sympoies/nils-cli/issues/4361>
