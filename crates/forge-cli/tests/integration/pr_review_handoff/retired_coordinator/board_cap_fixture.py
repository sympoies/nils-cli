#!/usr/bin/env python3
"""Project an oversized session board through the existing CLI filters."""
import argparse
import json
import os
from pathlib import Path
import sys

parser = argparse.ArgumentParser()
parser.add_argument("command", choices=["board"])
parser.add_argument("--state", choices=["all", "live"], required=True)
parser.add_argument("--format", choices=["json"], required=True)
parser.add_argument("--machine")
args = parser.parse_args()
root = Path(__file__).parent
scenario = os.environ["BOARD_SCENARIO"]
log_path = root / "board-reads"
previous = log_path.read_text().splitlines() if log_path.exists() else []
with log_path.open("a") as log:
    log.write(f"{args.state} {args.machine or '*'}\n")
proof = previous.count("all *") + (args.state == "all" and args.machine is None)
if scenario == "failed-machine" and args.machine is not None:
    sys.exit(1)
if scenario == "failed-second-proof" and proof == 2 and args.machine is not None:
    sys.exit(1)

response = json.loads((root / "fixture-board.json").read_text())
response["data"]["mode"] = "relay"
board = response["data"]["board"]
coordinator = board["records"][0]
absent = scenario in (
    "absent", "aged-out-then-live", "disappeared", "source-offline",
    "retained-only", "stale-source-observation",
)
count = 1025 if absent or scenario in ("capped-machine", "capped-live") else 1024
records = [
    {
        "session_id": f"00000000-0000-4000-8000-{i:012x}",
        "machine": "source" if scenario == "capped-machine" or i % 2 == 0 else "other",
        "state": "live" if scenario == "capped-live" else "closed",
        "closed_at": board["generated_at"],
    }
    for i in range(count)
]
if not absent:
    records.append(coordinator)
if scenario == "source-offline":
    board["machines"][0]["available"] = False
    board["machines"][0]["last_seen_at"] = None
if scenario == "stale-source-observation" and args.machine == "source":
    board["machines"][0]["last_seen_at"] = "2020-01-01T00:00:00Z"
if scenario in ("retained-only", "retained-mixed") and args.state == "all" and not args.machine:
    retained = dict(coordinator)
    if scenario == "retained-mixed":
        retained["close_reason"] = "vanished"
    board["extensions"] = ["review_handoff_retention.v1"]
    board["retained_for_review"] = [retained]
if scenario in (
    "live-coordinator", "live-namesake", "running-namesake", "closed-namesake", "offline-namesake"
):
    namesake = dict(coordinator)
    if scenario != "live-coordinator":
        namesake["machine"] = "offline" if scenario == "offline-namesake" else "other"
    else:
        records.remove(coordinator)
    if scenario in ("live-coordinator", "live-namesake"):
        namesake.update(state="live", runtime_status="running")
    elif scenario == "running-namesake":
        namesake["runtime_status"] = "running"
    records.insert(0, namesake)
if scenario == "disappeared" and args.state == "all" and args.machine is None:
    records.insert(0, dict(coordinator, state="stopped", runtime_status="stopped"))
if scenario == "initially-live" and args.state == "all" and args.machine is None:
    records.insert(0, dict(coordinator, state="live", runtime_status="running"))
if args.state == "live":
    if scenario in ("live-at-final-read", "aged-out-then-live") or (
        scenario == "live-at-append" and proof == 2
    ):
        machine = "source" if scenario == "live-at-final-read" else "other"
        records.insert(0, dict(coordinator, machine=machine, state="live", runtime_status="running"))
    records = [row for row in records if row["state"] == "live"]
if args.machine:
    if scenario == "ignored-machine":
        # An untruncated response still cannot stand in for a machine partition.
        records = records[:2]
    else:
        records = [row for row in records if row["machine"] == args.machine]
if (scenario == "changed-machines" and args.machine) or (
    scenario == "changed-live-machines" and args.state == "live"
):
    board["machines"].pop()
if scenario == "changed-availability" and args.machine:
    board["machines"][-1]["available"] = True
if (scenario == "stale-machine" and args.machine) or (
    scenario == "stale-live" and args.state == "live"
):
    board["generated_at"] = "2020-01-01T00:00:00Z"
board["truncated"] = len(records) > 1024
board["records"] = records[:1024]
print(json.dumps(response))
