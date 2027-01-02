## 2027-01-02 - Verify GitLab actors with a host-bound session
<!-- devlog-id: 2027-01-02-gitlab-session-actor -->

### Result

- GitLab commits and SSH-shaped remotes read one stored session credential.
  HTTPS verifies the trusted helper credential used for transport.

### Why / context

- A GitHub credential reference does not establish a GitLab identity. A
  no-redirect HTTPS request binds the username check to the configured host
  even when the provider CLI would follow redirects.

### Evidence

- Before implementation the GitLab fixture rejected glab_session as unsupported
  and attempted an environment lookup for a GitHub credential.

### Links

- Refs #4902
