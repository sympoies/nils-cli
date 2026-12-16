## 2026-12-16 - agent-session: deliver agy prompts on the keyed receipt route
<!-- devlog-id: 2026-12-16-agent-session-agy-keyed-receipt-route -->

### Result

- prompt/v2 admits agy through the guarded bridge send with the same claim, key
  and incarnation fence, writes nothing to the pane, and keeps the agy
  text-size limit. An unknown agy receipt upgrades to submitted with
  delivery_proof transcript_match when exactly one new whole user turn with the
  claimed text appears after the durable-claim baseline; anything else stays
  unknown. A request without a request_id, an idle-ready boundary and slash
  commands are refused on agy before the bridge.
- Limits: the text-plus-baseline match cannot tell our send from another
  sender's identical text, so identical text delivered once by someone else, or
  a retry with a new request_id after an unknown attempt, also upgrades to
  submitted. Prompts that the transcript projection trims or truncates never
  match and stay unknown.

### Why / context

- agy sessions could not be reached through the keyed prompt receipt route, and
  an unconfirmed agy delivery stayed unknown forever. ACP session/prompt
  carries no client message id.

### Evidence

- Red at base: 4 of 5 new agy_receipts tests failed (unknown outcome instead of
  submitted/refused); a later test showed an unkeyed prompt/v2 delivering to
  agy until it was restricted to keyed attempts.
- agy_receipts covers bridge ack with zero tmux writes, Busy refused, oversize
  and stale incarnation refused before dispatch, the history upgrade with
  partial, baseline and ambiguous turns, and unkeyed, command and slash
  requests refused with no bridge prompt.
- scripts/ci/nils-cli-checks-entrypoint.sh --local-fast passed.
