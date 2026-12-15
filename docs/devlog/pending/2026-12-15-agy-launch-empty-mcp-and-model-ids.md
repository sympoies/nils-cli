## 2026-12-15 - Admit the empty default mcp_config.json and models-listed model ids in the restricted agy launch
<!-- devlog-id: 2026-12-15-agy-launch-empty-mcp-and-model-ids -->

### Result

- The restricted agy launch admits the empty default mcp_config.json that agy
  1.5.30 writes on every run, so restricted launches can run repeatedly on the
  same home instead of being refused agy-restricted-config-unverified after the
  first run
- The restricted agy launch admits a configured model id when the launch host
  agy models listing carries it, the session accepts the set without a JSON-RPC
  error, and the echoed currentValue is the id or its advertised family; model
  ids stay configuration, never hard-coded

### Why / context

- agy 1.5.30 writes an empty default mcp_config.json on every run, and the
  config verifier refused any mcp_config.json, so every restricted launch after
  the first was refused (#4756)
- The model gate compared the configured id against the ACP session model
  families, but agy models lists concrete ids and the session echoes the family
  for a concrete id, so listed neon model ids were refused agy-model-unverified
  (#4757)

### Evidence

- Tier-A test-first evidence: five failing-test records bound via
  test-first-evidence before the production change
- Targeted runs green: agent-session agy library tests 56/56 and agy_launch
  integration tests 26/26, including the new model-gate and empty-mcp_config
  cases; file-size ratchet clear

### Links

- Fixes #4756
- Fixes #4757
