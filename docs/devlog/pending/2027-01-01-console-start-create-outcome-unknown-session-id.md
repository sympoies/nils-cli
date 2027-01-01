## 2027-01-01 - agent-session: keep session ID on Console create-outcome-unknown 502
<!-- devlog-id: 2027-01-01-console-start-create-outcome-unknown-session-id -->

### Result

- Accepted error.session_id with the same shape check as
  error.details.created_session_id only for HTTP 502 create-outcome-unknown.
  When both keys are present, both must contain the same valid ID. An explicit
  null in either field leaves the operation ambiguous.
- Persisted the recovered session ID in the operation receipt so reconciliation
  returns it without starting another session.

### Why / context

- Console edge 502 create-outcome-unknown responses report the created session
  ID in error.session_id, which agent-session previously dropped and left
  orphaned sessions unconfirmed.

### Evidence

- Added unit tests in created_with_errors and integration tests in
  board_relay::console_partial covering valid error.session_id, reconciliation,
  missing/malformed/conflicting/codeless 502s, other error codes, and existing
  details.created_session_id behavior.

### Links

- <https://github.com/sympoies/nils-cli/issues/5651>
