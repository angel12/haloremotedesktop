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
workflow = (root / ".github/workflows/ci.yml").read_text()
versions = re.findall(r"(?:toolchain: |cargo \+)(\d+\.\d+\.\d+)", workflow)
assert versions and all(v == msrv + ".0" for v in versions), "CI compiler must match workspace MSRV"
# The server image's builder (FROM rust:<version>-...) is pinned to the MSRV too.
images = re.findall(r"^FROM rust:(\d+\.\d+\.\d+)", (root / "Dockerfile").read_text(), re.M)
assert images and all(v == msrv + ".0" for v in images), "Dockerfile's Rust must match workspace MSRV"
print(f"All {len(workspace['members'])} members inherit lints and Rust {msrv}; CI and the Dockerfile agree")
