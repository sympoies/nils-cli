## 2027-01-01 - Contain relative GitHub App key paths
<!-- devlog-id: 2027-01-01-issue-4273-app-key-directories -->

### Result

- Policy validation now refuses an empty or `.` value for `private_key_file`
  and names the credential.
- A policy with a relative key directory that links outside the policy
  directory is now refused for that credential at selection and signing. Other
  principals can still use the policy.

### Why / context

- Checking for `..` alone missed directory symlinks. Opening the key relative
  to a pinned directory prevents a later symlink swap from redirecting the
  read.

### Evidence

- The escape, empty and dot cases failed on main and passed after the fix. A
  fake provider also replaced the directory between selection and signing.

### Links

- <https://github.com/sympoies/nils-cli/issues/4273>
