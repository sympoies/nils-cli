#!/usr/bin/env python3
"""Apply the release publication interval before invoking the workspace publisher."""
import argparse
import datetime as dt
import json
import os
import pathlib
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--days', type=int, required=True)
    parser.add_argument('--version', required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--dry-run', action='store_true')
    mode.add_argument('--publish', action='store_true')
    args = parser.parse_args()
    if args.days < 0:
        raise ValueError('publication interval must be non-negative')
    order = os.environ.get('RELEASE_CRATES_ORDER_FILE', 'release/crates-io-publish-order.txt')
    crates = [line.split('#', 1)[0].strip() for line in pathlib.Path(order).read_text().splitlines()]
    crates = [name for name in crates if name]
    if not crates:
        raise ValueError('publish order is empty')
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--format-version', '1', '--no-deps']))
    versions = {pkg['name']: pkg['version'] for pkg in metadata['packages']}
    expected = args.version.removeprefix('v')
    if not expected or any(versions[name] != expected for name in crates):
        raise ValueError('release tag does not match every publishable crate version')
    base = os.environ.get('PUBLISH_CRATES_API_BASE', 'https://crates.io/api/v1').rstrip('/')
    def get(path):
        request = urllib.request.Request(base + path, headers={'User-Agent': 'nils-cli-release/1.0', 'Accept': 'application/json'})
        try:
            with urllib.request.urlopen(request, timeout=15) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            raise
    dates = []
    present = 0
    for name in crates:
        crate = urllib.parse.quote(name, safe='')
        data = get('/crates/' + crate)
        if data is not None:
            value = data['crate']['updated_at']
            dates.append(dt.datetime.fromisoformat(value.replace('Z', '+00:00')))
        version = urllib.parse.quote(versions[name], safe='')
        if get('/crates/' + crate + '/' + version) is not None:
            present += 1
    now = dt.datetime.now(dt.timezone.utc)
    if dates and not (0 < present < len(crates)):
        latest = max(dates)
        eligible = latest + dt.timedelta(days=args.days)
        if now < eligible:
            age = max(0, (now - latest).days)
            return f'crates.io skipped: last publication {age} days ago; next eligible after {eligible.isoformat()}.'
    command = ['bash', 'scripts/publish-crates.sh', '--list-file', order, '--dry-run' if args.dry_run else '--publish']
    subprocess.run(command, check=True)
    return 'crates.io publish dry-run completed.' if args.dry_run else 'crates.io publication completed.'


if __name__ == '__main__':
    try:
        message = main()
    except Exception as error:
        message = f'crates.io publication failed; rerun the Publish crates.io packages job: {error}'
        print(message, file=sys.stderr)
        status = 1
    else:
        print(message)
        status = 0
    summary = os.environ.get('GITHUB_STEP_SUMMARY')
    if summary:
        with open(summary, 'a', encoding='utf-8') as output:
            output.write(message + '\n')
    sys.exit(status)
