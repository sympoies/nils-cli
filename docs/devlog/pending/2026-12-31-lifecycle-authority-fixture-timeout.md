## 2026-12-31 - Isolate lifecycle authority tests from interpreter startup time
<!-- devlog-id: 2026-12-31-lifecycle-authority-fixture-timeout -->

### Result

- Ordinary authority fixtures rely on the CI test limit. The slow command still
  has a 250 ms deadline and must return authority-timeout.

### Why / context

- The shared two-second fixture deadline could replace a specific refusal or
  valid answer before Python processed the request. Production uses a separate
  configured deadline.

### Evidence

- With two macOS workers and a temporary 2.1 s pause before imports, nine of
  thirteen tests failed before the change. All 39 executions passed across
  three runs after it, without retries.

### Links

- <https://github.com/sympoies/nils-cli/issues/5430>
