## 2026-12-26 - Wait for the automatic retitle provider to start
<!-- devlog-id: 2026-12-26-automatic-retitle-provider-barrier -->

### Result

- Use the same 60 s hang guard for the three provider start markers as for the
  retitle operation. Each wait still ends as soon as its marker exists.

### Why / context

- The wait starts before the request runs. An accepted request can take longer
  than two seconds to reach the provider.

### Evidence

- In four of twelve isolated Linux runs, the first marker appeared after the
  original wait failed, between 2.09 s and 3.64 s.

### Links

- <https://github.com/sympoies/nils-cli/issues/4949>
