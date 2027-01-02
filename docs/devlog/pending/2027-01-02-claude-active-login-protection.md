## 2027-01-02 - Protect Claude file and Keychain logins before access-only projection
<!-- devlog-id: 2027-01-02-claude-active-login-protection -->

### Result

- Use, save, current-profile refresh and single-profile pull archive an unsaved
  file or active Keychain login before replacing it.

### Why / context

- A profile can cover the file while the Keychain holds another login. Only the
  actual exchange input establishes refresh order when tokens differ.

### Evidence

- Synthetic credentials and stub commands reproduced each loss and exercised
  archive refusal, concurrent writes, interruption and recovery isolation.

### Links

- Refs #4638
