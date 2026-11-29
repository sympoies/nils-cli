## 2026-11-29 - Share actor checks and rate-limit readings across forge-cli processes
<!-- devlog-id: 2026-11-29-share-actor-checks-and-rate-limit-readings-across-forge-cli-processes-18ec691e48e1fad0-bbd6 -->

### Result

- Managed forge-cli calls of one principal reuse a recent actor verification
  and a healthy GraphQL rate-limit reading across processes through an
  owner-only on-disk cache, instead of repeating gh api user and gh api
  rate_limit in every process.

### Why / context

- Short-lived background processes doubled the provider quota cost of their
  real reads.

### Evidence

- Cross-process tests with a counting gh shim: ten sequential invocations make
  one api user and one rate_limit call instead of ten each; credential,
  principal and rejection changes verify again; cache files are 0600 in a 0700
  directory and hold no credential.

### Links

- <https://github.com/sympoies/nils-cli/issues/4236>
