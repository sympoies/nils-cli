"""Synthetic publisher/broker. Only the supplied disposable root is used."""

import argparse
import json
import os
import sys
import tempfile
from pathlib import Path


parser = argparse.ArgumentParser()
parser.add_argument("--root", type=Path, required=True)
parser.add_argument("--live", action="store_true")
parser.add_argument("verb", choices=["history-root", "stage", "publish", "list", "materialize", "credential-state"])
parser.add_argument("--generation", type=int)
parser.add_argument("--provider", choices=["claude"], default="claude")
parser.add_argument("--account", choices=["alpha", "beta"], default="alpha")
parser.add_argument("--format", choices=["json"], default="json")
args = parser.parse_args()
root = args.root.resolve(strict=True)
config = root / args.account
state_file = root / f"publication-{args.account}.json"
time = "2030-01-01T00:00:00Z"
if args.live:
    import datetime
    import fcntl
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from claude_auth_inference import marker

    if (not __debug__ or root != Path.home() or root.stat().st_mode & 0o777 != 0o700
            or root.stat().st_uid != os.getuid() or not (root / ".synthetic-broker").is_file()):
        sys.exit("invalid disposable root")
    assert not config.is_symlink() and not state_file.is_symlink()
    lock = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    fcntl.flock(lock, fcntl.LOCK_EX)
    for name in ("settings.json", ".credentials.json", "config.json"):
        assert not (config / name).is_symlink()
    assert (root / "projects").resolve(strict=True) == root / "projects"
    time = datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z")
schema = "agent-session.account-broker.v2"


def write(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="w", delete=False) as f:
        json.dump(value, f)
    os.replace(f.name, path)


def store_value(generation):
    return {"synthetic": True, "generation": generation}


if args.verb in ("stage", "publish"):
    n = args.generation
    assert n is not None and n > 0
    if args.verb == "stage":
        previous = json.loads(state_file.read_text()) if state_file.exists() else None
        config.mkdir(mode=0o700, exist_ok=True)
        if args.live:
            if previous is None:
                assert n == 1 and not list(config.iterdir())
                (config / "projects").symlink_to(root / "projects")
                write(config / ".claude.json", {
                    "hasCompletedOnboarding": True,
                    "projects": {str(root / "work"): {
                        "hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True,
                    }},
                })
                settings = {"env": {"NODE_EXTRA_CA_CERTS": str(root / "ca.crt")}}
            else:
                prior = previous["state"]["publication"]
                assert prior["status"] == "published" and n > int(prior["target"]["generation"])
                settings = json.loads((config / "settings.json").read_text())
            settings["env"]["ANTHROPIC_AUTH_TOKEN"] = marker(args.account, n)
        version = {
            "authority_id": "10000000-0000-4000-8000-000000000001",
            "authority_epoch": "20000000-0000-4000-8000-000000000001",
            "generation": str(n),
        }
        snapshot = f"30000000-0000-4000-8000-{n:012}"
        required = {"account_credentials", "account_config", "directory_preparation"}
        stores = [{
            "kind": kind, "required": kind in required,
            "status": "pending" if kind in required else "not_required",
            "verified_at": None,
        } for kind in ["account_credentials", "account_config", "keychain",
                       "directory_preparation", "active_credentials", "proxy_projection"]]
        state = {
            "schema_version": "agent-session.credential-state.v1", "ok": True,
            "provider": "claude", "account": args.account,
            "host_id": "40000000-0000-4000-8000-000000000001",
            "read_at": time, "error": None,
            "state": {
                "authority": {"version": version, "snapshot_id": snapshot,
                              "auth": {"state": "unknown"}},
                "publication": {
                    "status": "publishing", "policy_revision": "1", "target": version,
                    "snapshot_id": snapshot,
                    "attempt_id": f"50000000-0000-4000-8000-{n:012}",
                    "started_at": time, "updated_at": time, "published_at": None,
                    "stores": stores, "failure": None,
                    "last_published": previous["state"]["publication"]["last_published"]
                    if previous else None,
                }, "refresh": None, "authority_contact": {"state": "unknown"},
            },
        }
        # Invalidate completion before changing any of the verified stores.
        write(state_file, state)
        for name in (".credentials.json", "config.json"):
            write(config / name, store_value(n))
        if args.live:
            write(config / "settings.json", settings)
    else:
        state = json.loads(state_file.read_text())
        publication = state["state"]["publication"]
        assert publication["status"] == "publishing"
        assert publication["target"]["generation"] == str(n)
        assert config.stat().st_mode & 0o777 == 0o700
        for name in (".credentials.json", "config.json"):
            assert json.loads((config / name).read_text()) == store_value(n)
            assert (config / name).stat().st_mode & 0o777 == 0o600
        if args.live:
            path = config / "settings.json"
            assert path.stat().st_mode & 0o777 == 0o600
            env = json.loads(path.read_text())["env"]
            assert env["ANTHROPIC_AUTH_TOKEN"] == marker(args.account, n)
            assert env["NODE_EXTRA_CA_CERTS"] == str(root / "ca.crt")
            assert (config / "projects").resolve(strict=True) == root / "projects"
        for store in publication["stores"]:
            if store["required"]:
                store.update(status="verified", verified_at=time)
        publication.update(status="published", updated_at=time, published_at=time, last_published={
            "version": publication["target"], "snapshot_id": publication["snapshot_id"],
            "policy_revision": "1", "published_at": time,
        })
        write(state_file, state)
    result = {"synthetic": True, "phase": args.verb, "generation": str(n)}
elif args.verb == "history-root":
    assert args.live and (config / "projects").resolve(strict=True) == root / "projects"
    result = {"schema_version": schema, "provider": "claude", "account": args.account,
              "config_dir": str(config), "history_scope": "shared"}
else:
    with (root / "broker.log").open("a") as log:
        log.write(args.verb + "\n")
    if args.verb == "list":
        result = {"schema_version": schema, "provider": "claude",
                  "capabilities": ["credential_state_v1"], "accounts": [{"account": account} for account in ("alpha", "beta")]}
    elif args.verb == "materialize":
        assert (config / ".credentials.json").is_file()
        result = {"schema_version": schema, "provider": "claude", "account": args.account,
                  "config_dir": str(config)}
    else:
        result = json.loads(state_file.read_text())
print(json.dumps(result))
