#!/usr/bin/env python3
"""Connect a macOS seat job to its local, disposable Cargo build cache."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT_ENV = 'NILS_MACOS_BUILD_CACHE_ROOT'
CAP_KIB = 30 * 1024 * 1024


def job_can_use_cache():
    if (os.environ.get('RUNNER_ENVIRONMENT') != 'self-hosted'
            or os.environ.get('RUNNER_OS') != 'macOS'):
        return False
    event = os.environ.get('GITHUB_EVENT_NAME')
    if event in ('pull_request', 'pull_request_target'):
        raise ValueError(f'disabled for {event}')
    return event == 'merge_group' or (
        event in ('schedule', 'workflow_dispatch', 'push')
        and os.environ.get('GITHUB_REF') == 'refs/heads/main'
    )


def cargo_home():
    return Path(os.environ.get('CARGO_HOME') or Path.home() / '.cargo')


def cache_entries(configured_root, in_job):
    root = Path(configured_root)
    if not root.is_absolute():
        raise ValueError(f'{ROOT_ENV} must be absolute')
    root = root.resolve(strict=True)
    if root == root.parent or not root.is_dir():
        raise ValueError(f'{ROOT_ENV} must name the provisioned cache directory')
    if in_job:
        job_dirs = [Path.home(), cargo_home(), Path.cwd()]
        if runner_temp := os.environ.get('RUNNER_TEMP'):
            job_dirs.append(Path(runner_temp))
        for path in job_dirs:
            path = path.resolve()
            if root.is_relative_to(path) or path.is_relative_to(root):
                raise ValueError(f'{ROOT_ENV} must be separate from the job directories')
    entries = root / 'entries'
    if entries.is_symlink():
        raise ValueError('cache entries directory must not be a symlink')
    return entries


def trim(entries):
    if not entries.exists():
        return
    usage = subprocess.check_output(['du', '-sk', str(entries)], text=True)
    if int(usage.split(maxsplit=1)[0]) > CAP_KIB:
        shutil.rmtree(entries)
        print('Seat build cache: exceeded 30 GiB, wiped all keys')


def prepare(entries):
    toolchain = subprocess.check_output(['rustc', '-vV'])
    toolchain_hash = hashlib.sha256(toolchain).hexdigest()
    lock_hash = hashlib.sha256(Path('Cargo.lock').read_bytes()).hexdigest()
    key = f'{toolchain_hash}-{lock_hash}'
    namespace = entries / key
    if namespace.is_symlink():
        raise ValueError('cache key directory must not be a symlink')
    warm = namespace.is_dir()
    for name in ('registry', 'git', 'target'):
        path = namespace / name
        if path.is_symlink():
            raise ValueError(f'cache {name} directory must not be a symlink')

    home = cargo_home()
    home.mkdir(parents=True, exist_ok=True)
    for name in ('registry', 'git'):
        link = home / name
        if link.exists():
            # Rust setup may leave an empty directory in the disposable home.
            link.rmdir()
        destination = namespace / name
        destination.mkdir(mode=0o700, parents=True, exist_ok=True)
        link.symlink_to(destination, target_is_directory=True)
    target = namespace / 'target'
    target.mkdir(mode=0o700, exist_ok=True)
    with Path(os.environ['GITHUB_ENV']).open('a') as stream:
        print(f'CARGO_TARGET_DIR={target}', file=stream)
    print(f'Seat build cache: {"reusing" if warm else "cold"} key {key}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=('prepare', 'trim', 'wipe'))
    operation = parser.parse_args().operation
    in_job = operation != 'wipe'
    try:
        if in_job and not job_can_use_cache():
            print('Seat build cache: disabled for this job')
            return 0
        if not in_job and os.environ.get('GITHUB_ACTIONS') == 'true':
            raise ValueError('wipe requires the offline seat maintenance window')

        root = os.environ.get(ROOT_ENV)
        if not root:
            print('Seat build cache: not configured')
            return 0
        if '\n' in root or '\r' in root:
            raise ValueError(f'{ROOT_ENV} must be a single path')
        entries = cache_entries(root, in_job)
        if in_job:
            trim(entries)
            if operation == 'prepare':
                prepare(entries)
        elif entries.exists():
            shutil.rmtree(entries)
            print('Seat build cache: wiped all keys')
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f'Seat build cache: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
