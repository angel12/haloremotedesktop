#!/usr/bin/env python3
"""Writes the apps' third-party notices: every license text that ships in Halo.

    scripts/third-party-notices.py           rewrite both files
    scripts/third-party-notices.py --check   fail if either is out of date (CI)

Two files: app/Halo/Resources/ThirdPartyNotices.txt for the Apple app, and
crates/desktop/ThirdPartyNotices.txt for the Linux and Windows app, which packages
install beside the binary.

The Apple file's Rust side is what halo-ffi links for the Apple targets; the desktop
file's is what halo-desktop links for Linux and Windows. Normal dependencies only.
Build scripts and proc macros run at build time and aren't linked, and cargo resolves
them for the build machine, so including them made the list differ between the Mac
and the Linux runner. Texts come from the crates' own license files. A crate that ships no
license file gets the canonical text from scripts/licenses/ for a license its
expression allows. The Swift packages are listed below with their vendored texts.
Python 3.11+.
"""
from collections import defaultdict
from pathlib import Path
import difflib
import json
import re
import subprocess
import sys

root = Path(__file__).resolve().parent.parent
licenses = root / "scripts/licenses"
# Canonical texts for crates that ship none, in order of preference; each needs no
# copyright line of its own.
fallbacks = ["Apache-2.0", "MPL-2.0", "BSL-1.0", "CC0-1.0"]
# Crates that ship no license file but whose license needs its copyright line, with
# texts from upstream: iced's subcrates (the iced crate's LICENSE), and the OpenH264
# wrapper (BSD-2-Clause, Ralf Biedert, per its README) and the Cisco source it builds,
# and lucide-icons (the wrapper's MIT license and the Lucide font's ISC/MIT one).
# A name ending in "*" is a prefix.
crate_texts = {
    "iced_*": ["iced.txt"],
    "openh264": ["openh264-rs.txt"],
    "openh264-sys2": ["openh264-rs.txt", "openh264-cisco.txt"],
    "lucide-icons": ["lucide-icons-rs.txt", "lucide.txt"],
}
# Swift packages: name, the exact version app/project.yml pins, SPDX id, vendored text.
swift = [("SwiftTerm", "MIT", "SwiftTerm.txt")]
# Code vendored into Halo's own crates: the crate it ships in, a label, SPDX id, text.
vendored = [("halo-proto-vnc", "zdesk Apple Adaptive decoder (commit 73d87ee)", "MIT", "zdesk.txt")]
# Each file: where it goes, the crate whose links it lists, its targets, and whether
# the Swift packages ship too. System libraries the desktop app loads at run time
# (FFmpeg's libavcodec, ALSA, the Secret Service) aren't shipped, so aren't listed.
products = [
    (root / "app/Halo/Resources/ThirdPartyNotices.txt", "halo-ffi",
     ["aarch64-apple-ios", "aarch64-apple-ios-sim", "aarch64-apple-darwin", "x86_64-apple-darwin"],
     True),
    (root / "crates/desktop/ThirdPartyNotices.txt", "halo-desktop",
     ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-pc-windows-msvc"],
     False),
]
license_name = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)", re.I)


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=root, check=True, capture_output=True, text=True).stdout


def shipped(crate, targets):
    ids = set()
    for target in targets:
        tree = cargo("tree", "--locked", "-p", crate, "-e", "normal,no-proc-macro",
                     "--target", target, "--prefix", "none", "-f", "{p}")
        for line in tree.splitlines():
            name, version = line.split()[:2]
            ids.add((name, version.removeprefix("v")))
    return ids


def license_files(pkg):
    """The crate's own license files; for a git dependency, also its checkout's root."""
    crate = Path(pkg["manifest_path"]).parent
    dirs = [crate]
    if pkg["source"].startswith("git+"):
        d = crate
        while d.parent != d and not (d / ".git").exists() and d.parent.name != "checkouts":
            d = d.parent
            dirs.append(d)
    for d in dirs:
        files = sorted(f for f in d.iterdir() if f.is_file() and license_name.match(f.name))
        if pkg.get("license_file"):
            files = sorted(set(files) | {crate / pkg["license_file"]})
        if files:
            return [f.read_text(errors="replace") for f in files]
    for name, files in crate_texts.items():
        if pkg["name"] == name or (name.endswith("*") and pkg["name"].startswith(name[:-1])):
            return [(licenses / f).read_text() for f in files]
    allowed = set(re.findall(r"[\w.+-]+", (pkg["license"] or "").replace("/", " OR ")))
    for spdx in fallbacks:
        if spdx in allowed:
            return [(licenses / f"{spdx}.txt").read_text()]
    sys.exit(f"{pkg['name']} {pkg['version']} ships no license file and its license "
             f"({pkg['license']}) has no text in scripts/licenses/")


def normalize(text):
    return "\n".join(line.rstrip() for line in text.replace("\r\n", "\n").strip().splitlines())


def swift_versions():
    spec = (root / "app/project.yml").read_text()
    versions = {}
    for name, _, _ in swift:
        m = re.search(rf"^  {name}:\n(?:    .*\n)*?    exactVersion: ([\w.]+)", spec, re.M)
        if not m:
            sys.exit(f"app/project.yml has no exactVersion for {name}")
        versions[name] = m.group(1)
    return versions


def render(meta, crate, targets, with_swift):
    packages = {(p["name"], p["version"]): p for p in meta["packages"]}
    entries = []  # (label, texts)
    ids = shipped(crate, targets)
    for key in sorted(ids):
        pkg = packages[key]
        if pkg["source"] is None:  # Halo's own crates
            continue
        entries.append((f"{pkg['name']} {pkg['version']} ({pkg['license']})", license_files(pkg)))
    versions = swift_versions() if with_swift else {}
    for name, spdx, file in swift if with_swift else []:
        entries.append((f"{name} {versions[name]} ({spdx}, Swift package)", [(licenses / file).read_text()]))
    for owner, label, spdx, file in vendored:
        if any(name == owner for name, _ in ids):
            entries.append((f"{label} ({spdx}, vendored in {owner})", [(licenses / file).read_text()]))

    # One section per distinct text (whitespace aside), naming every package it covers;
    # a dual-licensed crate appears under each of its texts.
    groups = defaultdict(list)
    texts = {}
    for label, files in entries:
        for t in files:
            key = " ".join(t.split())
            if label not in groups[key]:
                groups[key].append(label)
            texts.setdefault(key, normalize(t))
    sections = sorted(groups.items(), key=lambda kv: kv[1][0].lower())

    rule = "=" * 78
    parts = [
        "Halo third-party notices",
        "",
        "Halo includes the open-source software listed below. Each section is one",
        "license text and names the packages it applies to; a package offered under",
        "a choice of licenses is listed under each of them.",
        "",
        f"Generated by scripts/third-party-notices.py: {len(entries)} packages. Don't edit by hand.",
    ]
    for key, labels in sections:
        parts += ["", rule, *labels, rule, "", texts[key]]
    return "\n".join(parts) + "\n"


def main():
    meta = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    stale = []
    for out, crate, targets, with_swift in products:
        text = render(meta, crate, targets, with_swift)
        if "--check" in sys.argv[1:]:
            current = out.read_text() if out.exists() else ""
            if current != text:
                diff = difflib.unified_diff(current.splitlines(), text.splitlines(),
                                            "committed", "generated", lineterm="", n=1)
                print("\n".join(list(diff)[:80]))
                stale.append(str(out.relative_to(root)))
            else:
                print(f"{out.relative_to(root)} is up to date")
        else:
            out.write_text(text)
            print(f"wrote {out.relative_to(root)}")
    if stale:
        sys.exit(f"{', '.join(stale)} out of date: run scripts/third-party-notices.py")


if __name__ == "__main__":
    main()
