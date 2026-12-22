"""Run with python3 -B scripts/test_ci_changes.py from the workspace root."""
from pathlib import Path
import re
import unittest
from unittest.mock import patch

import ci_changes
from ci_changes import (FLAGS, RUNNERS, SERVER_GROUPS, UI_GROUPS, apple_platforms, apple_suites,
                        native_keys, plan, select, tested_in_pr, uncached_platforms)

ALL_GROUPS = set(UI_GROUPS) | {"other"}


def phases(suites):
    return {phase["name"]: phase for suite in suites for phase in suite["phases"]}


class RoutingTests(unittest.TestCase):
    def test_apple_suites(self):
        self.assertEqual(apple_suites({"apple_rust"}), [])
        self.assertEqual(list(phases(apple_suites({"unit"}))), ["unit"])
        paths = ["app/HaloTests/StoreTests.swift", "app/HaloUITests/SessionFlowTests.swift"]
        flags, _ = select(paths)
        self.assertCountEqual(phases(apple_suites(flags, paths)), ["unit", "sessions"])

    def test_runners(self):
        suites = apple_suites({"unit", "ui"})
        self.assertEqual([[p["name"] for p in s["phases"]] for s in suites], RUNNERS)
        self.assertLessEqual(len(suites), 5)  # GitHub's concurrent macOS jobs
        self.assertCountEqual([g for r in RUNNERS for g in r], ALL_GROUPS | {"unit"})
        # The workflow fetches the macOS bundles when the first phase is unit.
        for suite in suites:
            self.assertNotIn("unit", [p["name"] for p in suite["phases"][1:]])
        for phase in phases(suites).values():
            self.assertTrue(phase["filters"])

    def test_platforms(self):
        def names(*args, **kwargs):
            return [p["name"] for p in apple_platforms(*args, **kwargs)]
        self.assertEqual(names(apple_suites({"ui"})), ["ios"])
        self.assertEqual(names(apple_suites({"unit"})), ["ios", "macos"])
        self.assertEqual(names([]), [])
        self.assertEqual(names([], missing={"macos"}), ["macos"])
        targets = " ".join(p["targets"] for p in apple_platforms(plan(None, "schedule", exhaustive=True)[2],
                                                                 all_arch=True))
        self.assertEqual(len(set(targets.split())), 4)

    def test_ui_classes_run_once(self):
        classes = set()
        for path in Path("app/HaloUITests").glob("*.swift"):
            classes.update(re.findall(r"\bclass\s+(\w+)\s*:\s*XCTestCase\b", path.read_text()))
        self.assertTrue(classes)
        selected = []
        for suite in phases(apple_suites({"ui"})).values():
            only = set(re.findall(r"-only-testing:HaloUITests/(\w+)", suite["filters"]))
            skip = set(re.findall(r"-skip-testing:HaloUITests/(\w+)", suite["filters"]))
            if not only:
                self.assertIn("-skip-testing:HaloTests", suite["filters"])
            group = (only or classes) - skip
            self.assertTrue(group)
            selected.extend(group)
        self.assertCountEqual(selected, classes)

    def test_ui_only_changes(self):
        def groups(*files):
            paths = ["app/HaloUITests/" + name for name in files]
            return list(phases(apple_suites({"ui"}, paths)))

        self.assertEqual(groups("ProxmoxFlowTests.swift"), ["console"])
        self.assertCountEqual(groups("SessionFlowTests.swift", "ScreenFlowTests.swift"), ["sessions", "desktop"])
        source = Path("app/HaloUITests/ProxmoxFlowTests.swift").read_text()
        for addition in ("    extension XCUIApplication {}",
                         "#if os(iOS)\n    final class NewFlowTests : XCTestCase {}\n#endif"):
            with patch.object(Path, "read_text", return_value=source + "\n" + addition):
                self.assertEqual(len(groups("ProxmoxFlowTests.swift")), len(UI_GROUPS) + 1)
        self.assertEqual(len(groups("UITestSupport.swift")), len(UI_GROUPS) + 1)

    def test_pr_and_main_scope(self):
        for path, expected in {
            "crates/proto-rdp/src/client.rs": {"unit", "desktop"},
            "app/Halo/Sidebar/NodeRows.swift": {"unit", "other"},
            "app/Halo/Sessions/TerminalController.swift": {"unit", "sessions"},
            "app/Halo/Graphics/TouchInput.swift": {"unit", "desktop", "sessions", "console"},
            "crates/desktop/src/main.rs": set(),
        }.items():
            with self.subTest(path=path):
                scoped = plan([path], "pull_request")
                self.assertEqual(set(phases(scoped[2])), expected)
                self.assertEqual(plan([path], "push"), scoped)
        self.assertEqual(plan(["README.md"], "push"), (set(), "", []))

    def test_tested_merge_only_publishes(self):
        for path, expected in {
            "app/HaloTests/StoreTests.swift": set(),
            "crates/ffi/src/lib.rs": {"desktop"},
            "crates/desktop/src/main.rs": {"desktop"},
            "crates/server/src/main.rs": {"docker"},
        }.items():
            self.assertEqual(plan([path], "push", tested=True), (expected, "", []), path)
        flags, packages, suites = plan(["Cargo.lock"], "push", tested=True)
        self.assertEqual((flags, packages, suites), (set(FLAGS) - {"unit", "ui"}, "--workspace", []))

    def test_tested_in_pr(self):
        def lookup(tree="t1", merged="2026-12-21T00:00:00Z", runs=1):
            answers = {"git/commits/main": {"tree": {"sha": "t1"}},
                       "git/commits/head": {"tree": {"sha": tree}},
                       "commits/main/pulls": [{"head": {"sha": "head"}, "merged_at": merged}],
                       "actions/workflows/ci.yml/runs?head_sha=head&event=pull_request&status=success":
                           {"total_count": runs}}
            with patch.object(ci_changes, "github", side_effect=answers.__getitem__):
                return tested_in_pr("main")
        self.assertTrue(lookup())
        self.assertFalse(lookup(tree="t2"))
        self.assertFalse(lookup(merged=None))
        self.assertFalse(lookup(runs=0))

    def test_uncached_platforms(self):
        def missing(*cached):
            def answer(path):
                prefix = path.split("&key=")[1]
                return {"actions_caches": [{"key": k} for k in cached if k.startswith(prefix)]}
            with patch.object(ci_changes, "github", side_effect=answer):
                return uncached_platforms({"ffi": "f1", "ssh": "s1"})
        full = ("slice-v2-sim-xcode-f1", "slice-v2-mac-xcode-f1", "server-v1-ssh-xcode-s1")
        self.assertEqual(missing(*full), set())
        self.assertEqual(missing(*full[1:]), {"ios"})
        self.assertEqual(missing("slice-v2-mac-xcode-f0", full[0], full[2]), {"macos"})
        self.assertEqual(missing(*full[:2]), {"ios"})

    def test_cache_prefixes_match_the_workflow(self):
        workflow = Path(".github/workflows/ci.yml").read_text()
        for name in ("slice-v2-mac", "slice-v2-sim", *(f"server-v1-{k}" for k, _ in native_keys() if k != "ffi")):
            self.assertIn(f"key: {name}-${{{{ steps.toolchain", workflow)

    def test_full_suite_isolates_accounts(self):
        for event in ("schedule", "workflow_dispatch", "push"):
            flags, packages, suites = plan(["README.md"], event, exhaustive=True)
            self.assertEqual(set(phases(suites)), ALL_GROUPS | {"unit", "ipad", "mac-ui"})
            self.assertEqual(flags, set(FLAGS))
            self.assertEqual(packages, "--workspace")
            self.assertEqual({n for n, p in phases(suites).items() if p["server"]}, SERVER_GROUPS | {"unit"})
        _, _, suites = plan(["app/HaloTests/ServerAccountTests.swift"], "pull_request")
        self.assertTrue(phases(suites)["unit"]["server"])

    def test_editing_the_mac_ui_tests_runs_them(self):
        for name, runs in (("LibraryFlowTests", True), ("UITestSupport", True), ("SharedVaultFlowTests", False)):
            _, _, suites = plan([f"app/HaloUITests/{name}.swift"], "pull_request")
            self.assertEqual("mac-ui" in phases(suites), runs, name)
            self.assertNotIn("ipad", phases(suites))
            self.assertEqual("macos" in {p["name"] for p in apple_platforms(suites)}, runs, name)

    def test_native_inputs(self):
        # Model a change to a tracked path without touching the checkout.
        def keys(changed):
            def tree(args):
                return b"new" if any(changed.startswith(p + "/") or changed == p
                                     for p in args[args.index("--") + 1:]) else b"old"
            with patch("ci_changes.subprocess.check_output", side_effect=tree):
                return dict(native_keys())

        baseline = keys("app/Halo/RootView.swift")
        for path, expected in {
            "crates/desktop/src/main.rs": set(),
            "crates/server/src/main.rs": {"server"},
            "crates/ffi/src/lib.rs": {"ffi"},
            "crates/h264/tests/fixtures/solid-320x240.h264": {"ffi", "pikvm"},
            "Cargo.lock": set(baseline),
        }.items():
            updated = keys(path)
            self.assertEqual({k for k in baseline if baseline[k] != updated[k]}, expected, path)

    def test_cross_crate_fixtures(self):
        flags, args = select(["crates/h264/tests/fixtures/solid-320x240.h264"])
        self.assertTrue({"unit", "ui", "pikvm"} <= flags)
        self.assertIn("-p halo-pikvm-testserver", args)
        _, args = select(["crates/proto-ssh/tests/fixtures/ed25519_enc"])
        self.assertIn("-p halo-ffi", args)

    def test_non_rust(self):
        for path, expected in {
            "docs/server/README.md": set(),
            "site/index.html": set(),
            ".github/workflows/pages.yml": set(),
            "app/HaloTests/StoreTests.swift": {"unit"},
            "app/HaloUITests/Login.swift": {"ui"},
            "app/Halo/View.swift": {"unit", "ui"},
            "app/project.yml": {"unit", "ui", "msrv", "notices"},
            "packaging/linux/icons/halo-64.png": {"desktop"},
            "Dockerfile": {"docker", "msrv"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(select([path]), (expected, ""))

    def test_mixed_and_test_only(self):
        flags, args = select(["app/HaloTests/A.swift", "crates/sync-http/tests/driver.rs"])
        self.assertEqual(flags, {"unit", "msrv", "rust"})
        self.assertEqual(args, "-p halo-sync-http")

    def test_server_is_a_dev_dependency_of_ffi(self):
        flags, args = select(["crates/server/src/main.rs"])
        self.assertEqual(flags, {"msrv", "rust", "docker", "apple_rust"})
        self.assertIn("-p halo-ffi", args)

    def test_desktop(self):
        self.assertEqual(select(["crates/desktop/src/main.rs"]),
                         ({"msrv", "rust", "desktop"}, "-p halo-desktop"))

    def test_transitive_dependencies_and_capture(self):
        flags, args = select(["crates/proto-rdp/src/lib.rs"])
        self.assertEqual(flags, {"msrv", "rust", "rdp", "desktop", "apple_rust", "unit", "ui"})
        self.assertIn("-p halo-session", args)
        self.assertIn("-p halo-desktop", args)

    def test_shared_release_dependency(self):
        flags, _ = select(["crates/core-vault/src/lib.rs"])
        self.assertTrue({"docker", "desktop", "unit", "ui"} <= flags)

    def test_full_fallback(self):
        for paths in (None, ["unknown"], ["Cargo.lock"], ["crates/ffi/Cargo.toml"]):
            self.assertEqual(select(paths), (set(FLAGS), "--workspace"))


if __name__ == "__main__":
    unittest.main()
