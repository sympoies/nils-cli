## 2027-01-01 - Identify failed CLI mailbox requests to the local daemon
<!-- devlog-id: 2027-01-01-daemon-request-reasons -->

### Result

- A locally generated `remote-messaging-unavailable` now reports the failed
  step in `error.details.reason`. Valid daemon refusals retain their own
  details.

### Why / context

- A failed delivery check gave the same message for a missing endpoint,
  connection failure and invalid response.

### Evidence

- Authenticated synthetic requests cover all eleven reasons. The unchanged
  delivery assertion printed `endpoint-missing` with exit 1.

### Links

- <https://github.com/sympoies/nils-cli/issues/2517>
