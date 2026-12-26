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
