"""Compare existing test rows against all measured test lines in their crate."""

import io
from pathlib import Path
import subprocess
import sys

from rust_file_size import SourceFile, test_only_files


def tests(filename):
    rows = {}
    for line in Path(filename).read_text().splitlines():
        path, kind, count = line.split('\t')
        if kind == 'test':
            rows[path] = int(count)
    return rows


def base_total(commit, crate):
    # Read the complete crate, including module parents outside the diff.
    entries = subprocess.check_output(['git', 'ls-tree', '-rz', commit, '--', crate])
    blobs = {}
    for entry in entries.split(b'\0'):
        if not entry.endswith(b'.rs'):
            continue
        metadata, path = entry.split(b'\t', 1)
        mode, kind, oid = metadata.split()
        if kind != b'blob' or mode not in (b'100644', b'100755'):
            raise ValueError('cannot measure non-regular Rust file at merge base')
        blobs[path.decode()] = oid
    contents = subprocess.check_output(['git', 'cat-file', '--batch'],
                                       input=b''.join(oid + b'\n' for oid in blobs.values()))
    stream = io.BytesIO(contents)
    sources = {}
    for path, oid in blobs.items():
        actual, kind, length = stream.readline().split()
        data = stream.read(int(length))
        if actual != oid or kind != b'blob' or len(data) != int(length) or stream.read(1) != b'\n':
            raise ValueError('incomplete Rust source at merge base')
        sources[path] = SourceFile(data.decode(errors='replace'))
    test_only = test_only_files(set(sources), sources)
    return sum(source.total if path in test_only else len(source.test_lines)
               for path, source in sources.items())


def main(commit, base_file, current_file, measured_file):
    original = tests(base_file)
    rows = tests(current_file)
    measured = tests(measured_file)
    shrinking = {}
    for path, base in original.items():
        current = measured.get(path, 0)
        if current <= base or path not in rows:
            continue
        crate = '/'.join(path.split('/')[:2]) + '/'
        if crate not in shrinking:
            total = sum(count for name, count in measured.items() if name.startswith(crate))
            shrinking[crate] = total < base_total(commit, crate)
        # Credit only the part of a refreshed row earned by this exact file.
        allowed = shrinking[crate] and base <= rows[path] <= current
        credit = rows[path] - base if allowed else 0
        print(path, base, int(allowed), credit, sep='\t')


if __name__ == '__main__':
    main(*sys.argv[1:])
