## 2026-12-16 - agent-session: deliver agy prompts on the keyed receipt route
<!-- devlog-id: 2026-12-16-agent-session-agy-keyed-receipt-route -->

### Result

- prompt/v2 admits agy through the guarded bridge send with the same claim, key
  and incarnation fence, writes nothing to the pane, and keeps the agy
  text-size limit. An unknown agy receipt upgrades to submitted with
  delivery_proof transcript_match when exactly one new whole user turn with the
  claimed text appears after the durable-claim baseline; anything else stays
  unknown. The unkeyed structured route still refuses agy.

### Why / context

- agy sessions could not be reached through the keyed prompt receipt route, and
  an unconfirmed agy delivery stayed unknown forever. ACP session/prompt
  carries no client message id.

### Evidence

- TODO
