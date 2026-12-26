## 2026-12-26 - Keep live tmux probes on a private server
<!-- devlog-id: 2026-12-26-isolate-tmux-probes -->

### Result

- The agent-session probe starts a foreground tmux child on a fresh private
  socket and reaps only that child. The native notice worker pins its clients
  and cleanup to one fixture socket.

### Why / context

- An inherited TMUX setting can override TMUX_TMPDIR and direct an implicit
  cleanup command to the caller’s server.

### Evidence

- The two-server regression preserved the original PID and both sessions. Live
  probes also rejected foreign and replaced sockets and cleaned up on failure.

### Links

- Refs #5192
