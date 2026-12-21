"""Run with python3 -B scripts/test_ci_changes.py from the workspace root."""
from pathlib import Path
import re
import unittest
from unittest.mock import patch

from ci_changes import FLAGS, SERVER_GROUPS, UI_GROUPS, apple_suites, native_keys, plan, select


class RoutingTests(unittest.TestCase):
    def test_apple_suites(self):
        self.assertEqual(apple_suites({"apple_rust"}), [])
        self.assertEqual([s["name"] for s in apple_suites({"unit"})], ["unit"])
        paths = ["app/HaloTests/StoreTests.swift", "app/HaloUITests/SessionFlowTests.swift"]
        flags, _ = select(paths)
        self.assertCountEqual([s["name"] for s in apple_suites(flags, paths)],
                              ["unit", "sessions"])

    def test_ui_classes_run_once(self):
        classes = set()
        for path in Path("app/HaloUITests").glob("*.swift"):
            classes.update(re.findall(r"\bclass\s+(\w+)\s*:\s*XCTestCase\b", path.read_text()))
        self.assertTrue(classes)
        selected = []
        for suite in apple_suites({"ui"}):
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
            return [s["name"] for s in apple_suites({"ui"}, paths)]

        self.assertEqual(groups("ProxmoxFlowTests.swift"), ["console"])
        self.assertEqual(groups("SessionFlowTests.swift", "ScreenFlowTests.swift"), ["sessions", "desktop"])
        source = Path("app/HaloUITests/ProxmoxFlowTests.swift").read_text()
        for addition in ("    extension XCUIApplication {}",
                         "#if os(iOS)\n    final class NewFlowTests : XCTestCase {}\n#endif"):
            with patch.object(Path, "read_text", return_value=source + "\n" + addition):
                self.assertEqual(len(groups("ProxmoxFlowTests.swift")), len(UI_GROUPS) + 1)
        self.assertEqual(len(groups("UITestSupport.swift")), len(UI_GROUPS) + 1)

    def test_pr_scope_and_main_regressions(self):
        for path, expected in {
            "crates/proto-rdp/src/client.rs": {"unit", "desktop"},
            "app/Halo/Sidebar/NodeRows.swift": {"unit", "other"},
            "app/Halo/Sessions/TerminalController.swift": {"unit", "sessions"},
            "app/Halo/Graphics/TouchInput.swift": {"unit", "desktop", "sessions", "console"},
            "crates/desktop/src/main.rs": set(),
        }.items():
            with self.subTest(path=path):
                flags, _, suites = plan([path], "pull_request")
                self.assertEqual({s["name"] for s in suites}, expected)
                merged, packages, suites = plan([path], "push")
                self.assertEqual(packages, "--workspace")
                self.assertEqual(merged & {"desktop", "docker"}, flags & {"desktop", "docker"})
                self.assertEqual(suites, apple_suites(set(FLAGS)))
        self.assertEqual(plan(["README.md"], "push"), (set(), "", []))

    def test_full_suite_isolates_accounts(self):
        for event in ("schedule", "workflow_dispatch", "push"):
            flags, packages, suites = plan(["README.md"], event, exhaustive=True)
            self.assertEqual({s["name"] for s in suites},
                             set(UI_GROUPS) | {"unit", "other", "ipad", "mac-ui"})
            self.assertEqual(flags, set(FLAGS))
            self.assertEqual(packages, "--workspace")
            self.assertEqual({s["name"] for s in suites if s["server"]}, SERVER_GROUPS | {"unit"})
        _, _, suites = plan(["app/HaloTests/ServerAccountTests.swift"], "pull_request")
        self.assertTrue(suites[0]["server"])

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
