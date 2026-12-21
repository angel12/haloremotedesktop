"""Select checks from a complete PR or push diff. Run from the repository root."""
import hashlib
import json
import os
import re
from pathlib import Path
import subprocess
import tomllib

FLAGS = "msrv notices rust apple_rust unit ui desktop docker rdp proxmox pikvm".split()
APPLE_TESTS = {"halo-ffi", "halo-session", "halo-proto-pikvm", "halo-h264"}
SERVERS = {f"halo-{p}-testserver" for p in ("ssh", "rdp", "vnc", "proxmox", "pikvm")}


def changed_files():
    # Use the actual PR head, even when checkout points at a synthetic merge.
    base, head = os.environ["BASE_SHA"], os.environ["HEAD_SHA"]
    if not base or not head or not base.strip("0"):
        return None
    if os.environ["EVENT"] == "pull_request":
        base = subprocess.check_output(["git", "merge-base", base, head], text=True).strip()
    diff = subprocess.check_output(
        ["git", "diff", "--name-only", "--no-renames", "-z", base, head, "--"]
    )
    return [os.fsdecode(path) for path in diff.split(b"\0") if path]


def dependency_graph():
    # Follow normal/build edges transitively. Dev dependencies affect only
    # their immediate consumer's tests, never its downstream release builds.
    workspace = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]
    manifests = {m: tomllib.loads(Path(m, "Cargo.toml").read_text())
                 for m in workspace["members"]}
    names = {m: data["package"]["name"] for m, data in manifests.items()}
    normal, dev = {}, {}
    for member, data in manifests.items():
        name = names[member]
        normal[name], dev[name] = set(), set()
        for table in [data, *data.get("target", {}).values()]:
            for key in ("dependencies", "build-dependencies", "dev-dependencies"):
                for alias, spec in table.get(key, {}).items():
                    if not isinstance(spec, dict):
                        continue
                    root = Path(member)
                    if spec.get("workspace"):
                        spec = workspace["dependencies"][alias]
                        root = Path(".")
                    if isinstance(spec, dict) and "path" in spec:
                        dep = os.path.normpath(root / spec["path"])
                        (dev if key == "dev-dependencies" else normal)[name].add(names[dep])
    return names, normal, dev


def affected_crates(changed, tests_only):
    names, normal, dev = dependency_graph()
    builds = {names[m] for m in changed}
    while more := {name for name, deps in normal.items() if deps & builds} - builds:
        builds.update(more)
    tests = {names[m] for m in tests_only} | builds | {name for name, deps in dev.items() if deps & builds}
    return builds, tests


def native_keys():
    """Hash tracked inputs for each binary, excluding development-only edges."""
    names, normal, _ = dependency_graph()
    members = {name: member for member, name in names.items()}
    common = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo"]
    for name in sorted(SERVERS | {"halo-ffi", "halo-server-testserver"}):
        deps = {name}
        while more := set().union(*(normal[d] for d in deps)) - deps:
            deps.update(more)
        paths = common + [members[d] for d in sorted(deps)]
        if name == "halo-ffi":
            paths.append("scripts/build-xcframework.sh")
        if "halo-pikvm-testserver" in deps:
            paths.append("crates/h264/tests/fixtures")
        tree = subprocess.check_output(["git", "ls-tree", "-z", "HEAD", "--", *paths])
        yield name.split("-")[1], hashlib.sha256(tree).hexdigest()


def select(paths):
    if paths is None:
        return set(FLAGS), "--workspace"
    flags, changed, tests_only = set(), set(), set()
    for path in paths:
        if path.endswith("/Cargo.toml"):
            return set(FLAGS), "--workspace"
        if path.startswith("crates/"):
            parts = path.split("/")
            member = "/".join(parts[:2])
            if path == "crates/desktop/ThirdPartyNotices.txt":
                flags.update(("msrv", "notices", "desktop"))
            elif parts[2] in ("tests", "benches", "examples"):
                tests_only.add(member)
                # Cross-crate include_bytes!/include_str! are invisible to Cargo.
                if path.startswith("crates/h264/tests/fixtures/"):
                    changed.add("crates/pikvm-testserver")
                elif path == "crates/proto-ssh/tests/fixtures/ed25519_enc":
                    tests_only.add("crates/ffi")
            else:
                changed.add(member)
        elif path.startswith("app/HaloTests/"):
            flags.add("unit")
        elif path.startswith("app/HaloUITests/"):
            flags.add("ui")
        elif path.startswith("app/") or path == "scripts/build-xcframework.sh":
            flags.update(("unit", "ui"))
            if path in ("app/project.yml", "app/Halo/Resources/ThirdPartyNotices.txt"):
                flags.update(("msrv", "notices"))
        elif path in ("Dockerfile", ".dockerignore"):
            flags.update(("docker", "msrv"))
        elif path.startswith("packaging/linux/") or path in (
            "scripts/install-linux.sh", "scripts/package-deb.sh"
        ):
            flags.add("desktop")
        elif path.startswith("scripts/licenses/") or path in (
            "scripts/check-rust-policy.py", "scripts/third-party-notices.py"
        ):
            flags.update(("msrv", "notices"))
        elif path.startswith("docs/") and path.endswith(".txt"):
            # The FFI tests include a Swift API contract from docs/.
            tests_only.add("crates/ffi")
        elif path.startswith(("docs/", "site/", "design/", ".claude/", "scripts/screenshots/")) or path in (
            "README.md", "PRIVACY.md", ".gitignore", "docker-compose.example.yml",
            "scripts/make-icons.swift", "scripts/make-h264-fixtures.sh",
            ".github/workflows/pages.yml",
        ):
            continue
        else:
            return set(FLAGS), "--workspace"

    if not changed and not tests_only:
        return flags, ""
    builds, tests = affected_crates(changed, tests_only)
    flags.update(("msrv", "rust"))
    if tests & APPLE_TESTS:
        flags.add("apple_rust")
    if builds & (SERVERS | {"halo-ffi"}) or "crates/server-testserver" in changed:
        flags.update(("unit", "ui"))
    if "halo-server" in builds:
        flags.add("docker")
    if "halo-desktop" in builds:
        flags.add("desktop")
    for proto in ("rdp", "proxmox", "pikvm"):
        if f"halo-proto-{proto}" in tests:
            flags.add(proto)
    return flags, " ".join(f"-p {name}" for name in sorted(tests))


# Keep each class on one runner because its tests share server state. New
# classes run in the catch-all group without maintaining a second list.
UI_GROUPS = {
    "sessions": ["SessionFlowTests"],
    "desktop": ["RemoteDesktopFlowTests", "ScreenFlowTests"],
    "console": ["ProxmoxFlowTests", "PiKvmFlowTests"],
    # Each account flow mutates the seeded users and needs its own fresh server.
    "server": ["ServerFlowTests"],
    "directory": ["DirectoryFlowTests"],
    "recovery": ["RecoveryFlowTests"],
    "sharing": ["SharedVaultFlowTests"],
}


# Only known self-contained files qualify for narrow routing. New files,
# shared helpers and files such as ServerFlowTests with extensions run all.
LOCAL_UI_FILES = {f"app/HaloUITests/{name}.swift": group
                  for group, names in UI_GROUPS.items() for name in names}


SERVER_GROUPS = {"server", "directory", "recovery", "sharing"}
# Narrow only well-understood boundaries. Shared app and FFI changes run
# the ordinary UI regression groups. Account flows also run for server work.
PR_GROUPS = {
    ("crates/proto-ssh/", "crates/ssh-testserver/", "app/Halo/Sessions/Terminal"): {"sessions"},
    ("crates/proto-rdp/", "crates/rdp-testserver/", "crates/rdweb/", "app/Halo/RemoteApp/"): {"desktop"},
    ("crates/proto-vnc/", "crates/vnc-testserver/"): {"sessions", "desktop", "console"},
    ("crates/proto-pikvm/", "crates/pikvm-testserver/", "crates/h264/",
     "crates/proto-proxmox/", "crates/proxmox-testserver/"): {"console"},
    ("app/Halo/Graphics/", "app/Halo/Sessions/", "crates/session/"): {"sessions", "desktop", "console"},
    ("app/Halo/Vault/", "app/Halo/Credentials/", "app/Halo/Library/", "app/Halo/Sidebar/", "app/Halo/Inspector/",
     "app/Halo/Settings/", "app/Halo/Sync/"): {"other"},
    ("app/Halo/Server/Directory", "crates/server-ldap/"): {"directory"},
    ("app/Halo/Server/Recovery", "app/Halo/Server/LostKeys"): {"recovery"},
    ("app/Halo/Server/", "app/Halo/Core/Server", "crates/server", "crates/ffi/src/server",
     "crates/sync-http/"): SERVER_GROUPS,
}


def ui_groups(paths):
    all_groups = set(UI_GROUPS) | {"other"}
    selected = set()
    for path in paths or []:
        if path.startswith(("app/HaloTests/", "docs/", "site/")) or path in ("README.md", "PRIVACY.md"):
            continue
        if not path.startswith("app/HaloUITests/"):
            groups = next((groups for prefixes, groups in PR_GROUPS.items()
                           if path.startswith(prefixes)), None)
            if groups is None:
                return all_groups
            selected.update(groups)
            continue
        if path not in LOCAL_UI_FILES or not Path(path).is_file():
            return all_groups
        text = Path(path).read_text()
        # Any additional class could belong to the catch-all group.
        if (len(re.findall(r"\bclass\b", text)) != 1
                or re.findall(r"\bclass\s+(\w+)\s*:\s*XCTestCase\b", text) != [Path(path).stem]
                or re.search(r"\b(extension|struct|enum|protocol|actor|typealias)\b", text)
                or re.search(r"^(?!import |final class )[a-zA-Z@]", text, re.M)):
            return all_groups
        selected.add(LOCAL_UI_FILES[path])
    return selected or all_groups


def apple_suites(flags, paths=None):
    selected = ui_groups(paths) if "ui" in flags else set()
    suites = []
    if "unit" in flags:
        account_tests = any(p.startswith(("app/HaloTests/Server", "app/HaloTests/Backup",
                                          "app/HaloTests/MoveToServer", "app/HaloTests/TestSupport"))
                            for p in paths or [])
        suites.append({"name": "unit", "filters": "", "server": account_tests or bool(selected & SERVER_GROUPS)})
    if selected:
        excluded = ["-skip-testing:HaloTests"]
        for group, names in UI_GROUPS.items():
            excluded.extend(f"-skip-testing:HaloUITests/{name}" for name in names)
            if group in selected:
                filters = " ".join(f"-only-testing:HaloUITests/{name}" for name in names)
                suites.append({"name": group, "filters": filters, "server": group in SERVER_GROUPS})
        if "other" in selected:
            suites.append({"name": "other", "filters": " ".join(excluded), "server": False})
    return suites


def plan(paths, event, *, exhaustive=False):
    if exhaustive:
        paths = None
    flags, packages = select(paths)
    # Main runs all regressions on product changes. Publication stays scoped.
    if event != "pull_request" and flags & {"rust", "unit", "ui"}:
        flags.update(set(FLAGS) - {"desktop", "docker"})
        packages = "--workspace"
        paths = None
    suites = apple_suites(flags, paths)
    if exhaustive:
        # These checks skip on iPhone or compile only for macOS.
        suites.extend([
            {"name": "ipad", "server": False, "filters":
             "-only-testing:HaloUITests/LibraryFlowTests/testSidebarAddBesideSearch "
             "-only-testing:HaloUITests/LibraryFlowTests/testInspectorCollapseButton"},
            {"name": "mac-ui", "server": False, "filters": "-only-testing:HaloUITests/LibraryFlowTests"},
        ])
    return flags, packages, suites


if __name__ == "__main__":
    event = os.environ["EVENT"]
    exhaustive = event in ("schedule", "workflow_dispatch") or os.getenv("GITHUB_REF", "").startswith("refs/tags/")
    try:
        flags, packages, suites = plan(None if exhaustive else changed_files(), event, exhaustive=exhaustive)
    except (subprocess.CalledProcessError, IndexError, KeyError, ValueError, OSError) as error:
        print(f"Cannot scope changes ({error}), running full CI")
        flags, packages, suites = plan(None, event, exhaustive=exhaustive)
    print("Checks:", sorted(flags), packages)
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"all_arch={str(exhaustive).lower()}", file=output)
        print(f"halo_server={str(any(s['server'] for s in suites)).lower()}", file=output)
        if suites:
            for key, digest in native_keys():
                print(f"{key}_key={digest}", file=output)
        for flag in FLAGS:
            print(f"{flag}={str(flag in flags).lower()}", file=output)
        print(f"apple_suites={json.dumps(suites)}", file=output)
        print(f"packages={packages}", file=output)
