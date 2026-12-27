## 2026-12-27 - Keep the shared compiler cache outside the starting session
<!-- devlog-id: 2026-12-27-shared-cache-session-boundary -->

### Result

- Warm-up starts a cold server with an allowlisted environment. On Linux with a
  user manager it uses a separate service.

### Why / context

- Clearing markers alone leaves the daemon inside the session scope. A running
  server must be reused without disrupting other builds.

### Evidence

- An isolated session built through the gate and closed normally. The same
  socket peer answered afterward.

### Links

- Refs #5273
