#!/usr/bin/env python3
"""Detect executables replaced in a cargo target directory during a gate run.

Lanes that share one `CARGO_TARGET_DIR` can overwrite the binaries a running
gate is testing, so a product test fails against code from another worktree
(sympoies/nils-cli#2697). `snapshot` records the executables a gate built;
`verify` fails with a "shared target replaced" error when any was rewritten or
removed since.

A `CARGO_TARGET_DIR` equal to the recorded build directory of the current
managed worktree belongs to that worktree alone (sympoies/nils-cli#4354): a
rewrite there is an in-gate relink (a build script rerun between snapshot and
verify), so `verify --worktree-build-dir <dir>` reports the rewritten paths and
the gate step (`--step`) as a warning, refreshes its baseline, and lets the run
continue.
"""
import argparse
import json
import os
from pathlib import Path
import stat
import sys

PROFILE_DIR = 'debug'
# Binaries sit in the profile directory and test executables in `deps/`. Cargo 1.100
# puts lib test executables in `build/<pkg>/<hash>/out/` and has no `deps/`, so both
# layouts are scanned. `build/<pkg>-<hash>/out/` holds build-script output and is not.
SCAN_DIRS = ('', 'deps')
PACKAGE_BUILD_OUT_GLOB = 'build/*/*/out'


def scan_directories(target_dir):
    profile = target_dir / PROFILE_DIR
    yield from (profile / scan for scan in SCAN_DIRS)
    yield from sorted(profile.glob(PACKAGE_BUILD_OUT_GLOB))


def executables(target_dir):
    """Map each built executable to its size and mtime, relative to the target dir."""
    found = {}
    for directory in scan_directories(target_dir):
        if not directory.is_dir():
            continue
        for entry in os.scandir(directory):
            # Build artifacts with an extension (.d, .rlib, .rmeta, .so, ...) are not
            # executables under test.
            if '.' in entry.name or not entry.is_file(follow_symlinks=False):
                continue
            info = entry.stat(follow_symlinks=False)
            if info.st_mode & (stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH):
                relative = Path(entry.path).relative_to(target_dir).as_posix()
                found[relative] = [info.st_size, info.st_mtime_ns]
    return found


def snapshot(args):
    target_dir = Path(args.target_dir)
    record = {'target_dir': str(target_dir), 'executables': executables(target_dir)}
    Path(args.out).write_text(json.dumps(record, sort_keys=True))
    return 0


def verify(args):
    record = json.loads(Path(args.snapshot).read_text())
    target_dir = Path(record['target_dir'])
    current = executables(target_dir)
    changed = sorted(
        path for path, identity in record['executables'].items()
        if current.get(path) != identity)
    if not changed:
        return 0
    build_dir = Path(args.worktree_build_dir) if args.worktree_build_dir else None
    # Resolving a symlink at the recorded build location can disguise a shared target.
    owned = (build_dir is not None and not build_dir.is_symlink()
             and target_dir.resolve() == build_dir.resolve())
    if owned:
        # #4354: only this worktree builds into its recorded build directory,
        # so the rewrite is an in-gate relink. Report it, refresh the baseline
        # so later steps stay attributable, and let the run continue.
        print(f'warning: executables rewritten in the worktree-owned target '
              f'during the gate: {target_dir}', file=sys.stderr)
        if args.step:
            print(f'changed during gate step: {args.step}', file=sys.stderr)
        print('The target is the recorded build directory of this managed worktree, '
              'allocated to this worktree alone; the rewrites are in-gate rebuilds, '
              'not another lane building into it.', file=sys.stderr)
        for path in changed:
            state = 'removed' if path not in current else 'replaced'
            print(f'  {state}: {path}', file=sys.stderr)
        # A missing identity stays quiet until the tracked executable returns.
        for path in record['executables']:
            current.setdefault(path, None)
        Path(args.snapshot).write_text(json.dumps(
            {'target_dir': record['target_dir'], 'executables': current}, sort_keys=True))
        return 0
    print(f'error: shared target replaced during the gate: {target_dir}', file=sys.stderr)
    if args.step:
        print(f'changed during gate step: {args.step}', file=sys.stderr)
    print('Executables built by this gate were rewritten or removed, so test results '
          'may not reflect this head. Rerun with a CARGO_TARGET_DIR no other lane '
          'builds into.', file=sys.stderr)
    for path in changed:
        state = 'removed' if path not in current else 'replaced'
        print(f'  {state}: {path}', file=sys.stderr)
    return 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    snap = commands.add_parser('snapshot', help='record the executables built so far')
    snap.add_argument('--target-dir', required=True)
    snap.add_argument('--out', required=True)
    snap.set_defaults(func=snapshot)
    check = commands.add_parser('verify', help='report or fail on a snapshotted executable change')
    check.add_argument('snapshot')
    check.add_argument('--step', help='gate step whose window this verify covers; named in the report')
    check.add_argument('--worktree-build-dir',
                       help='recorded build directory of the current managed worktree; a target '
                            'directory equal to it is worktree-owned and not refused on replacement')
    check.set_defaults(func=verify)
    args = parser.parse_args()
    sys.exit(args.func(args))


if __name__ == '__main__':
    main()
