## 2026-12-27 - Authorize partial release reruns at publication
<!-- devlog-id: 2026-12-27-release-rerun-authorization -->

### Result

- Each release publisher checks the current attempt before writing, including
  the reusable devlog fold before it mints a bot token.

### Why / context

- A partial rerun can reuse a successful authorization job from a different
  triggering identity.

### Evidence

- The release workflow contract failed on the previous workflow and passed with
  the per-job checks. The validator accepted the first tag push and trusted
  rerun and identified the refused rerun actor.

### Links

- <https://github.com/sympoies/nils-cli/issues/5142>
