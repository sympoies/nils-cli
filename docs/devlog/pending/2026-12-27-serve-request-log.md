## 2026-12-27 - Trace serve requests without logging client data
<!-- devlog-id: 2026-12-27-serve-request-log -->

### Result

- Serve writes method, matched route, status, body bytes and elapsed
  milliseconds to stderr. Event streams and upgraded sockets keep the request
  open until close.

### Why / context

- The merged router sees refusals and missing routes. A bounded queue and a
  dedicated writer keep a slow stderr reader off the request path.

### Evidence

- Four daemon tests first failed on absent request lines and then passed,
  including full stderr redaction and the existing prompt error line.

### Links

- Refs #5350
