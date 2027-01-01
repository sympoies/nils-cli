"""Validate cargo-deny's JSON stream before treating any failure as an advisory."""
import argparse
from datetime import date, datetime, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib


def check_exceptions():
    today = datetime.now(timezone.utc).date()
    for entry in tomllib.loads(Path('deny.toml').read_text())['advisories'].get('ignore', []):
        reason = entry.get('reason', '') if isinstance(entry, dict) else ''
        expiry = re.fullmatch(r'\S.* until (\d{4}-\d{2}-\d{2})', reason.strip())
        if not expiry or date.fromisoformat(expiry[1]) <= today:
            sys.exit('error: advisory exceptions require a reason ending in " until YYYY-MM-DD" (future UTC date)')


def audit(result):
    # cargo-deny 0.20 writes diagnostics and the final check counts to stderr.
    records = [json.loads(line) for line in result.stderr.splitlines()]
    if not records or records[-1]['type'] != 'summary':
        sys.exit('error: missing cargo-deny summary')
    counts = records.pop()['fields']
    findings = []
    for record in records:
        fields = record['fields']
        if record['type'] != 'diagnostic' or fields.get('code') in ('index-failure', 'index-cache-load-failure'):
            sys.exit('error: cargo-deny could not complete the audit')
        if fields['severity'] in ('warning', 'note', 'help'):
            continue
        advisory = fields.get('advisory', {})
        if (fields['severity'] != 'error' or fields.get('code') not in ('vulnerability', 'unsound')
                or not re.fullmatch(r'RUSTSEC-\d{4}-\d{4,}', advisory.get('id', ''))
                or not re.fullmatch(r'[a-zA-Z0-9_-]+', advisory.get('package', ''))):
            sys.exit('error: blocking cargo-deny finding outside the advisory policy')
        findings.append(advisory)
    if (any(type(counts[check]['errors']) is not int for check in ('advisories', 'bans'))
            or counts['bans']['errors'] != 0 or counts['advisories']['errors'] != len(findings)
            or result.returncode != (1 if findings else 0)):
        sys.exit('error: cargo-deny status or check totals do not match the advisory findings')
    return findings


def severity(vector):
    if not vector:
        return 'Unknown'
    # Only the scheduled reporter needs a CVSS scorer.
    from cvss import CVSS3, CVSS4
    scorer = CVSS4 if vector.startswith('CVSS:4.') else CVSS3
    return scorer(vector).severities()[0]


def report(findings, output):
    if not findings:
        return []
    # Audit-compatible output also lists informational and ignored advisories.
    # Only use it to enrich IDs actually denied by policy.
    # cargo-deny 0.22.3 emits cumulative JSON lines, repeating earlier entries.
    affected = []
    for number, line in enumerate(output.splitlines(), 1):
        try:
            data = json.loads(line)
            vulnerabilities = data['vulnerabilities']
            unsound = data['warnings'].get('unsound', [])
            if not isinstance(vulnerabilities, list) or not isinstance(unsound, list):
                raise ValueError('expected advisory lists')
            affected.extend(vulnerabilities + unsound)
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            sys.exit(f'error: invalid cargo-deny report on line {number}: {error}')
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1']))
    members = set(metadata['workspace_members'])
    packages = metadata['packages']
    parents = {}
    for node in metadata['resolve']['nodes']:
        for dep in node['dependencies']:
            parents.setdefault(dep, set()).add(node['id'])

    issues = []
    for identifier, advisory in {a['id']: a for a in findings}.items():
        matches = [v for v in affected if v['advisory']['id'] == identifier]
        if not matches:
            sys.exit(f'error: denied advisory {identifier} missing from cargo-deny report')
        versions = {v['package']['version'] for v in matches}
        used = {p['id'] for p in packages if p['name'] == advisory['package'] and p['version'] in versions}
        pending = list(used)
        while pending:
            new = parents.get(pending.pop(), set()) - used
            used.update(new)
            pending.extend(new)
        consumers = members & used
        crates = sorted(p['name'] for p in packages if p['id'] in consumers)
        if not crates:
            sys.exit('error: unable to identify affected workspace members')
        issues.append({'id': identifier, 'package': advisory['package'], 'crates': crates,
                       'fixed': matches[0]['versions']['patched'], 'severity': severity(advisory['cvss'])})
    return issues


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--report', type=Path, help='write scheduled findings to a JSON file')
    args = parser.parse_args()
    check_exceptions()
    command = ['cargo', 'deny', '--locked', '--format', 'json', 'check', 'advisories', 'bans', '--show-stats']
    if args.report:
        command.append('--audit-compatible-output')
    result = subprocess.run(command, capture_output=True, text=True)
    try:
        findings = audit(result)
    except (ValueError, TypeError, KeyError, SystemExit):
        # Preserve tool diagnostics without emitting workflow commands.
        print('cargo-deny:', json.dumps(result.stderr).replace('##[', '%23%23['), file=sys.stderr)
        raise

    if args.report:
        args.report.write_text(json.dumps(report(findings, result.stdout)))
    elif findings:
        warn = os.environ.get('CARGO_DENY_MODE') == 'warn'
        for advisory in findings:
            identifier = advisory['id']
            print(f'::{"warning" if warn else "error"}::{identifier} in {advisory["package"]} '
                  f'https://rustsec.org/advisories/{identifier}.html')
        if not warn:
            sys.exit(1)
    else:
        print('cargo-deny advisories and bans passed')


if __name__ == '__main__':
    main()
