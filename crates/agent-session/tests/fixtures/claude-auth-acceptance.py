#!/usr/bin/env python3
"""Entry point for the disposable Claude account fixture."""

import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import claude_auth_sandbox as sandbox

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "Run setup in the offline guest. Enter probe, exercise idle|busy|draft|release, "
        "or cleanup on stdin. EOF also cleans up. One exercise per setup. "
        "Exit 0 for success, 2 for unavailable prerequisites, other nonzero for failure."
    ))
    parser.add_argument("operation", choices=["setup"])
    parser.add_argument("--consumer", type=Path, help="installed offline quarantine observer")
    args = parser.parse_args()
    try:
        sys.exit(sandbox.setup(args.consumer))
    except OSError:
        print("UNRUN sandbox-unavailable")
        sys.exit(2)
