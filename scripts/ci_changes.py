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
# Files that only test builds compile: a crate's tests/, benches/ and examples/, and
# modules in src/ declared under #[cfg(test)]. They can't change what the app links.
TEST_ONLY = re.compile(r"crates/[^/]+/(?:(?:tests|benches|examples)/|src/(?:.+/)?(?:\w+_)?(?:tests|e2e)\.rs$)")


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
        fixtures = "crates/h264/tests/fixtures/" if "halo-pikvm-testserver" in deps else None
        tree = subprocess.check_output(["git", "ls-tree", "-r", "-z", "HEAD", "--", *paths, *filter(None, [fixtures])])
        digest = hashlib.sha256()
        for entry in tree.split(b"\0"):
            path = os.fsdecode(entry.partition(b"\t")[2])
            if not TEST_ONLY.match(path) or (fixtures and path.startswith(fixtures)):
                digest.update(entry + b"\0")
        yield name.split("-")[1], digest.hexdigest()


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
            elif TEST_ONLY.match(path):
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
    "desktop": ["RemoteDesktopFlowTests"],
    "screen": ["ScreenFlowTests"],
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
    ("crates/proto-vnc/", "crates/vnc-testserver/"): {"sessions", "desktop", "screen", "console"},
    ("crates/proto-pikvm/", "crates/pikvm-testserver/", "crates/h264/",
     "crates/proto-proxmox/", "crates/proxmox-testserver/"): {"console"},
    ("app/Halo/Graphics/", "app/Halo/Sessions/", "crates/session/"): {"sessions", "desktop", "screen", "console"},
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


# GitHub runs five macOS jobs at once and each one spends about five minutes booting
# a simulator, so groups share five runners, balanced by measured test time. The last
# one is the shortest: it waits for the macOS job to give up its slot.
RUNNERS = [
    ["desktop", "screen"],
    ["sessions", "console"],
    ["recovery", "other"],
    ["sharing", "directory"],
    ["unit", "server"],
]


MAC_UI_TESTS = {"app/HaloUITests/LibraryFlowTests.swift", "app/HaloUITests/UITestSupport.swift"}


def apple_suites(flags, paths=None):
    """One entry per simulator runner. Its phases run in order, each account flow on a fresh server."""
    selected = ui_groups(paths) if "ui" in flags else set()
    phases = {}
    if "unit" in flags:
        account_tests = any(p.startswith(("app/HaloTests/Server", "app/HaloTests/Backup",
                                          "app/HaloTests/MoveToServer", "app/HaloTests/TestSupport"))
                            for p in paths or [])
        phases["unit"] = {"filters": "-only-testing:HaloTests",
                          "server": paths is None or account_tests or bool(selected & SERVER_GROUPS)}
    for group in selected - {"other"}:
        phases[group] = {"filters": " ".join(f"-only-testing:HaloUITests/{name}" for name in UI_GROUPS[group]),
                         "server": group in SERVER_GROUPS}
    if "other" in selected:
        named = [name for names in UI_GROUPS.values() for name in names]
        phases["other"] = {"filters": " ".join(["-skip-testing:HaloTests"] + [
            f"-skip-testing:HaloUITests/{name}" for name in named]), "server": False}
    suites = []
    for runner in RUNNERS:
        names = [name for name in runner if name in phases]
        if names:
            suites.append({"name": "+".join(names), "phases": [{"name": n, **phases[n]} for n in names]})
    return suites


def plan(paths, event, *, exhaustive=False, tested=False):
    if exhaustive:
        paths = None
    flags, packages = select(paths)
    if tested:
        # The PR ran these checks on identical code. Publish, and rerun the Rust jobs
        # only to save dependency caches: a PR's own caches are invisible to other PRs.
        keep = {"desktop", "docker"}
        if paths is None or any(Path(p).name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml") for p in paths):
            keep = set(FLAGS) - {"unit", "ui"}
        flags &= keep
        return flags, packages if "rust" in flags else "", []
    suites = apple_suites(flags, paths)
    # These checks skip on iPhone.
    if exhaustive:
        suites.append({"name": "ipad", "phases": [{
            "name": "ipad", "server": False,
            "filters": "-only-testing:HaloUITests/LibraryFlowTests/testSidebarAddBesideSearch "
                       "-only-testing:HaloUITests/LibraryFlowTests/testInspectorCollapseButton"}]})
    # The macOS job tests the app it built, so these need no simulator and no artifact.
    # A PR that edits the Mac UI tests runs them; otherwise they wait for the nightly.
    mac = [{**phase, "name": "mac-unit"} for suite in suites for phase in suite["phases"] if phase["name"] == "unit"]
    if exhaustive or set(paths or []) & MAC_UI_TESTS:
        mac.append({"name": "mac-ui", "server": False, "filters": "-only-testing:HaloUITests/LibraryFlowTests"})
    if mac:
        suites.append({"name": "macos", "phases": mac})
    return flags, packages, suites


def apple_platforms(suites, *, all_arch=False, missing=()):
    """The Xcode builds to run: those the suites need, or those whose caches main lacks."""
    needed = set(missing) | {"macos" if suite["name"] == "macos" else "ios" for suite in suites}
    targets = {"ios": ["aarch64-apple-ios-sim"], "macos": ["aarch64-apple-darwin"]}
    if all_arch:
        targets["ios"].append("aarch64-apple-ios")
        targets["macos"].append("x86_64-apple-darwin")
    return {name: " ".join(targets[name]) for name in targets if name in needed}


def github(path):
    repo = os.environ["GITHUB_REPOSITORY"]
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/{path}"], text=True))


def passed(sha, event):
    runs = github(f"actions/workflows/ci.yml/runs?head_sha={sha}&event={event}&status=success")
    return runs["total_count"] > 0


def tested_in_pr(sha):
    """Whether a merged PR passed CI on exactly the files now on main."""
    tree = github(f"git/commits/{sha}")["tree"]["sha"]
    for pull in github(f"commits/{sha}/pulls"):
        head = pull["head"]["sha"]
        if pull["merged_at"] and github(f"git/commits/{head}")["tree"]["sha"] == tree:
            return passed(head, "pull_request")
    return False


def uncached_platforms(keys):
    """Platforms whose native outputs main's cache lacks. The toolchain part of a key
    is only known on the Mac, so match around it."""
    def cached(prefix, digest):
        found = github(f"actions/caches?ref=refs/heads/main&per_page=100&key={prefix}-")
        return any(c["key"].endswith(f"-{digest}") for c in found["actions_caches"])

    missing = set()
    for name, digest in keys.items():
        if name != "ffi":
            if not cached(f"server-v1-{name}", digest):
                missing.add("ios")
            continue
        for platform, target in (("ios", "sim"), ("macos", "mac")):
            if not cached(f"slice-v2-{target}", digest):
                missing.add(platform)
    return missing


def attempt(check, *args, default):
    """A failed lookup must only ever add work."""
    try:
        return check(*args)
    except (subprocess.CalledProcessError, KeyError, ValueError, OSError) as error:
        print(f"{check.__name__} failed ({error})")
        return default


def main():
    event, ref = os.environ["EVENT"], os.getenv("GITHUB_REF", "")
    sha = os.environ["HEAD_SHA"]
    exhaustive = event in ("schedule", "workflow_dispatch") or ref.startswith("refs/tags/")
    tested = event == "push" and ref == "refs/heads/main" and attempt(tested_in_pr, sha, default=False)
    missing = set()
    if event == "schedule" and attempt(passed, sha, "schedule", default=False):
        print("This commit already passed a nightly run")
        exhaustive, flags, packages, suites = False, set(), "", []
    else:
        try:
            paths = None if exhaustive else changed_files()
            flags, packages, suites = plan(paths, event, exhaustive=exhaustive, tested=tested)
            product = tested and select(paths)[0] & {"rust", "unit", "ui"}
        except (subprocess.CalledProcessError, IndexError, KeyError, ValueError, OSError) as error:
            print(f"Cannot scope changes ({error}), running full CI")
            tested = product = False
            flags, packages, suites = plan(None, event, exhaustive=exhaustive)
        if product:
            missing = attempt(uncached_platforms, dict(native_keys()), default={"ios", "macos"})
    platforms = apple_platforms(suites, all_arch=exhaustive, missing=missing)
    if tested:
        print("The merged PR passed CI on identical code. Native caches to build:", sorted(missing))
    print("Checks:", sorted(flags), packages)
    print("Apple runners:", [suite["name"] for suite in suites])
    server = bool(missing) or any(phase["server"] for suite in suites for phase in suite["phases"])
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"halo_server={str(server).lower()}", file=output)
        if platforms:
            for key, digest in native_keys():
                print(f"{key}_key={digest}", file=output)
        for flag in FLAGS:
            print(f"{flag}={str(flag in flags).lower()}", file=output)
        # Each platform's Rust targets, empty when its job isn't needed.
        for name in ("ios", "macos"):
            print(f"{name}_targets={platforms.get(name, '')}", file=output)
        mac = [suite for suite in suites if suite["name"] == "macos"]
        print(f"macos_suite={json.dumps(mac[0]) if mac else ''}", file=output)
        print(f"ios_suites={json.dumps([suite for suite in suites if suite not in mac])}", file=output)
        print(f"packages={packages}", file=output)


if __name__ == "__main__":
    main()
