# Rust toolchain and CI maintenance

The workspace minimum is Rust 1.94. CI checks the committed dependency graph with
1.94.0, all targets and all features. IronRDP at locked revision `e899a826`
declares 1.94 and `sspi` declares 1.93; advertising 1.89 was incorrect. Do not
update dependencies merely to change the minimum. The separate stable job keeps
formatting, Clippy, tests and rustdoc coverage on the current development compiler.
`rust-toolchain.toml` intentionally remains stable.

All workspace members inherit the root lint policy. The initial set checks ignored
must-use results, unsafe API safety documentation and broken rustdoc links.
CI promotes warnings to errors. `scripts/check-rust-policy.py` checks member
inheritance and the CI/MSRV agreement, including the server Dockerfile's `rust:` builder image. Add lints only after resolving their findings;
do not enable all of pedantic or suppress it wholesale. `unsafe_op_in_unsafe_fn`
is deferred: enabling it exposes eight existing raw-pointer operations in the FFI
framebuffer API. Review those alongside the functional FFI changes before rollout. The `key_between` error
contract and `Framebuffer::new` panic contract are documented first. Broader
Errors/Panics documentation remains incremental work under #53: the reviewed
baseline had hundreds of diagnostics. Functional PRs should land before this
maintenance PR; resolve any documentation overlap against their final behavior.

## Which checks run

The GitHub CI workflow compares each PR with its merge base and each push
to main with the previous tip. Renames count as a deletion and an addition.
A missing base, unknown path, CI change, Cargo manifest or lockfile selects
all standard checks.

- PRs run Rust checks for changed crates and their downstream consumers,
  including direct consumers of test dependencies. Integration tests,
  examples, benches and test-only modules under `src/` (`*_tests.rs`, `*_e2e.rs`,
  `tests.rs`) stay local to their crate and don't rebuild the app. Formatting checks
  the workspace.
- App source changes run unit tests and the UI groups for affected areas.
  For example, terminal changes select sessions and RDP changes select desktop.
  Mixed areas combine their groups. Shared code and unknown UI helpers select
  all groups. Changes confined to unit tests or UI tests select just that suite.
- Pushes to main select checks the same way. When the push merges a PR that
  passed CI and main now has exactly that PR's files, the tests are skipped.
  Desktop packaging and server image publication still follow their own build
  inputs and run only on pushes to main.
- After a skipped run, main still refills caches, because a PR's caches are
  invisible to other PRs. It builds any native output main's cache lacks, and
  runs the Rust jobs when a manifest or the lockfile changed.
- A PR that edits `LibraryFlowTests.swift` or `UITestSupport.swift` also runs the Mac
  sidebar UI checks, which otherwise wait for the nightly.
- Nightly at 08:17 UTC, manual dispatches and `v*` tags run every check, plus iOS
  device and Intel Mac builds and iPad and Mac sidebar UI checks. This is where
  a break outside a PR's selected areas shows up. A nightly run is skipped when
  one already passed on the same commit.
- Markdown documentation alone needs no application build. Text contracts
  under docs can feed FFI tests. The site uses the separate Pages workflow.

Run `python3 -B scripts/test_ci_changes.py` from the root with Python 3.11+
to check routing. To replay a merge, run
`EVENT=push BASE_SHA=HEAD^1 HEAD_SHA=HEAD GITHUB_OUTPUT=/dev/null python3 scripts/ci_changes.py`.

## Apple build and test jobs

Apple Rust tests run alongside separate iOS and macOS builds. Each builds only its
own slice: arm64 Simulator or arm64 Mac, plus device or Intel in exhaustive runs.
Local builds without flags keep all four targets. `--ci target...` assembles just
those targets and assumes a clean checkout with matching restored files in `build/native`.

Each architecture and test server has its own cache keyed by toolchain,
SDKs, workspace manifests, lockfile and transitive build inputs. Generated
bindings travel with each build's first slice. Keep `native_keys` in sync with
new inputs outside Cargo, and bump the workflow cache version when build
settings change, along with the matching prefix in `uncached_platforms`. Only
main saves Cargo dependency caches: they are large, and the repository's 10 GB
limit evicts main's caches when PRs save their own.
Swift package sources are cached separately using the XcodeGen spec.

Each platform builds once. The macOS job then tests the app it built, on the same
runner. A one-day artifact carries the iOS test bundles and servers to separate
hosted runners, which don't wait for macOS. Rerun the build if it expires. GitHub
runs five macOS jobs at once and each spends about five minutes booting a simulator, so
`RUNNERS` in `scripts/ci_changes.py` packs the groups onto five runners, balanced
by measured test time. `scripts/ci-apple-tests.sh` runs a runner's groups in order
and continues past a failed one. Sessions, desktop and console tests keep each
class together because tests rotate certificates and count log entries. Each
platform's unit tests and the four account flows get a fresh Halo server to isolate account
mutations. New UI classes join the catch-all group. The required `apple` check
verifies every selected job.

The Linux Rust job uses [nextest](https://nexte.st) to run test programs in parallel,
with doc tests separately. The Mac job keeps `cargo test`: one program holds most of
its tests, and nextest's process per test made it slower. Both work locally.

Most UI tests create a vault directly through the debug app in a fresh UUID
directory with Keychain disabled. `VaultFlowTests` still drives onboarding,
recovery confirmation, locking and unlocking through the UI.

## Gitea artifact evidence

On November 5, 2026 the server API reports Gitea 1.27.3. The macOS job in
[run 65706](https://github.com/angel12/haloremotedesktop/actions/runs/65706)
reports runner `runner-01(version:v3.3.1)` and resolves
`actions/upload-artifact@v3` to `ff15f0306b3f739f7b6fd43fb5d26cd321bd4de5`.
Its failure-only upload selected 965 files, then timed out repeatedly on the
`/api/actions_pipeline/_apis/pipelines/workflows/65706/artifacts/.../upload`
endpoint. It reported zero bytes uploaded and 965 failed items; the authenticated
run-artifacts API returned an empty list. This is an observed upload failure,
not evidence of an unsupported action protocol. No downloadable archive from
that run exists to inspect.

Retain v3 until a replacement has been validated on this deployment. GitHub's
retirement policy alone does not establish Gitea incompatibility. Production
keeps `failure()` and the absolute `/Users/runner/ci/halo/build` paths: tests run
outside the action checkout. Production retention still uses the deployment/action
default; this change does not shorten diagnostic availability.

The manual `artifact-probe.yml` workflow uses the macOS runner, an isolated
absolute temporary directory, a tiny synthetic `.xcresult` tree and server log.
It deliberately fails before uploading, then downloads and compares paths and
bytes. The run is **expected to remain failed**; inspect the upload, download and
comparison steps separately. Probe artifacts request one-day retention. Missing
files are an error. No Xcode build, live server, or simulator is involved.

After dispatching it once, record server/runner versions and resolved action SHAs
from the logs, then use the authenticated run-artifacts API to download the ZIP
and inspect its contents as well. Do not regard a successful upload step alone
as completion. Investigate runner-to-artifact-endpoint connectivity if the same
timeout recurs. #70 stays open until that controlled round trip and authenticated
archive inspection succeed. Do not repeatedly rerun the expensive application CI
suite to test artifact transport.
