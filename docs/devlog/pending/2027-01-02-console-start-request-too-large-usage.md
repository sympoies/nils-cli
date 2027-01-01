## 2027-01-02 - Map console start request-too-large to a usage error
<!-- devlog-id: 2027-01-02-console-start-request-too-large-usage -->

### Result

- agent-session start --via-console now exits 64 when the edge refuses an
  oversize coordination create or resume body with request-too-large, keeping
  the edge byte-limit message when it has a safe shape and falling back to
  generic request-size wording otherwise; the session-coordination v1 spec
  lists the code in the usage class.

### Why / context

- The edge answers HTTP 413 with error code request-too-large and carries the
  byte limit only in the message text. The forwarded mapping had no entry, so
  the refusal fell to the runtime arm: exit 1 with a generic failure message
  that did not tell the user size was the cause. The fallback text names the
  cause without inventing a limit, and the safe-shape filter is unchanged.

### Evidence

- cargo nextest run -p nils-agent-session --lib coordination::console_start: 13
  passed, including the red-first table test for the limit, missing, and
  control-character messages

### Links

- <https://github.com/sympoies/nils-cli/issues/4898>
