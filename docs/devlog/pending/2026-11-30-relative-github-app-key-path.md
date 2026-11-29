## 2026-11-30 - forge identity: relative GitHub App key paths
<!-- devlog-id: 2026-11-30-relative-github-app-key-path -->

### Result

- A github_app credential's private_key_file may be relative to the directory
  containing the identity policy file; absolute paths are unchanged.
- No ~ or environment expansion; a path with a .. component is refused with
  identity_policy_invalid; the existing key-file checks apply to the resolved
  path.

### Why / context

- One deployed policy can serve hosts whose home directories differ.

### Evidence

- nils-common github_app integration tests and a forge-cli fake-provider
  end-to-end test cover relative acceptance, .. refusal, symlink and
  group-readable refusal.

### Links

- Issue #4258
