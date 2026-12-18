## 2026-12-19 - agent-session reports agy not-logged-in
<!-- devlog-id: 2026-12-19-agy-not-logged-in -->

### Result

- agy ACP session/new "Authentication required" now maps to agy-not-logged-in
  instead of agy-acp-invalid-frame; other error frames stay invalid frames.

### Why / context

- agy 1.6.0 without a unified login answers session/new with a JSON-RPC error,
  which request() treated as an invalid frame.

### Evidence

- Fake-provider unit tests fail on main with agy-acp-invalid-frame and pass
  with the fix; local-fast passes.

### Links

- sympoies/nils-cli#4921

### Follow-ups

- Operations reruns the unauthenticated-agy probe on a live host after release.
