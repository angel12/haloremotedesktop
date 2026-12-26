# Halo

Halo is a remote desktop and terminal manager for macOS, iPad and iPhone. It keeps
your computers, folders and credentials in an encrypted vault and opens each
connection in its own tab.

The core is written in Rust: the data model, the encrypted vault, a SQLite store,
sync logic, session state machines and the protocol clients. The SwiftUI app talks to
the core through [UniFFI](https://mozilla.github.io/uniffi-rs/) bindings.

Vaults can stay on one device, sync through iCloud (Apple only), or live on a
self-hosted [Halo server](#halo-server), which syncs them between the Apple and
desktop apps and lets a team share vaults with end-to-end encryption.

## Connection types

| Type | Crate | Notes |
|---|---|---|
| SSH | `proto-ssh` | Host-key check, password and key sign-in, PTY shell. The terminal is [SwiftTerm](https://github.com/migueldeicaza/SwiftTerm). |
| VNC / Apple Screen Sharing | `proto-vnc` | RFB, including Apple Screen Sharing's ARD sign-in. |
| RDP | `proto-rdp` | Built on IronRDP: TLS with certificate pinning, NLA sign-in. |
| Proxmox VE console | `proto-proxmox` | API token sign-in; a guest's VNC console over Proxmox's WebSocket. |
| GL.iNet / PiKVM | `proto-pikvm` | kvmd's control and media WebSockets, as on a GL.iNet Comet (kvmd 4.82); H.264 video. |

## Repository layout

```
crates/            Rust workspace (see Cargo.toml for the member list)
  core-model       Nodes, credentials, inheritance, schema versions
  core-vault       Vault header, key derivation (Argon2), sealed records, Recovery Key
  core-store       SQLite store, repository, snapshots and backups
  core-sync        Sync logic without I/O: hybrid logical clocks, per-field merge
  session          One task per open connection, event stream, prompts, reconnects
  proto-*          Protocol clients: ssh, vnc, rdp, proxmox, pikvm
  tls              TLS for the RDP and Proxmox clients
  framebuffer      Shared BGRA8 framebuffer between decoder and GPU
  h264             H.264 parsing and decoding (VideoToolbox on Apple platforms)
  bounded-queue    Nonblocking admission queue for duplex protocols
  rdweb            RD Web Access feeds: RemoteApp and desktop lists, .rdp files
  server           The Halo server (halo-server): API, web admin, backups, CLI
  server-api       Wire types of the server's /api/v1, shared with the client
  server-auth      Password hashes, TOTP, tokens, sign-in throttling
  server-ldap      LDAP / Active Directory client for directory sign-in
  sync-http        The apps' client for a Halo server and its sync loops
  vault-log        Signed membership log of a shared vault
  *-testserver     Test-only servers for each protocol and the Halo server (never shipped)
  ffi              UniFFI bindings (halo-ffi) and the uniffi-bindgen binary
  desktop          The Linux and Windows app (iced), linking halo-ffi directly
app/               SwiftUI app for macOS, iOS and iPadOS
  project.yml      XcodeGen spec (targets Halo, HaloTests, HaloUITests)
  Halo/            App sources
  HaloTests/       Unit tests
  HaloUITests/     UI tests
scripts/           Build, archive and CI helper scripts
docs/              CI notes, beta release and readiness, specs, plans, manual checklists
design/            App icon source
```

## Requirements

- Rust: the minimum supported version is 1.94 (`rust-version` in `Cargo.toml`);
  `rust-toolchain.toml` selects stable with rustfmt and clippy.
- The app: macOS with Xcode 26 (deployment target macOS 26.0 / iOS 26.0),
  [XcodeGen](https://github.com/yonaskolb/XcodeGen), and the Rust targets
  `aarch64-apple-ios`, `aarch64-apple-ios-sim`, `aarch64-apple-darwin` and
  `x86_64-apple-darwin`.

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin
```

## Rust: build and test

These are the commands the `rust` CI job runs:

```bash
cargo fmt --all --check
```

```bash
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
```

```bash
cargo test --workspace --locked
```

On macOS, raise the shell's open-file limit first (`ulimit -n 4096`): the FFI's server tests run in-process Halo and LDAP servers in parallel, and the default limit of 256 isn't enough.

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
```

The `msrv` job checks the workspace on Rust 1.94.0 and runs a policy script that
confirms every member inherits the workspace lints and MSRV (Python 3.11+):

```bash
python3 scripts/check-rust-policy.py
```

```bash
cargo +1.94.0 check --workspace --all-targets --all-features --locked
```

The RDP, Proxmox and PiKVM crates also have an optional `capture` feature
(recording and replaying sessions against the test servers), which CI tests
separately, for example:

```bash
cargo test -p halo-proto-rdp --features capture --test capture
```

See [docs/rust-ci.md](docs/rust-ci.md) for the toolchain and lint policy.

## App: build and test

1. Build `HaloCore.xcframework` and the generated Swift bindings
   (`target/xcframework/` and `app/Generated/halo_ffi.swift`):

   ```bash
   scripts/build-xcframework.sh
   ```

2. Generate the Xcode project:

   ```bash
   xcodegen generate --spec app/project.yml
   ```

3. Start the local test servers (see below); the session and UI tests connect to them.

4. Run the tests. macOS unit tests, signed ad hoc as in CI:

   ```bash
   xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
   ```

   iOS Simulator unit and UI tests (pick a simulator you have installed):

   ```bash
   xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -only-testing:HaloTests -only-testing:HaloUITests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
   ```

SwiftTerm compiles a Metal shader; since Xcode 26 the Metal toolchain is a separate
download (`xcodebuild -downloadComponent MetalToolchain`).

Signed builds for daily use and TestFlight go through `scripts/archive.sh`; see
[docs/beta-release.md](docs/beta-release.md).

## Desktop app (Linux, Windows): build and run

`crates/desktop` is an [iced](https://iced.rs) app over the same `halo-ffi` API the
SwiftUI app uses, linked as a Rust library.

- Vaults: create, unlock, rename, change the passphrase or Recovery Key, backups and
  snapshots, remove, and auto-lock after a few minutes without use.
- Library: folders, computers and their connections, edited through the core's
  inspector model; saved credentials and SSH keys; search, favorites, a Trash, and
  moving or copying between vaults.
- Connections, each in a tab: SSH (a terminal built on `alacritty_terminal`), RDP (with
  sound, through cpal), VNC, Screen Sharing, Proxmox VE consoles (with a guest picker)
  and GL.iNet / PiKVM (H.264, see below). A remote screen is drawn with wgpu from the
  session's framebuffer, with the remote pointer, and redrawn only when a frame arrives.
- Remote screens have a toolbar: Send Keys (Ctrl+Alt+Del, the Windows key and others
  the desktop would keep), fit or actual size, full screen (F11), Proxmox power
  controls, and typing the clipboard into a KVM. RDP follows the connection's
  resolution and scaling settings.
- Tabs come back, disconnected, on the next launch. Ctrl+Page Up and Page Down switch
  tabs, Ctrl+Shift+W closes one, and reconnects retry when the network changes.
- Sync through a Halo server: sign in (with a one-time code, or setting up an
  authenticator for a directory account), set up or unlock the key pair with the Halo
  passphrase or Recovery Key, and create server vaults. The account page changes the
  password and passphrase, makes a new Recovery Key and shows the account's activity.
  iCloud is Apple-only.
- Shared vaults: a vault's Members page lists who has it and how, compares
  fingerprints (digits and QR codes), and lets Managers add, change and remove people
  and directory group rules, share single credentials, switch admin recovery and
  re-add members whose keys were reset. It also has the vault's history, the sign-ins
  saved for you ("Save for me" on the connect prompt), and Leave. Viewers see the
  library read-only.
- Recovery: Recovery admins set up or replace the server's Recovery Key, share it with
  other admins and approve or deny requests; someone who lost both their passphrase and
  Recovery Key asks for recovery from the unlock screen, and their vaults come back
  once an admin approves.

Settings › Remember Vault Keys, on by default, keeps vault keys in the system keyring
(Secret Service on Linux, Credential Manager on Windows), so vaults unlock by
themselves at launch. Turn it off to type the passphrase each time instead.

Building it on Linux needs ALSA's headers (`libasound2-dev` on Debian and Ubuntu,
`alsa-lib` on Arch) and a C++ compiler for OpenH264.

```bash
cargo run -p halo-desktop
```

Its data lives in `~/.local/share/halo` on Linux. For a throwaway run, point it at
another folder and leave the keyring alone:

```bash
HALO_DATA_DIR=/tmp/halo-try HALO_NO_KEYRING=1 cargo run -p halo-desktop
```

`HALO_MUTE=1` keeps RDP sound off (`test-rdpd` plays a test tone), and
`HALO_DEBUG_EVENTS=1` prints session event names, lengths and prompt acceptance to stderr.

H.264 (GL.iNet / PiKVM) is decoded by the first of these that works:

1. Cisco's prebuilt OpenH264, if `HALO_OPENH264_LIB` names one (such as
   `libopenh264-2.7.0-linux64.8.so` from `ciscobinary.openh264.org`). It loads only if
   its SHA-256 is one of Cisco's published 2.6.0 or 2.7.0 builds.
2. On Linux, the system's FFmpeg (`libavcodec` 58–63, FFmpeg 4–9), loaded at run time:
   Halo doesn't link or ship it. A distribution whose FFmpeg has no H.264 (Fedora's
   default) falls through to the next. `HALO_H264_DECODER=openh264` skips it.
3. OpenH264 compiled into the app.

H.264 is covered by patents, whatever the code's license: Cisco's patent license
applies only to its own binaries, and a distribution's FFmpeg is the distribution's
call. The `halo-h264` tests check FFmpeg and Cisco's library decode exactly as the
built-in code does; the FFmpeg tests skip without FFmpeg, and Cisco's run when
`HALO_OPENH264_LIB` is set:

```bash
HALO_OPENH264_LIB=/path/to/libopenh264-2.7.0-linux64.8.so cargo test -p halo-h264
```

### Installing on Linux

`scripts/install-linux.sh` installs the release binary with its `.desktop` entry
(app ID `com.spencermcguire.halord`), icons, AppStream metadata and third-party
notices (`crates/desktop/ThirdPartyNotices.txt`, written by
`scripts/third-party-notices.py` with the Apple app's). For one user:

```bash
cargo build --release --locked -p halo-desktop
scripts/install-linux.sh --prefix ~/.local
```

On Arch, `packaging/linux/arch/PKGBUILD` builds the main branch as `halo-desktop-git`
(`makepkg -si` in that folder). `scripts/package-deb.sh` builds a `.deb` for Debian and
Ubuntu (it needs `dpkg-deb`, and `dpkg-dev` for versioned dependencies). On pushes to
main, CI's `desktop` job uploads both a `.deb` and a tarball of `bin/` and `share/`
(`tar -xf halo-….tar.gz -C ~/.local`). The icons in
`packaging/linux/icons` and the window icon `crates/desktop/assets/icon-64.rgba`
(raw 64×64 RGBA) are the Mac app icon resized:

```bash
src=app/Halo/Resources/Assets.xcassets/AppIcon.appiconset/mac-512@2x.png
for s in 16 24 32 48 64 128 256 512; do
  magick $src -filter Lanczos -resize ${s}x$s -strip PNG32:packaging/linux/icons/halo-$s.png
done
magick $src -filter Lanczos -resize 64x64 -depth 8 RGBA:crates/desktop/assets/icon-64.rgba
```

## Halo server

`halo-server` (`crates/server`) keeps server vaults in sync between devices and is
what makes shared vaults possible. It stores only encrypted vaults: keys are made and
kept on the devices, and an admin can't read a vault. It provides:

- `/api/v1` for the apps (wire types in `server-api`; the apps' client is
  `sync-http`, linked into `halo-ffi`) and a WebSocket hub that pushes changes.
- A web admin at `<public_url>/admin`: users and invites, devices, vaults, session
  settings, backups, the audit log and directory (LDAP / Active Directory) sign-in.
  Every account signs in with a password and an authenticator (TOTP) code.
- Shared vaults with roles and a signed membership log (`vault-log`), and optional
  organisational recovery through Recovery admins and a break-glass code.
- SQLite storage with migrations on start, nightly backups, and a hash-chained audit
  log that is also written to stdout as JSON lines.

It ships as a Docker image (`linux/amd64`), built from the [Dockerfile](Dockerfile)
and pushed by CI's `docker` job to `ghcr.io/angel12/halo-server`.
To run it, copy [docker-compose.example.yml](docker-compose.example.yml), start it,
set `public_url` in `/data/config.toml`, and open the setup link from the log.
[docs/server/README.md](docs/server/README.md) covers setup, configuration, backups and
restores, the audit log, recovery and upgrades;
[docs/server/nginx-proxy-manager.md](docs/server/nginx-proxy-manager.md) covers the
reverse proxy.

The binary's commands, all taking the data directory (`config.toml`, `halo.db`,
`backups/`) from `--data`, else `$HALO_DATA`, else `/data`:

```
halo-server [--data <dir>] [serve | backup <path> | restore <backup> | reset-admin <username> | audit verify | healthcheck | version]
```

To try it locally without Docker (it listens on `0.0.0.0:8080` and logs a setup link):

```bash
cargo run -p halo-server -- --data /tmp/halo-server serve
```

For the app's server tests there is a seeded, test-only server on `127.0.0.1`:
`test-halo-server` (`crates/server-testserver`, port 8787, codes on 8788), with
users `ada`, `bea` and `cy` and a directory (LDAP) beside it. Its credentials are fixed
and public; see the top of `crates/server-testserver/src/lib.rs`.

```bash
cargo run -p halo-server-testserver --bin test-halo-server
```

## Local test servers

Each protocol has a test-only server crate. The `apple` CI job builds their binaries
and starts them on localhost before the app tests (the iOS Simulator shares the Mac's
network):

```bash
cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd -p halo-rdp-testserver --bin test-rdpd -p halo-proxmox-testserver --bin test-pved -p halo-pikvm-testserver --bin test-kvmd
```

| Binary | Serves | Port | Other ports |
|---|---|---|---|
| `test-sshd` | SSH | 2222 | |
| `test-vncd` | VNC | 5959 | 5960: log the UI tests read |
| `test-rdpd` | RDP | 3390 | 3391: log; 3392 rotates its certificate |
| `test-pved` | Proxmox VE API | 8007 | 8008: log; 8009 rotates its certificate |
| `test-kvmd` | GL.iNet / PiKVM kvmd | 8443 | 8444: log; 8445 switches its video signal |

```bash
mkdir -p build
target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
target/debug/test-vncd --port 5959 > build/test-vncd.log 2>&1 &
target/debug/test-rdpd --port 3390 > build/test-rdpd.log 2>&1 &
target/debug/test-pved --port 8007 > build/test-pved.log 2>&1 &
target/debug/test-kvmd --port 8443 > build/test-kvmd.log 2>&1 &
```

Don't probe the certificate-rotation or video-signal ports: connecting to them
changes the server's state. The Rust tests don't need these binaries; they start the
same servers in-process.

## CI

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs on every pull request and on
pushes to `main`. [Changed paths and dependencies](docs/rust-ci.md#which-checks-run)
select the checks. `main` skips the ones a merged PR already passed on identical code.
Nightly runs, manual runs and `v*` tags run everything, build device and Intel slices
and check the iPad and Mac sidebar. All jobs use GitHub-hosted runners.

- `msrv` (Linux): the policy script and `cargo check` on Rust 1.94.0.
- `rust` (Linux): fmt, clippy, tests, rustdoc, and the `capture` feature tests.
- `apple` checks the selected Apple jobs. Rust tests and the iOS and macOS builds run in
  parallel on `xcode-27`. Unit and UI test groups share those builds on up to five runners.
- `desktop` (Linux, pushes to `main` only): the Linux desktop app's `.deb` and tarball.
- `docker` (Linux, pushes to `main` only, after `msrv` and `rust`): builds the
  `halo-server` image for `linux/amd64` and pushes it to
  `ghcr.io/angel12/halo-server` as `latest`, `<version>` and `<version>-<short SHA>`,
  with the workflow's own `GITHUB_TOKEN`. Running the server:
  [docs/server/README.md](docs/server/README.md).

[.github/workflows/pages.yml](.github/workflows/pages.yml) publishes the website in
[site/](site/) to GitHub Pages.

## Privacy policy

The App Store privacy policy is [PRIVACY.md](PRIVACY.md), published at
<https://angel12.github.io/haloremotedesktop/privacy>. The Pages workflow copies it into the
site on every push to `main` that changes it, so edit only `PRIVACY.md`, and raise its
effective date.
