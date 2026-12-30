#!/usr/bin/env bash
# Run the cargo-deny security-advisory and duplicate-version checks.
#
# The default is the full local, validation and release gate. CI sets
# CARGO_DENY_MODE=warn only after proving dependency files are unchanged.
# --report FILE exports confirmed advisories for the scheduled issue workflow.
# Every mode rejects bans, tool errors and incomplete results.
#
# Requires the `cargo-deny` binary (`cargo install cargo-deny --locked`, or
# `brew install cargo-deny`).
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

if ! command -v cargo-deny >/dev/null 2>&1; then
  echo "error: cargo-deny is not installed (cargo install cargo-deny --locked)" >&2
  exit 127
fi

# On fresh runners rustup installs the pinned toolchain on first use. Keep
# those messages out of cargo-deny's machine-readable stderr stream.
cargo --version
exec python3 scripts/ci/cargo-deny-audit.py "$@"
