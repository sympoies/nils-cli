## 2026-11-29 - Serve forge principals with a GitHub App installation token
<!-- devlog-id: 2026-11-29-github-app-installation-credential -->

### Result

- forge identity policy gains a read-only github_app credential: nils-cli
  mints, caches and refreshes the App installation token and hands it to the gh
  and HTTPS Git backends by environment.

### Why / context

- Background polling shared a personal account's API quota with interactive and
  release work; an App installation has its own quota and read-only scope.

### Evidence

- Fake-provider tests cover JWT claims and signature, the exchange request,
  cache reuse, refresh and 401 re-mint, validation and operation refusals, and
  redaction; a forge-cli pr view and pr checks run uses the minted token end to
  end.

### Links

- <https://github.com/sympoies/nils-cli/issues/4226>
