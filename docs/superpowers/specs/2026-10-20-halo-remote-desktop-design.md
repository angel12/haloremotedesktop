# Halo — Remote Desktop Manager for macOS, iPadOS and iOS

**Status:** Design approved 2026-10-20; revised 2026-10-21 with spike findings (§10)
**Name:** Halo
**Platforms (v1):** macOS 26+, iPadOS 26+, iOS 26+ (raised from 14/17 on 2026-10-21)
**Identifiers:** bundle `com.spencermcguire.halord`, iCloud container `iCloud.com.spencermcguire.halord`, team `Z4JCFHY88D`
**App shell detail:** `docs/superpowers/specs/2026-10-21-halo-app-shell-design.md`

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

Team sharing and roles, the self-hosted server, SFTP, SSH tunnels and jump hosts, RDP gateway, the RDP graphics pipeline (GFX with H.264/AVC420/AVC444; its own milestone after v1, see §6), RDP Kerberos sign-in, Apple Screen Sharing "High Performance" mode, encrypted Screen Sharing sessions (Apple security type 36), importing from RDM or `.rdp` files, dynamic folders, scripting, custom fields, Shortcuts/AppleScript automation, hardware security keys, Windows/Android clients.

## 2. Architecture

A Cargo workspace for the core, plus an Xcode project for the app shell.

| Crate / module | Job | Main dependencies |
|---|---|---|
| `core-model` | Node and credential types, protocol settings, inheritance resolution, tree integrity (cycles, orphans), fractional sort keys | serde, uuid |
| `core-vault` | Key hierarchy, record envelope encryption and decryption, passphrase and recovery wrapping, secret hygiene | chacha20poly1305 (XChaCha20-Poly1305), argon2, zeroize, unicode-normalization |
| `core-store` | Local SQLite storage of envelopes, outbox, quarantine, snapshots, schema migrations | rusqlite |
| `core-sync` | Passive sync engine: outbox, merge, conflict resolution. No network code. | — |
| `proto-rdp` | RDP sessions | IronRDP library crates (`ironrdp-connector`, `-session`, `-tokio`, `-pdu`, `-graphics`, `-dvc`, `-displaycontrol`; not the `ironrdp-client` app crate); tokio-rustls with the ring provider |
| `proto-ssh` | SSH sessions (byte stream to the UI) | russh |
| `proto-vnc` | RFB client: VNC, plus Apple Screen Sharing with ARD sign-in | custom; num-bigint, md-5, aes, flate2, zune-jpeg |
| `session` | `SessionManager`, lifecycle state machine, reconnects, framebuffer and damage tracking, input translation | tokio |
| `ffi` | UniFFI interface for the app, plus a small hand-written C interface for the framebuffer fast path | uniffi, cbindgen |
| **Swift app** | SwiftUI UI, Metal session view, SwiftTerm terminal, Keychain and LocalAuthentication, CloudKit sync driver, network monitoring | SwiftUI, Metal, SwiftTerm, CloudKit |

The Rust core is built as an XCFramework for `aarch64-apple-ios`, `aarch64-apple-ios-sim`, and `aarch64`/`x86_64-apple-darwin`.

**Toolchain:**
- Rust's minimum version is **1.89**, which IronRDP requires. Raise the workspace `rust-version` when `proto-rdp` is added.
- Build the Rust side with `IPHONEOS_DEPLOYMENT_TARGET` and `MACOSX_DEPLOYMENT_TARGET` matching the app. Otherwise ring's C and assembly objects target the SDK's minimum OS, and the linker warns.
- TLS is rustls with the ring provider everywhere. There is no OpenSSL or aws-lc dependency.

**Rule:** Swift never sees decrypted secrets except when passing the Vault Key from the Keychain to Rust, when the user types a passphrase, password or keyboard-interactive answer into a prompt, and when the user imports a private key file (passed straight to Rust). Swift never reads a saved secret back. All merging, inheritance and protocol logic lives in Rust.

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
// A UniFFI object (Arc + internal lock). Swift drives; Rust never calls out to make progress.
fn pending_changes(limit: u32) -> Vec<Uuid>;                  // ids only
fn outgoing(id: Uuid) -> Option<OutgoingRecord>;             // fetched lazily at send time; None = no longer dirty
fn apply_remote(records: Vec<RemoteRecord>) -> ApplyReport;  // ApplyReport.requeued = ids whose merge differs from the server copy
fn push_succeeded(id: Uuid, new_version: Bytes, sent_generation: u64) -> bool; // true = edited again in flight, still dirty
fn resolve_conflict(id: Uuid, server: RemoteRecord);          // merges and stores; the driver re-queues the id
fn save_engine_state(bytes: Bytes); fn load_engine_state() -> Option<Bytes>;
fn reset_sync_state();                                        // forget versions + engine state, mark all dirty
fn set_listener(listener: Option<SyncListener>);              // outbox_changed(ids), records_changed()

RemoteRecord   { id, record_type, version: Bytes /* opaque */, envelope: Bytes, deleted: bool }
OutgoingRecord { id, record_type, version: Option<Bytes>, envelope: Bytes, generation: u64 }
```

Drivers (CloudKit in Swift now, an HTTP client in Rust later) handle the transport and call these functions.
- **Lazy payloads:** `CKSyncEngine` asks for each record by id when it builds a batch. The Rust outbox stays the source of truth. The driver registers ids with the engine when it starts and on `outbox_changed`. When `outgoing` returns `None`, the driver removes that id from the engine's pending list.
- **`version` is opaque bytes.** For CloudKit it is the CKRecord's archived system fields, about 1.9 KB per record. It must be sent back with every save so the change tag matches. The future server can put any token there.
- **Outbox generations:** every local edit bumps a per-record generation counter. `push_succeeded` clears the outbox entry only if the generation that was sent is still the current one. This prevents losing an edit made while a send was in flight.
- **Listener rule:** Rust must never hold a lock while calling `SyncListener`, because the listener may call straight back in. Swift listeners only hop (`Task { … }`) and never block. A test re-enters from the callback to enforce this.
- **Conflict retries:** the counter for "more than 5 conflict retries → flag the record" lives in Rust, keyed by record id. The driver only re-queues.

### Behavior

- **Offline first:** every edit is written to SQLite and the record id is queued in the outbox. Sync triggers: app comes to the foreground, about 2 seconds after an edit, CloudKit push notification, and manual "Sync now".
- **Merge:** every payload carries a **hybrid logical clock (HLC)** timestamp for each field. Each endpoint inside a Host record has its own timestamp, and each map entry is merged separately. When there's a conflict, both versions are decrypted, the newest value of each field wins, and the result is pushed with the server's version. More than 5 conflict retries on one record → flag the record, keep the local copy, and report it in the sync popover.
- **Vault header:** never merged field by field. Vault creation requires a successful initial fetch; setting up offline shows a warning.
- **Unknown newer schema:** the raw envelope is kept untouched and the record is read-only in older clients.
- **Purge:** the 30-day Trash purge sends a real delete.

### CloudKit driver (Swift)

- Uses `CKSyncEngine`: private database, custom zone `Vault`, record type `Envelope` with fields `payload: Bytes`, `rtype: String`, `schema: Int64`.
- The engine's state serialization is stored in SQLite through Rust, so all sync state lives in one place. Save it on every `stateUpdate` event, which happens about 5–10 times per sync cycle, so the write must be cheap. It contains the change tokens and the engine's pending list.
- **Structure:** the driver is an `actor` that conforms to `CKSyncEngineDelegate`.
  - It calls Rust synchronously from inside the actor; the calls take under a millisecond.
  - It only maps `CKRecord` to and from `RemoteRecord`/`OutgoingRecord`; all logic stays in Rust.
  - It never awaits `sendChanges()` or `fetchChanges()` inside delegate callbacks. It adds work to the engine state and lets automatic sync run.
  - It treats errors thrown by manual sync calls as informational. The engine's events are the source of truth.
- **Container:** always `CKContainer(identifier:)`, with the ID taken from build settings, never `CKContainer.default()`. A mismatch produces a misleading `notAuthenticated` error, and automatic fetches swallow it. Check `accountStatus()` at startup and on every `accountChange`.
- **Zone bootstrap:** on first run, queue `saveZone(Vault)` as a pending database change. It survives restarts inside the saved state. Handle `zoneNotFound` on save (re-add the zone, re-queue) and zone deletion during a fetch (`reset_sync_state`, then recreate).
- **iCloud account changes:** signing out or switching accounts pauses sync and keeps local data. Never upload into a different account's zone. `reset_sync_state` runs only when the user confirms the new account. Note that `accountChange(.signIn)` also fires on first launch, which is not a switch.
- **Entitlements:** the iCloud container and CloudKit service, `aps-environment` (on macOS, `com.apple.developer.aps-environment`), and on iOS the `remote-notification` background mode. With these, fetches driven by push notifications work without extra code.
- **Schema deployment:** Development creates the schema on first save; Production never does. Before any TestFlight or App Store build, every `Envelope` field must exist in Development and be deployed with CloudKit Console → *Deploy Schema Changes*.
- **Signing:** the first signed iOS build of each target must be done in Xcode, because command-line provisioning can't use the Xcode account.

### Future server (separate spec)

- Same `RemoteRecord` format, with `version` as opaque bytes: `GET /changes?cursor=`, and `POST /records` with expected versions (`409` means conflict).
- Signs in with a device token.
- Moving from CloudKit to the server will be a one-time copy of all records.

## 6. Sessions and rendering

### Lifecycle

- `SessionManager` runs on a shared multi-threaded Tokio runtime owned by the core. `open_session(endpoint_id, delegate) -> SessionHandle`.
- States: `Connecting → Authenticating → (TrustPrompt | CredentialPrompt) → Connected ⇄ Reconnecting → Closed(reason)`.
- Events flow as a **pulled stream**: Swift awaits `session.next_event()` (`State`, `Output`, `TrustPrompt`, `CredentialPrompt`, `KbdInteractivePrompt`, `Reconnected`, `Closed`; later `FrameReady`, `Resize`, `Clipboard`), and answers prompts or sends input with plain method calls. This replaced the earlier `SessionDelegate` callback design; see `2026-10-21-halo-ssh-tabs-design.md` §5.
- A session is separate from its view. Tabs can be moved between windows or scenes without reconnecting.

### Graphical fast path (RDP, VNC, Screen Sharing)

- **Buffer:** Rust owns one BGRA8 framebuffer per session.
  - Its base is aligned to the VM page size: `getpagesize()`, which is 16 KB on Apple Silicon. Never hard-code 4096.
  - Its length is rounded up to a whole page.
  - The row stride is rounded up to 256 bytes, unless Swift passes in the GPU's row alignment when the session is created.
- **C interface** (next to UniFFI):

  ```c
  typedef struct { uint8_t *ptr; uint32_t width, height, stride; size_t len; uint64_t epoch; } HaloFb;
  // Locks the framebuffer and returns the damage for this snapshot (overflow → one bounding box).
  bool     halo_fb_lock(HaloSession *s, HaloFb *out, HaloRect *rects, uint32_t max, uint32_t *n);
  void     halo_fb_unlock(HaloSession *s);   // callable from any thread (Metal completion handler)
  ```

  - `len` is what `bytesNoCopy` needs.
  - `epoch` changes whenever `ptr` or the size changes, for example on a resize. Swift re-wraps the `MTLBuffer` only when the epoch changes. Rust keeps the old allocation alive until Swift acknowledges the new epoch.
  - Damage is read under the same lock as the pixels.
  - Rust caps its damage list at about 32 rects and collapses to a bounding box beyond that.
  - The lock is a raw lock (a mutex flag plus condition variable), not a `MutexGuard`, so `halo_fb_unlock` works from any thread. An optional "UI waiting" flag makes the decoder yield.
- **Per display tick (Swift):**
  1. Lock and take the damage.
  2. Blit the damaged rects from the no-copy `.storageModeShared` buffer into a `.private` texture, in the upload's **own command buffer**.
  3. Unlock from that command buffer's completion handler.
  4. Draw into the drawable in a **second** command buffer.

  Holding the lock until the upload completes takes about 1 ms and gives zero tearing. Releasing it right after `commit()` tore 17–60% of frames. Never hold the lock while waiting for a drawable. Double buffering isn't needed.
- **Full-frame fallback:** copying the whole frame on the GPU costs the same CPU and is the fallback after a resize or a damage overflow.
- **Lifetime:** `bytesNoCopy` uses `deallocator: nil`. On close, Swift drops the buffer and waits for in-flight command buffers to finish, and only then calls `halo_session_close`.
- **Decoders:** never block on the UI. They decode into scratch memory, then take the lock briefly to write a batch. Damage is merged between display ticks. Measured result: 60 fps at 4K on the Mac and at 1080p on the iPhone, with under 1.5% UI-thread CPU (spike 4).
- **RDP (IronRDP):**
  - **Codecs:** advertise RemoteFX at 32 bpp, falling back to planar and interleaved bitmaps. All three are in `ironrdp-session`.
  - **Decoding:** decode into `PixelFormat::BgrA32` and hand over damage rects, not whole frames. The bitmap path has no frame markers, so some tearing within a single update is accepted.
  - **Sign-in:** NLA/CredSSP is driven step by step, so the session reports every phase. NTLM only in v1; Kerberos needs a KDC network client and comes later.
  - **TLS:** `proto-rdp` does its own TLS upgrade with tokio-rustls and a custom certificate verifier that drives `TrustPrompt` and certificate pinning. IronRDP's own TLS layer is not used, because it skips verification and honours `SSLKEYLOGFILE`. `extract_tls_server_public_key` is still used for CredSSP.
  - **Resize:** Display Control for resizing, with deactivation–reactivation handled for resize and reconnect.
  - **Pointer:** pointer shapes come from the server and are drawn as a Metal overlay. Software pointer rendering is off, because it costs a screen update per mouse move.
  - **GFX/AVC:** a separate milestone: `ironrdp-egfx` plus a VideoToolbox `H264Decoder`, surface and cache handling, and probably ClearCodec. FreeRDP 3 (Apache-2.0) is the fallback only if that turns out much larger than expected.
  - **Bandwidth:** about 9–14 MB/s for full-screen video at 16 bpp, which is too much for cellular, so GFX matters for mobile.
- **VNC:** RFB 3.8; Raw, CopyRect, Hextile, ZRLE, Tight (with JPEG); SetDesktopSize when supported.
  - Keep one zlib decompressor per session for ZRLE, across rectangles and updates.
  - Handle 3-byte compressed pixels at depth 24.
  - Request our own 32 bpp BGRX format with SetPixelFormat.
  - Explicit read/write timeouts on every socket.
- **Screen Sharing:** the server announces `RFB 003.889`; reply `RFB 003.008`.
  - **Security type 30** (ARD): the server sends generator, key length, prime and its public key. Current macOS uses a **4096-bit modulus**, so always read the key length from the wire. The AES-128 key is MD5 of the shared secret, left-padded to exactly the key length. The client sends 128 bytes of AES-128-ECB-encrypted `user[64] ‖ pass[64]` (each NUL-terminated, the rest random bytes), then its left-padded public key.
  - **Type 2** (VNC password) is the fallback.
  - **Encodings:** ZRLE, Raw and CopyRect are enough. No Apple-only encodings are needed. Remote Management doesn't need to be on.
  - **Security:** type 30 protects only the sign-in. The screen, input and clipboard are unencrypted afterwards, the same as Apple's own client when it uses type 30. The UI says so for Screen Sharing connections. Type 36 (SRP-6a plus ChaCha20-Poly1305) is the future path to an encrypted session (estimate: 1–2 weeks). Types 33 and 35 are deferred.

### Display modes

- RDP `FitWindow`: resizes the remote desktop on window resize or rotation, with a short debounce.
- RDP `Fixed`: Smart sizing (fit with letterboxing) or Actual size (1:1, scroll/pan).
- `MatchDisplay`: uses the resolution of the screen the window is on when connecting.
- VNC and Screen Sharing: Smart sizing or Actual size.
- Pinch-to-zoom and panning on iPhone/iPad are local to Metal and never sent to the remote machine.
- The session toolbar can change the mode while connected (using the live resize where possible, otherwise a reconnect), with an optional "Save as connection default".

### Input

- Swift → `InputEvent` (HID usage code + modifiers | text | pointer move/button/scroll).
- Rust → RDP scancodes (layout-independent) or RFB keysyms (VNC and Apple). RDP fast-path input batches are split at 15 events, because longer batches are rejected and end the session.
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
| Protocols | Docker integration tests against OpenSSH, xrdp, TigerVNC/x11vnc. Golden-frame tests replay recorded RDP/RFB streams and check a framebuffer hash. Manual checklist for Windows 11 / Server 2022 RDP and macOS Screen Sharing. The RDP test host must allow 32 bpp sessions, or RemoteFX never runs. |
| FFI and app | XCTest against the UniFFI bindings. XCUITest for create vault, add computer, connect over SSH to a test container, and two iPhone tabs. |
| Performance | `criterion` benchmarks of damage handling and the framebuffer path; Instruments on a 4K RDP session |

**CI** (Gitea Actions on a self-hosted runner): `cargo fmt --check`, `clippy -D warnings` and `cargo test` run on Linux today. When the app shell lands, add a macOS runner for the XCFramework build and `xcodebuild test`, plus the Docker protocol tests.

## 10. Risks and spikes (done 2026-10-21: all four passed)

The findings are in `docs/superpowers/spikes/`. Their decisions are folded into §2, §5 and §6.

1. **IronRDP on iOS — pass.**
   - **Result:** NLA works on an iPhone 17 Pro Max. 1080p video ran at 47–61 fps, typically 55–59.
   - **Open:** tested only against Server 2019 at 16 bpp. Re-run against Windows 11 or Server 2022 with 32 bpp (RemoteFX) before fixing the codec list.
   - **GFX/AVC** is its own milestone.
2. **ARD sign-in — pass.**
   - **Result:** type 30 is accepted by current macOS Screen Sharing, with a 4096-bit modulus. ZRLE is enough.
   - **Not needed for v1:** types 33, 35 and 36. Type 36 is the future encrypted path.
3. **CKSyncEngine via UniFFI — pass.**
   - **Result:** a Mac and an iPhone converged through conflicts, and saved state survived restarts.
   - **Changes:** six interface changes, now in §5. UniFFI 0.32 output builds cleanly under Swift 6 strict concurrency.
4. **Zero-copy Metal — pass.**
   - **Result:** 60 fps at 4K (Mac) and 1080p (iPhone), with under 1.5% UI-thread CPU. No tearing when the lock is held until the upload completes.
   - **Changes:** to the C interface, now in §6.

**Remaining risks:**
- RDP over cellular until GFX/AVC lands.
- Screen Sharing sessions are unencrypted with type 30.
- The behavior of Apple's newer security types may change.

## 11. Suggested build order

1. ~~Workspace and CI skeleton; `core-model` with inheritance; `core-vault`; `core-store`.~~ Done (main, 2026-10-20).
2. ~~Spikes 1–4.~~ Done (2026-10-21).
3. ~~SwiftUI shell: lock/unlock, tree, inspector, credentials manager (local only).~~ Done (main, 2026-10-21).
4. ~~SSH sessions with SwiftTerm, then tabs on all platforms.~~ Done (main, 2026-10-23). Design: `2026-10-21-halo-ssh-tabs-design.md`.
5. VNC and Screen Sharing, then RDP, using the Metal pipeline. VNC and Screen Sharing design: `2026-10-23-halo-vnc-screen-sharing-design.md` (Hextile and Tight deferred). RDP design: `2026-10-27-halo-rdp-design.md`.
6. `core-sync` and the CloudKit driver; snapshots, quarantine, diagnostics.
7. Polish, accessibility, TestFlight.
