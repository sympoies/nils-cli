## 2026-12-26 - Separate first script launches from timed agent-session observations
<!-- devlog-id: 2026-12-26-agent-session-fixture-first-launch -->

### Result

- Warm the completed test scripts before starting bounded checks. Make the
  Claude queue change on Enter and drain it between hand-offs without reading a
  Python clock.
- Give the two initial-prompt fixtures that confirm a clear time to publish
  idle, confirm the provider identity and observe the wake fence opening.
  The refusal and timeout cases keep their short deadlines.

### Why / context

- The prompt fixture has two executables. A slow first start of the identity
  wrapper hides the pane identity. The same delay in the delegated transport
  hides the composer instead.

### Evidence

- On Linux, a 1.05 s delay on the first launch reproduced the original twelve
  failures in controlled runs. Twenty real status probes on a private socket
  took under 14 ms each. These measurements do not identify what delayed the CI
  job.
- Three independent delays reproduced an idle timeout, a missing confirmed
  identity and an observer that stopped before the wake fence opened.

### Links

- <https://github.com/sympoies/nils-cli/issues/5184#issuecomment-8081890333>
- <https://github.com/sympoies/nils-cli/issues/4949>
- <https://github.com/sympoies/nils-cli/issues/4852>
