## 2026-11-29 - forge-cli wait-checks polls with fewer provider calls
<!-- devlog-id: 2026-11-29-forge-cli-wait-checks-polls-with-fewer-provider-calls-18ec4a85c95b43c6-fec5f -->

### Result

- pr wait-checks keeps the required-check set from its first complete read,
  skips the queued-run lookup and head re-read on undecided polls, confirms
  every verdict with a complete read, and spaces unchanged polls out from the
  interval up to two minutes.

### Why / context

- A waiting PR cost seven gh starts per poll on a shared account that hits
  provider rate limits.

### Evidence

- cargo test -p nils-forge-cli; counting gh shim: 7 to 3 starts per steady poll

### Links

- sympoies/nils-cli#4213
