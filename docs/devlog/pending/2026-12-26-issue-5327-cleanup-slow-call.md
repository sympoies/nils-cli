## 2026-12-26 - One slow tmux call no longer leaves a refused prompt in the composer
<!-- devlog-id: 2026-12-26-issue-5327-cleanup-slow-call -->

### Result

- After a refused Claude send, the cleanup starts its text proof again when a
  tmux call times out before the delete key. It stops when its budget ends. The
  delete key is still sent at most once, and only after the cursor position is
  proved if an earlier attempt moved it.
- The round-trip measurement that sizes the cleanup budget is taken a second
  time when the first one fails.

### Why / context

- The cleanup ended at its first failed call. Each call has a one-second limit,
  so one slow call left the pasted text behind while most of the budget was
  unused. A merge queue job lost a run to this.

### Evidence

- With exactly one cleanup call slowed past its limit, the draft stayed for
  each of the first seven calls. The same latency without a slow call removed
  it.

### Links

- <https://github.com/sympoies/nils-cli/issues/5327>
