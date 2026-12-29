"""Decide whether the PR head needs the agent-session tempdir probe."""
import json
import os
from pathlib import Path
import subprocess
import tomllib


INPUTS = {
    Path(".config/nextest.toml"),
    Path(".github/workflows/agent-session-tempdir-probe.yml"),
    Path("Cargo.lock"),
    Path("Cargo.toml"),
    Path("scripts/ci/agent-session-probe-inputs.py"),
    Path("scripts/ci/gate-reports.py"),
    Path("scripts/ci/tempdir-leak-probe.sh"),
    Path("scripts/ci/tempdir-leak-report.py"),
    Path("scripts/ci/tempdir-leak-wrapper.sh"),
}
NOTICES = {Path("THIRD_PARTY_LICENSES.md"), Path("THIRD_PARTY_NOTICES.md")}


def version_fields(path, document, members, versions):
    """Yield only package and requirement tables owned by this workspace."""
    if path == Path("Cargo.lock"):
        for package in document["package"]:
            if "source" not in package and package["name"] in versions:
                yield package
        return

    if path == Path("Cargo.toml"):
        yield document["workspace"]["package"]
        sections = [document["workspace"]]
    else:
        yield document["package"]
        sections = [document, *document.get("target", {}).values()]
    for section in sections:
        for key in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, spec in section.get(key, {}).items():
                if isinstance(spec, dict) and "path" in spec:
                    directory = (path.parent / spec["path"]).resolve()
                    if directory in members and spec.get("package", name) == members[directory]["name"]:
                        yield spec


def version_only(changed, base, head, members):
    manifests = {directory.relative_to(Path.cwd()) / "Cargo.toml" for directory in members}
    if changed - manifests - NOTICES - {Path("Cargo.toml"), Path("Cargo.lock")}:
        return False

    # Compare the same merge base as the three-dot path filter, even if main advanced.
    ancestor = subprocess.check_output(["git", "merge-base", base, head], text=True).strip()
    versions = {member["name"]: member["version"] for member in members.values()}
    bumped = False
    for path in changed - NOTICES:
        before, after = [
            tomllib.loads(subprocess.check_output(["git", "show", f"{ref}:{path}"]).decode())
            for ref in (ancestor, head)
        ]
        for old, new in zip(version_fields(path, before, members, versions),
                            version_fields(path, after, members, versions), strict=True):
            if path == Path("Cargo.lock") and new["version"] != versions[new["name"]]:
                return False
            if isinstance(old.get("version"), str) and isinstance(new.get("version"), str):
                bumped |= old["version"] != new["version"]
                old["version"] = new["version"]
        # Python equality conflates TOML booleans, integers and floats (true == 1).
        if json.dumps(before, sort_keys=True, allow_nan=False) != json.dumps(
            after, sort_keys=True, allow_nan=False
        ):
            return False
    return bumped


def detect():
    base, head = os.environ["BASE_SHA"], os.environ["HEAD_SHA"]
    diff = subprocess.check_output([
        "git", "diff", "--name-only", "--no-renames", "-z", f"{base}...{head}", "--",
    ])
    changed = {Path(os.fsdecode(name)) for name in diff.split(b"\0") if name}
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--format-version", "1", "--no-deps", "--offline", "--locked",
    ]))
    workspace = Path(metadata["workspace_root"])
    members = {Path(package["manifest_path"]).parent: package for package in metadata["packages"]}
    roots = set()
    pending = [workspace / "crates/agent-session"]
    while pending:
        directory = pending.pop()
        if directory in roots:
            continue
        roots.add(directory)
        for dependency in members[directory]["dependencies"]:
            dependency_path = dependency.get("path")
            if dependency_path and Path(dependency_path) in members:
                pending.append(Path(dependency_path))
    roots = {directory.relative_to(workspace) for directory in roots}
    matched = sorted(path for path in changed if path in INPUTS or roots.intersection(path.parents))
    if not matched:
        return False, "No qualifying change."
    if version_only(changed, base, head, members):
        return False, "Skipping the probe for a version-only workspace change."
    return True, "Qualifying paths:\n\n" + "\n".join(f"    {json.dumps(str(path))}" for path in matched)


if __name__ == "__main__":
    try:
        run, reason = detect()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, TypeError, AttributeError) as error:
        run, reason = True, f"Cannot compare probe inputs ({type(error).__name__}). Running the probe."
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"run_probe={str(run).lower()}", file=output)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print(reason, file=summary)
