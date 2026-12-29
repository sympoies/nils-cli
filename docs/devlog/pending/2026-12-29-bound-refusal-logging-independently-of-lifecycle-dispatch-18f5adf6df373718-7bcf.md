## 2026-12-29 - Bound refusal logging independently of lifecycle dispatch
<!-- devlog-id: 2026-12-29-bound-refusal-logging-independently-of-lifecycle-dispatch-18f5adf6df373718-7bcf -->

### Result

- Serve uses a dedicated writer with a 128-row queue for rejected lifecycle
  requests. New refusal rows may drop when the queue fills.

### Why / context

- A slow journal lock could occupy the shared blocking pool and delay
  authenticated work. Create and import retain their separate request lifetime.

### Evidence

- A locked journal blocked traffic before the fix. The archive caller suite now
  passes a burst of 256 refusals and an authenticated request with two blocking
  threads.

### Links

- <https://github.com/sympoies/nils-cli/pull/5484>
