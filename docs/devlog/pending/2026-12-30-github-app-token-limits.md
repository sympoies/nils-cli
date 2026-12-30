## 2026-12-30 - Verify installation token limits before output
<!-- devlog-id: 2026-12-30-github-app-token-limits -->

### Result

- The token command can restrict repositories and permissions independently. It
  checks each requested limit before returning a token or metadata.

### Why / context

- An installation token can cover every repository and permission granted to
  the app. A successful HTTP response alone does not establish narrower access.
  Only an additional metadata read grant is accepted.

### Evidence

- Loopback CLI tests cover request bodies, missing and wider grants, output
  redaction and the empty POST when no limits are supplied.

### Links

- <https://github.com/sympoies/nils-cli/issues/5428>
- <https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app>
