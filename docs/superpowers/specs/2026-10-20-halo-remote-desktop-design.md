# Halo — Remote Desktop Manager for macOS, iPadOS and iOS

**Status:** Design approved, 2026-10-20
**Working name:** Halo (placeholder)
**Platforms (v1):** macOS 14+, iPadOS 17+, iOS 17+

## 1. Summary

Halo is a remote connection manager similar to Devolutions Remote Desktop Manager. It connects to remote computers over **RDP, SSH, VNC and Apple Screen Sharing**, organizes them in a **tree of folders and computers**, and stores everything in an **end-to-end encrypted vault**. The vault works fully offline and syncs between the user's devices through **iCloud (CloudKit)** in v1. A **self-hosted Rust sync server** comes later.

### Decisions made

| Topic | Decision |
|---|---|
| Language / UI | Rust core; native SwiftUI app shell; UniFFI bindings |
| Sync | iCloud (CloudKit) in v1; self-hosted server later behind the same sync interface |
| Audience | Single user, multiple devices. Data model leaves room for teams later. |
| Credentials | Inside the encrypted vault, synced; unlocked with Face ID / Touch ID |
| v1 extras | Tabbed multi-session (all platforms, including iPhone); credential and setting inheritance |
| Sync model | One encrypted record per node; merged field by field on the client |
| Layout (Mac/iPad) | Three panes: tree sidebar, session tabs, inspector |
| SSH terminal | russh (Rust) for the protocol; SwiftTerm (Swift) for terminal emulation and rendering |

### Out of scope for v1

Team sharing and roles, the self-hosted server, SFTP, SSH tunnels and jump hosts, RDP gateway, H.264/AVC444 RDP codec, Apple Screen Sharing "High Performance" mode, importing from RDM or `.rdp` files, dynamic folders, scripting, custom fields, Shortcuts/AppleScript automation, hardware security keys, Windows/Android clients.

## 2. Architecture

A Cargo workspace for the core, plus an Xcode project for the app shell.

| Crate / module | Job | Main dependencies |
|---|---|---|
| `core-model` | Node and credential types, protocol settings, inheritance resolution, tree integrity (cycles, orphans), fractional sort keys | serde, uuid |
| `core-vault` | Key hierarchy, record envelope encryption and decryption, passphrase and recovery wrapping, secret hygiene | chacha20poly1305 (XChaCha20-Poly1305), argon2, zeroize, secrecy |
| `core-store` | Local SQLite storage of envelopes, outbox, quarantine, snapshots, schema migrations | rusqlite |
| `core-sync` | Passive sync engine: outbox, merge, conflict resolution. No network code. | — |
| `proto-rdp` | RDP sessions | IronRDP |
| `proto-ssh` | SSH sessions (byte stream to the UI) | russh |
| `proto-vnc` | RFB client: VNC, plus Apple Screen Sharing with ARD sign-in | custom; flate2, zune-jpeg |
| `session` | `SessionManager`, lifecycle state machine, reconnects, framebuffer and damage tracking, input translation | tokio |
| `ffi` | UniFFI interface for the app, plus a small hand-written C interface for the framebuffer fast path | uniffi, cbindgen |
| **Swift app** | SwiftUI UI, Metal session view, SwiftTerm terminal, Keychain and LocalAuthentication, CloudKit sync driver, network monitoring | SwiftUI, Metal, SwiftTerm, CloudKit |

The Rust core is built as an XCFramework for `aarch64-apple-ios`, `aarch64-apple-ios-sim`, and `aarch64`/`x86_64-apple-darwin`.

**Rule:** Swift never sees decrypted secrets except when passing the Vault Key from the Keychain to Rust, and when the user types a passphrase or password into a prompt. All merging, inheritance and protocol logic lives in Rust.

## 3. Data model and inheritance

### Records

```rust
Node {
  id: Uuid,
  parent_id: Option<Uuid>,          // None = root
  sort_key: String,                 // fractional index among siblings
  name, icon, color, notes, tags,
  deleted_at: Option<Timestamp>,    // soft delete (Trash)
  kind: Folder { defaults: Defaults }
      | Host {
          address: String,
          credential: CredRef,
          default_endpoint: Option<Uuid>,
          endpoints: Map<Uuid, Endpoint>,
        },
}

Endpoint {
  id: Uuid,
  protocol: Protocol,               // Rdp | Ssh | Vnc | ScreenSharing
  label: Option<String>,
  port: Inheritable<u16>,
  address_override: Option<String>,
  credential: CredRef,
  settings: ProtocolSettings,       // all fields Inheritable
}

Credential {
  id: Uuid, name,
  username, domain,
  secret: Password(String) | SshKey { private_key, passphrase: Option<String> },
}

enum CredRef { Inherit, Saved(Uuid), Prompt, None }
enum Inheritable<T> { Inherit, Value(T) }

Defaults {                          // on folders
  credential: CredRef,              // generic fallback
  per_protocol: Map<Protocol, PartialProtocolSettings + CredRef + port>,
}
```

Trust records (also encrypted and synced): `KnownHost { host, port, key_type, fingerprint }` and `PinnedCert { host, port, protocol, sha256 }`.

The vault header record (section 4) and all of the above share one envelope format and one record table.

### Protocol settings (v1)

- **RDP:** `RdpDisplay` (below), color depth, NLA on/off, audio playback (local/remote/off), clipboard on/off, keyboard layout hint.
- **SSH:** terminal type, font and size, color theme, keepalive interval, initial command (optional).
- **VNC:** quality preset, preferred encodings, view-only, clipboard on/off, scaling (Smart sizing / Actual size).
- **Screen Sharing:** sign-in mode (ARD username and password, or VNC password), quality, clipboard on/off, scaling.

```rust
RdpDisplay {
  resolution: Inheritable<Resolution>,   // FitWindow (default) | MatchDisplay | Fixed { width, height }
  scaling:    Inheritable<Scaling>,      // SmartSizing (default) | ActualSize — only with Fixed
  dpi_scale:  Inheritable<DpiScale>,     // Auto | Percent(n)
}
```

### Resolution rules

`resolve(endpoint_id) -> EffectiveConfig`, with the origin of every field recorded (`Own`, `Host`, `Folder(id)`, `BuiltIn`) so the UI can show "↳ from *Prod / Linux*".

- **Credential:** Endpoint → Host → nearest folder's `per_protocol[p].credential` → that folder's `credential` → keep walking up → `Prompt`. The first non-`Inherit` value wins. `Prompt` and `None` stop the walk.
- **Protocol settings and port:** Endpoint → nearest folder `per_protocol[p]` → keep walking up → built-in defaults. Hosts don't carry protocol settings.
- **Address:** `endpoint.address_override` if set, otherwise `host.address`.

### Tree rules

- **Ordering:** fractional sort keys, so a move or reorder writes only the moved node.
- **Moves:** a move is a `parent_id` change. If a merge would put a folder inside itself, the most recent move of the node that closes the loop is undone, and that node moves to the root.
- **Orphans:** a node whose parent is missing shows under a temporary "Unfiled" group until the parent arrives.
- **Delete:** soft delete (`deleted_at`) cascades to everything inside in the UI. Restore brings back the whole subtree. Trash is purged permanently after 30 days.
- **Single-connection hosts** show as one row in the tree. Hosts with several connections can be expanded.

## 4. Vault and keys

| Key | What it is | Storage |
|---|---|---|
| Vault Key (VK) | 256-bit random | Memory only while unlocked. On each device, a Keychain item set to `WhenUnlockedThisDeviceOnly` with `SecAccessControl(.userPresence)` (Face ID, Touch ID or the device passcode). |
| Passphrase KEK | Argon2id(passphrase, salt), parameters stored in the header | Never stored |
| Recovery Key | 128-bit random, shown once as a grouped base32 code | User keeps it (paper or password manager) |

The **vault header** record (synced) holds: a format `version` (currently 1), `vault_id`, separate KDF parameters and salts for the passphrase wrap and the recovery wrap, the VK wrapped by the passphrase KEK, the VK wrapped by the Recovery Key, and the current `key_id`. The header is untrusted input. KDF parameters outside fixed bounds (memory 8 KiB–256 MiB, iterations 1–10, parallelism 1–4) are rejected before any hashing. Passphrases are Unicode NFC-normalized before hashing, so the same passphrase typed on different devices always matches. Empty passphrases are rejected.

**Envelope:** `{ version, key_id, nonce(24B), ciphertext }`, XChaCha20-Poly1305 under the VK. The associated data is `record_id ‖ record_type ‖ schema_version`, so swapped or replayed records fail to decrypt.

**Plaintext visible to the sync backend:** record id, record type, schema version, the backend's own version/timestamps, and the deletion flag. Nothing else.

**Flows**
- **Create vault:** first fetch the remote header. If none exists: set a passphrase → generate the VK → show the Recovery Key and require the user to confirm it → store the VK in the Keychain.
- **Join vault:** fetch the header → passphrase or Recovery Key → unwrap the VK → store it in the Keychain.
- **Unlock:** Face ID or Touch ID → Swift reads the VK → passes it to Rust. **Auto-lock** after 5 minutes in the background (configurable); Rust wipes the VK from memory.
- **Change passphrase:** requires the current passphrase. Unwrapping with it proves the header is genuine. The VK is then re-wrapped under the new passphrase, optionally with stronger KDF parameters. The recovery wrap is left unchanged. (Replacing the VK itself is supported by `key_id` but has no UI in v1.)
- **Wrong key:** if a load decrypts no records at all and at least one fails authentication, the store reports a vault-key mismatch and quarantines nothing.

**Secret hygiene:** names and addresses are decrypted at unlock and cached in memory for the tree and search. `Credential.secret` is decrypted only at connect time, held in a zeroizing secret type (`SecretText`), wiped after handoff, never logged, and has no `Debug` output. SQLite holds envelopes only.

**Trust:** accepted SSH host keys and pinned certificates sync between devices. A mismatch is a hard, blocking warning; it is never silently replaced.

## 5. Sync

### Engine interface (Rust, passive)

```rust
fn pending_changes(limit: u32) -> Vec<OutgoingRecord>;
fn apply_remote(records: Vec<RemoteRecord>) -> ApplyReport;
fn push_succeeded(id: Uuid, new_version: String);
fn resolve_conflict(id: Uuid, server: RemoteRecord) -> OutgoingRecord;

RemoteRecord { id, record_type, version: String /* opaque */, envelope: Bytes, deleted: bool }
```

Drivers (CloudKit in Swift now, an HTTP client in Rust later) handle the transport and call these functions.

### Behavior

- **Offline first:** every edit is written to SQLite and the record id is queued in the outbox. Sync triggers: app comes to the foreground, about 2 seconds after an edit, CloudKit push notification, and manual "Sync now".
- **Merge:** every payload carries a **hybrid logical clock (HLC)** timestamp for each field. Each endpoint inside a Host record has its own timestamp, and each map entry is merged separately. When there's a conflict, both versions are decrypted, the newest value of each field wins, and the result is pushed with the server's version. More than 5 conflict retries on one record → flag the record, keep the local copy, and report it in the sync popover.
- **Vault header:** never merged field by field. Vault creation requires a successful initial fetch; setting up offline shows a warning.
- **Unknown newer schema:** the raw envelope is kept untouched and the record is read-only in older clients.
- **Purge:** the 30-day Trash purge sends a real delete.

### CloudKit driver (Swift)

- Uses `CKSyncEngine`: private database, custom zone `Vault`, record type `Envelope` with fields `payload: Bytes`, `rtype: String`, `schema: Int64`.
- The engine's state serialization is stored in SQLite through Rust, so all sync state lives in one place.
- iCloud account changes → pause sync and keep local data. Never upload into a different account's zone.

### Future server (separate spec)

- Same `RemoteRecord` format: `GET /changes?cursor=`, and `POST /records` with expected versions (`409` means conflict).
- Signs in with a device token.
- Moving from CloudKit to the server will be a one-time copy of all records.

## 6. Sessions and rendering

### Lifecycle

- `SessionManager` runs on a shared multi-threaded Tokio runtime owned by the core. `open_session(endpoint_id, delegate) -> SessionHandle`.
- States: `Connecting → Authenticating → (TrustPrompt | CredentialPrompt) → Connected ⇄ Reconnecting → Closed(reason)`.
- `SessionDelegate` (a UniFFI callback interface implemented in Swift): `on_state`, `on_trust_prompt` (async decision), `on_credential_prompt` (async), `on_frame_ready`, `on_resize`, `on_clipboard_text`, `on_terminal_output` (SSH bytes), `on_title`/`on_bell`.
- A session is separate from its view. Tabs can be moved between windows or scenes without reconnecting.

### Graphical fast path (RDP, VNC, Screen Sharing)

- Rust owns a page-aligned BGRA8 framebuffer per session.
- C interface: `halo_fb_lock(session) -> {ptr, width, height, stride}`, `halo_fb_unlock`, `halo_fb_take_damage(session, out_rects, max) -> n`.
- Swift wraps the buffer as an `MTLBuffer` without copying (`bytesNoCopy`). On each `CADisplayLink`/`CAMetalDisplayLink` tick, it copies only the changed areas into the texture.
- Decoders never block on the UI. Changed areas are merged between display ticks.
- **RDP (IronRDP):** RemoteFX, planar, interleaved/bitmap codecs. NLA/CredSSP. Display Control channel for resizing.
- **VNC:** RFB 3.8; Raw, CopyRect, Hextile, ZRLE, Tight (with JPEG); SetDesktopSize when supported.
- **Screen Sharing:** RFB 3.8 with ARD sign-in (security type 30, Diffie-Hellman with AES-128). Newer Apple sign-in types depend on spike 2.

### Display modes

- RDP `FitWindow`: resizes the remote desktop on window resize or rotation, with a short debounce.
- RDP `Fixed`: Smart sizing (fit with letterboxing) or Actual size (1:1, scroll/pan).
- `MatchDisplay`: uses the resolution of the screen the window is on when connecting.
- VNC and Screen Sharing: Smart sizing or Actual size.
- Pinch-to-zoom and panning on iPhone/iPad are local to Metal and never sent to the remote machine.
- The session toolbar can change the mode while connected (using the live resize where possible, otherwise a reconnect), with an optional "Save as connection default".

### Input

- Swift → `InputEvent` (HID usage code + modifiers | text | pointer move/button/scroll).
- Rust → RDP scancodes (layout-independent) or RFB keysyms (VNC and Apple).
- iPhone/iPad: trackpad mode or direct touch; a row of extra keys (Esc, Ctrl, Alt, ⌘/Win, Tab, arrows, F-keys); hardware keyboard and trackpad with pointer lock.
- Mac: keyboard shortcuts go to the remote session except one configurable escape shortcut.
- Clipboard: text only, both directions, an on/off setting per connection.

### SSH

- russh in Rust. Sign-in by password, key (Ed25519, ECDSA, RSA) or keyboard-interactive. Host keys checked against synced `KnownHost` records.
- Rust passes the byte stream and window-resize events. SwiftTerm handles emulation, rendering, selection, input methods and accessibility.

### Reconnect and backgrounding

- `NWPathMonitor` changes → Rust reconnects with increasing delays (exponential backoff). RDP uses its auto-reconnect cookie.
- iOS background → network connections are suspended; on return, every session reconnects automatically with a "Reconnecting…" overlay.

### Session errors

`Network`, `AuthFailed`, `TrustRejected`, `Unsupported(feature)`, `RemoteClosed(reason)` → plain-language message with Retry / Edit Connection.

## 7. UI

### Mac (and iPad in landscape or full width): three panes

- **Sidebar:**
  - Search filters the tree live. Favorites and Recents (last 10) at the top, Trash at the bottom.
  - Drag and drop to move or reorder; multi-select.
  - Right-click menu: Connect, Connect with →, New Folder / Computer / Credential, Duplicate, Edit, Move to Trash.
- **Center:**
  - Session tabs ("computer · protocol"). The empty state shows the selected node's summary with Connect buttons.
  - Tabs can be torn off into their own window (a new scene on iPad).
  - Per-session toolbar: display mode, Send keys, clipboard on/off, full screen, disconnect.
- **Inspector** (⌥⌘I):
  - Edits the selected folder, computer or connection in place.
  - Inherited values are dimmed with an "↳ from …" origin label. Clicking one creates an override; a reset button returns it to inherited.
  - Sections: General, Credential, Connections (add, remove, set default), Display / Protocol.
- **Credentials manager:** a window or sheet listing saved credentials with "Used by N".
- **Shortcuts:** ⌘N new computer, ⇧⌘N new folder, ⌘↩ connect, ⌘W close tab, ⌘1–9 switch tabs, ⌃⌘F full screen.

### iPad (portrait or Split View)

Three-column `NavigationSplitView`. The inspector becomes a slide-over panel, and the sidebar collapses while a session is in front.

### iPhone

- **Tree:**
  - Drill-down lists with search.
  - Tapping a computer connects with its default connection. Swiping or long-pressing shows its other connections, Edit and Favorite.
  - An "N sessions" pill returns to the last tab.
- **Editing:** a full-screen form with the same sections and inheritance markers as the inspector.
- **Sessions: a tab strip at the top.**
  - **☰** returns to the tree (sessions stay connected); **＋** opens the tree to add a session.
  - Each tab has a status dot (green connected, amber reconnecting, red disconnected).
  - Swipe on the strip to switch tabs. Long-press a tab for Close / Reconnect / Duplicate / Edit.
  - In landscape the strip hides automatically and comes back when the top edge or the floating "tabs" button is tapped.
  - The session toolbar floats and can be dragged; the row of extra keys sits above the keyboard.
- **Memory:** warn above 6 graphical tabs. When iOS signals low memory, release the framebuffers of the least recently viewed background tabs and redraw them when the tab is shown again.

### Shared across platforms

- Light and dark mode, Dynamic Type, VoiceOver labels.
- A lock screen covers the whole app; the app-switcher snapshot is blurred.
- Sync status in the toolbar, with a popover showing last sync, pending changes, errors and "Sync now".
- First run offers Create vault or Join existing vault.

## 8. Error handling

- Each crate has `thiserror` enums, flattened at the FFI boundary into `HaloError { kind, message, retryable, detail }`.
- Every FFI entry point catches panics (`catch_unwind`) and returns `Internal` instead of crashing.

| Situation | Handling |
|---|---|
| Wrong passphrase or Recovery Key | Rate-limited retry; no changes |
| Record fails to decrypt or is corrupt (local or remote) | Moved to the quarantine table, never deleted; banner with export for diagnostics |
| SQLite migration | Backup first; on failure, roll back and run read-only |
| iCloud signed out or account changed | Sync paused, local data kept, banner shown |
| Quota exceeded or throttled | Retries with increasing delays, banner shown, local edits continue |
| Conflict retries exhausted | Record flagged, local copy kept, shown in the sync popover |
| Bad bulk change | Daily encrypted local snapshots (7 kept), restorable from Settings; encrypted full-vault export and import |

**Logging:** `tracing` forwarded to OSLog. Secret types have no `Debug` output. A redaction layer removes addresses unless verbose mode is on. "Export diagnostics" produces a bundle with no secrets.

## 9. Testing

| Layer | Approach |
|---|---|
| Model | Table-driven tests of inheritance resolution and origins; cycle and orphan handling; fractional keys |
| Merge | `proptest`: random edits on 3 simulated devices with random delivery order → convergence, idempotence, no lost writes on different fields |
| Vault | Known-answer test vectors; tamper tests (swapped id or type, flipped bit, wrong `key_id`); join with passphrase and with Recovery Key |
| Sync | In-memory fake CloudKit transport with versions and conflicts; injected partial failures, duplicates, reordering, offline |
| Protocols | Docker integration tests against OpenSSH, xrdp, TigerVNC/x11vnc. Golden-frame tests replay recorded RDP/RFB streams and check a framebuffer hash. Manual checklist for Windows 11 / Server 2022 RDP and macOS Screen Sharing. |
| FFI and app | XCTest against the UniFFI bindings. XCUITest for create vault, add computer, connect over SSH to a test container, and two iPhone tabs. |
| Performance | `criterion` benchmarks of damage handling and the framebuffer path; Instruments on a 4K RDP session |

**CI** (GitHub Actions, macOS runner): `cargo fmt --check`, `clippy -D warnings`, `cargo test`, XCFramework build, `xcodebuild test`, and the Docker protocol tests.

## 10. Risks and spikes (do first)

1. **IronRDP on iOS:** NLA/CredSSP against Windows 11 and Server 2022; frame rate at 1080p on an iPhone.
2. **Apple Screen Sharing sign-in:** ARD security type 30 against current macOS; find out whether newer Apple sign-in types are required.
3. **CKSyncEngine driven through UniFFI callback interfaces:** a full conflict round trip between two simulated devices.
4. **Zero-copy Metal display:** a Rust framebuffer drawn with `bytesNoCopy` plus copies of changed areas only; measure CPU at 60 fps.

A failed spike changes the plan before dependent work starts.

## 11. Suggested build order

1. Workspace and CI skeleton; `core-model` with inheritance; `core-vault`; `core-store`.
2. Spikes 1–4, in parallel with step 1.
3. SwiftUI shell: lock/unlock, tree, inspector, credentials manager (local only).
4. SSH sessions with SwiftTerm, then tabs on all platforms.
5. VNC and Screen Sharing, then RDP, using the Metal pipeline.
6. `core-sync` and the CloudKit driver; snapshots, quarantine, diagnostics.
7. Polish, accessibility, TestFlight.
