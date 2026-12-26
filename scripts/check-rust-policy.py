#!/usr/bin/env python3
"""Keep member MSRV/lint inheritance and the CI compiler in sync (Python 3.11+)."""
from pathlib import Path
import re
import tomllib

root = Path(__file__).resolve().parent.parent
workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
for member in workspace["members"]:
    manifest = tomllib.loads((root / member / "Cargo.toml").read_text())
    assert manifest.get("lints") == {"workspace": True}, f"{member}: inherit workspace lints"
    assert manifest["package"]["rust-version"] == {"workspace": True}, f"{member}: inherit MSRV"
msrv = workspace["package"]["rust-version"]
for provider in (".gitea", ".github"):
    workflow = root / provider / "workflows/ci.yml"
    job = re.search(r"^  msrv:\s*\n((?:    .*\n|\n)+)", workflow.read_text(), re.M)
    assert job, f"{workflow}: missing MSRV job"
    for pattern in (r"toolchain:\s*(\S+)", r"cargo \+(\S+)"):
        versions = re.findall(pattern, job[1])
        assert versions and all(v == msrv + ".0" for v in versions), (
            f"{workflow}: expected Rust {msrv}.0 for {pattern}, found {versions}"
        )
# The server image's builder (FROM rust:<version>-...) is pinned to the MSRV too.
images = re.findall(r"^FROM rust:(\d+\.\d+\.\d+)", (root / "Dockerfile").read_text(), re.M)
assert images and all(v == msrv + ".0" for v in images), "Dockerfile's Rust must match workspace MSRV"
print(f"All {len(workspace['members'])} members inherit lints and Rust {msrv}; CI and the Dockerfile agree")
