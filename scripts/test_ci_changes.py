"""Run with python3 -B scripts/test_ci_changes.py from the workspace root."""
import unittest

from ci_changes import FLAGS, select


class RoutingTests(unittest.TestCase):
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
