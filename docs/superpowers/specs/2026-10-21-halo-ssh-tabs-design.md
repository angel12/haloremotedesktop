# Halo SSH Sessions and Tabs — Design

**Status:** Design approved, 2026-10-21
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This document is step 4 of its build order and refines §2, §3, §6 and §7 of it for this milestone.
**Builds on:** the app shell (`docs/superpowers/specs/2026-10-21-halo-app-shell-design.md`), merged to main at `e615f4a`.

## 1. Goal and scope

The goal is for Halo to connect to computers for the first time: interactive SSH sessions in a terminal, opened as tabs on Mac, iPad and iPhone, with host-key trust, every sign-in method, key generation and import, and automatic reconnects.

**In scope**
- The `KnownHost` trust record (§3).
- New `proto-ssh` and `session` crates (§2, §4).
- The FFI session and key API (§5).
- Tabs and the terminal view on every platform (§7).
- The lifecycle: reconnects, backgrounding, locking and tab persistence (§6).
- The `test-sshd` helper and the tests (§9).

**Out of scope:** jump hosts (ProxyJump), port forwarding, agent forwarding, SFTP and file transfer, tearing tabs off into their own windows or scenes, X11, and syncing `KnownHost` records. Records are stored ready to sync, but sync is still build step 6.

**Decisions**

| Topic | Decision |
|---|---|
| SSH library | russh (client), with russh's key support for parsing and generation. TLS remains rustls/ring everywhere; no OpenSSL. |
| Core ↔ UI for sessions | **A pull-based event stream.** Swift awaits `SshSession.next_event()`; commands are plain methods. This replaces the `SessionDelegate` callback interface in parent §6 (§5 explains why). |
| Terminal | SwiftTerm (Swift package) handles emulation, rendering, selection and input. Rust carries bytes only. |
| Tabs | In the main window on Mac and iPad; the top tab strip on iPhone (parent §7). No tear-off this milestone. |
| Relaunch | Open tabs are remembered (endpoint ids only) and come back **disconnected**, each with a Connect button. |
| Sign-in prompt | Offers "Save to this computer". A typed secret is saved only after a successful sign-in, as a new credential assigned to the host. |
| Keys | Ed25519 generation, and import of OpenSSH and PEM keys (Ed25519, ECDSA, RSA). |
| Tests | An in-process russh server for Rust tests, so CI needs no Docker; a `test-sshd` binary for the app's UI tests. |
| Delivery | Two plans: **C1** (Rust) and **C2** (Swift). See §10. |

## 2. Repository layout

```
crates/core-model/src/trust.rs     KnownHost record type
crates/core-store/src/...          KnownHost repository functions (encrypted, like every record)
crates/proto-ssh/                  halo-proto-ssh: russh client, auth, PTY channel, key parse/generate
  src/client.rs                    connect, handshake, host-key callback, auth sequence
  src/channel.rs                   PTY request, shell, byte stream, window-change, exit status
  src/keys.rs                      parse/import, generate Ed25519, OpenSSH public line, SHA256 fingerprint
  tests/                           integration tests against an in-process russh server
  tests/fixtures/                  TEST-ONLY private keys (never used anywhere real)
crates/session/                    halo-session: SessionManager, runtime, state machine, reconnect
  src/manager.rs                   owns the multi-threaded Tokio runtime; open/track sessions
  src/machine.rs                   lifecycle states and transitions
  src/driver.rs                    ProtocolDriver trait; SSH implementation wraps proto-ssh
  src/output.rs                    output coalescing and backpressure
crates/test-sshd/                  dev-only binary (publish = false): the test server on 127.0.0.1:2222
crates/ffi/src/session.rs          SshSession object, SessionEvent, commands
crates/ffi/src/keys.rs             generate/import/public-key FFI
app/Halo/Sessions/                 SessionStore, SessionTabBar, TerminalTabView, overlays, prompt sheets
app/Halo/Sessions/iPhone/          tab strip, sessions pill, extra keys row
```

The in-process test server lives in a small shared test-support module (a `dev-dependency` crate or a `test-support` feature of `proto-ssh`), so `proto-ssh`, `session`, `ffi` and `test-sshd` use one server implementation.

## 3. Data model: `KnownHost`

```rust
KnownHost {
  id: Uuid,
  host: String,          // as resolved for the connection (lower-cased hostname or IP literal)
  port: u16,
  key_type: String,      // e.g. "ssh-ed25519"
  fingerprint: String,   // "SHA256:<base64>" of the server's public key
  added_at: Timestamp,
}
```

- It is stored as an encrypted record in the existing record table, with its own record type, like nodes and credentials.
- There is at most one record per `(host, port)`. Replacing a key overwrites that record.
- The repository functions are `find_known_host(host, port)`, `trust_host(record)` (add or replace) and `forget_known_host(id)`. A UI to list and forget keys is not in this milestone; `forget` exists for tests and for later.
- Syncing it waits for `core-sync`, as the follow-ups document records.

## 4. Rust crates

### `proto-ssh`

- **`connect(params) -> Connected`**:
  - `params` holds the address, port, terminal type, initial size, keepalive interval and an auth source.
  - TCP connect with a **15 s timeout**, then the SSH handshake.
  - russh's host-key callback hands the key to a `HostKeyCheck` trait that the session layer implements (§6).
- **Sign-in order**, following the resolved credential:
  - **SshKey:** public key. If the key is encrypted and its passphrase isn't saved, ask for the passphrase.
  - **Password:** `password`. If the server only offers `keyboard-interactive`, answer a single non-echoing prompt with the password.
  - **Prompt or none:** ask for a username and password.
  - **Any keyboard-interactive round with questions other than one password prompt** (OTP, multiple prompts): ask the user with the server's name, instructions and prompts.
  - "Asking" goes through an `AuthPrompter` trait, which the session layer implements as an event and waits for an answer.
- **Channel:**
  - PTY request using the terminal type and the size in columns and rows, then a shell.
  - `initial_command`, if set, is written once followed by `\n`.
  - Exposes a byte `Stream`, a `write(bytes)`, `resize(cols, rows)` (window-change) and the exit status.
- **Keys** (`keys.rs`):
  - `parse_private_key(bytes, passphrase?) -> ParsedKey`, covering OpenSSH format and PEM (PKCS#1, PKCS#8, SEC1).
    - Errors: `Invalid`, `NeedsPassphrase`, `WrongPassphrase`, `Unsupported(type)`.
  - `generate_ed25519() -> private OpenSSH text`.
  - `public_line(key, comment) -> "ssh-ed25519 AAAA… comment"`.
  - `fingerprint(key) -> "SHA256:…"`, matching `ssh-keygen -lf`.
- Secrets are `SecretText` / `Zeroizing`, with no `Debug` output.

### `session`

- `SessionManager` owns one multi-threaded Tokio runtime for all sessions. It is created by `HaloCore` on first use and shut down with it.
- `ProtocolDriver` trait: `connect`, `next_output`, `write`, `resize`, `close`, with errors classified as `Network`, `Auth`, `HostKey`, `Unsupported` or `RemoteClosed`. SSH is the only driver; the tests use a fake driver.
- Each session is one Tokio task that owns its driver, a command queue (Swift → Rust) and an event queue (Rust → Swift).
- **State machine:** `Connecting → Authenticating → (TrustPrompt | CredentialPrompt) → Connected ⇄ Reconnecting → Closed(reason)`. Prompts can appear during a reconnect too.
- **Output coalescing:** bytes collect in a buffer.
  - Each pull takes up to **64 KiB** as one `Output` event.
  - Above **1 MiB** waiting, the task stops reading from the channel, so the SSH flow-control window pushes back on the server.
- Reconnect, keepalive and secret retention are in §6.

## 5. FFI

### Why a pulled event stream (and not the parent spec's `SessionDelegate`)

- UniFFI 0.32 maps `async fn` onto Swift `async`, which suits Swift 6 strict concurrency. Callback interfaces are instead invoked on Tokio threads and need `Sendable` objects plus a hop to the main actor for every call.
- Pulling batches output for free: a burst such as `cat` of a large file becomes a few `Output` events, not thousands of callbacks.
- Prompts that need an answer are simply events whose answer is a later method call, not callbacks that must return asynchronously.
- RDP and VNC later reuse the same stream (`FrameReady`, `Resize`, `Clipboard` events). The zero-copy framebuffer C interface from the Metal spike stays separate.

### API

```rust
impl HaloCore {
    fn open_ssh(&self, endpoint_id: String, cols: u16, rows: u16) -> Result<Arc<SshSession>, HaloError>;
    fn network_changed(&self, available: bool);
    fn generate_ssh_key(&self, name: String, username: String, passphrase: Option<String>) -> Result<String /*credential id*/, HaloError>;
    fn import_ssh_key(&self, name: String, username: String, key: Vec<u8>, passphrase: Option<String>) -> Result<String, HaloError>;
    fn ssh_public_key(&self, credential_id: String) -> Result<SshPublicKeyInfo /*{ line, fingerprint, key_type }*/, HaloError>;
}

impl SshSession {
    async fn next_event(&self) -> SessionEvent;   // returns Closed once, then Closed forever
    fn send(&self, bytes: Vec<u8>);
    fn resize(&self, cols: u16, rows: u16);
    fn answer_trust(&self, prompt_id: u64, trust: bool);
    fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>); // None = cancel
    fn answer_kbd_interactive(&self, prompt_id: u64, answers: Option<Vec<String>>);
    fn reconnect(&self);   // from Closed, or to skip a backoff wait
    fn close(&self);       // also on drop
}

enum SessionEvent {
    State { state: SessionState },          // Connecting | Authenticating | Connected | Reconnecting { attempt, next_retry_secs }
    Output { bytes: Vec<u8> },
    Reconnected { at: Timestamp },          // Swift writes the separator line
    TrustPrompt { prompt_id, host, port, key_type, fingerprint, kind: New | Changed { old_fingerprint } },
    CredentialPrompt { prompt_id, kind: UsernamePassword { username_hint } | KeyPassphrase { key_name }, reason: Missing | Rejected, can_save, saving_replaces },
    KbdInteractivePrompt { prompt_id, name, instructions, prompts: Vec<{ text, echo }> },
    Closed { reason: CloseReason },
}

enum CloseReason {
    Network { kind: Dns | Refused | Timeout | Unreachable | Lost },
    AuthFailed, TrustRejected, HostKeyChanged, Unsupported { what }, RemoteClosed { exit_status: Option<u32> },
    UserClosed, Internal,
}

struct CredentialAnswer { username: String, secret: String, save: bool }
```

- `open_ssh` resolves the endpoint, address, effective settings and credential **inside Rust**; a saved secret never crosses into Swift.
- It fails before a session exists with the new `ErrorKind`s `NoAddress`, for an endpoint without an address, or `NotFound`.
- **New `ErrorKind`s** for keys: `InvalidKey`, `WrongKeyPassphrase`, `UnsupportedKeyType`.
- Titles and the bell aren't events: SwiftTerm parses them from the byte stream and reports them through its own delegate.
- Every exported call keeps the `catch_unwind` wrapper. A panic inside a session task becomes `Closed(Internal)`.
- **Amendment to the parent spec's secrets rule:**
  - Swift also handles a private key the user imports, once, on its way to Rust.
  - It also handles what the user types into the keyboard-interactive and credential prompts.
  - It never reads a saved secret back.

## 6. Lifecycle

### Connecting

1. Connect (sidebar double-click or ⌘↩, the summary's Connect button, a tap on iPhone) → `SessionStore.open(endpoint)`.
   - If a tab for that endpoint is open, it is focused instead.
   - ⌥-Connect (or "Open in New Tab") always opens a new one.
2. The tab appears at once in `Connecting`; `open_ssh` is called with the view's initial size (80×24 until the first layout).
3. **Host key** (the session's `HostKeyCheck`):
   - **Matching `KnownHost`:** continue.
   - **None:** `TrustPrompt { kind: New }`.
   - **Different:** `TrustPrompt { kind: Changed }`.
   - **Trusting:** writes or replaces the record, then continues.
   - **Declining:** gives `Closed(TrustRejected)`, or `Closed(HostKeyChanged)` for a changed key.
4. **Sign-in** follows §4.
   - **Saved credential rejected:** one `CredentialPrompt { reason: Rejected }` with the username prefilled. A second failure gives `Closed(AuthFailed)`.
   - **Cancelling any prompt:** `Closed(UserClosed)`.
5. **Saving a typed credential:**
   - Held in Rust (zeroized on drop) until sign-in succeeds.
   - Then Rust creates a `Credential` (named "user@host") and sets the **host's** credential to it.
   - If the resolved credential came from the host itself, it updates that credential instead (`saving_replaces = true`, labelled "Update saved password").
   - A credential inherited from a folder is never overwritten from a prompt.
6. PTY, shell, `initial_command` → `Connected`.

### Keepalive and loss

- russh keepalive uses the effective `keepalive_secs` (built-in default 30). **Three missed replies** count as a lost connection, as do TCP and SSH errors.
- Swift forwards `NWPathMonitor` changes through `network_changed`.
  - **"Unavailable":** nothing happens until a keepalive or I/O fails.
  - **"Available":** retries any session that is waiting to reconnect immediately.

### Reconnect

- Only a session that reached **Connected** reconnects automatically. A failure on the first connect goes straight to `Closed`.
- **Backoff:** 1, 2, 4, 8, 16, then every 30 s, with an immediate retry when the network comes back. After **5 minutes** without success → `Closed(Network { Lost })`.
- **Host key:** must still match. A changed key stops the retries and raises the changed-key `TrustPrompt`.
- **Credentials:** a credential typed into a prompt is kept in the session's memory until the session closes, so reconnects don't prompt again. A saved credential is re-read from the vault on each attempt.
- **Fresh shell:** a reconnect starts a new shell.
  - Rust emits `Reconnected`; Swift writes a dim `── reconnected HH:MM ──` line.
  - The scrollback is kept, and `initial_command` runs again.
- **Clean remote exit** (`exit`, server shutdown with an exit status) → `Closed(RemoteClosed)`, never reconnected automatically.

### Platform events

- **iOS backgrounding:** request a background-task grant (`beginBackgroundTask`) so brief app switches don't drop sessions. When iOS suspends the app, connections die. On returning to the foreground, every session that was Connected reconnects (the rules above).
- **Mac sleep and wake:** handled as a lost connection.
- **Vault auto-lock:** sessions keep running behind the lock screen, and the existing privacy overlay covers them. Unlocking reveals them unchanged.
- **Quitting the Mac app** with connected sessions asks "Quit and close N sessions?".

### Tab persistence

- `SessionStore` saves `{ tabs: [endpoint_id], selected }` as JSON in Application Support whenever the list changes. There are no secrets and no titles.
- After unlock, tabs are restored **disconnected**, showing "Not connected" with **Connect**.
  - A tab whose endpoint no longer exists is dropped.
  - A tab whose endpoint is in Trash shows "This connection is in the Trash" and can only be closed.
- Editing a connection never touches an open session; the change applies on the next connect or reconnect.

## 7. UI

### Mac, and iPad at regular width

- **Center column:**
  - With no tabs, it shows today's summary view, and its Connect buttons are enabled.
  - With tabs, a custom `SessionTabBar` sits over the active tab. SwiftUI's `TabView` can't do closable, reorderable document tabs on both platforms.
- **Sidebar selection** still drives the inspector and never switches tabs.
- **Tab item:**
  - Shows "computer · SSH" and a status dot: green Connected; amber Connecting, Authenticating or Reconnecting; red Closed; grey Not connected.
  - The remote title appears as a tooltip; a close button appears on hover.
  - Drag to reorder.
  - Context menu: Close, Reconnect, Duplicate, Edit Connection.
  - A bell in a background tab shows a badge until the tab is selected.
- **Shortcuts:**
  - ⌘↩ connect.
  - ⌘W close tab. A Connected tab asks first; a Settings toggle, "Confirm before closing a connected tab" (on by default), turns this off.
  - ⌘1–9 select a tab; ⌃Tab and ⌃⇧Tab next and previous.
  - ⌘+, ⌘− and ⌘0 set the font size for that tab only (not saved).

### Terminal view

- `TerminalTabView` wraps SwiftTerm's `TerminalView` (`NSViewRepresentable` and `UIViewRepresentable`).
- **Bytes:** `Output` events are fed to the terminal. The terminal's send delegate calls `SshSession.send`. Size changes are debounced (~150 ms) into `resize`.
- **Font and size** come from `EffectiveSsh`:
  - The built-in default font is SF Mono, 13 pt on Mac and 12 pt on iPhone and iPad.
  - An unknown font family falls back to the system monospaced font.
- **Themes:**
  - Built in: `default` (follows light and dark), `solarized-dark`, `solarized-light`, `dracula`.
  - An unknown theme name falls back to `default`.
  - The inspector's theme field becomes a picker of these.
- **Scrollback:** 10,000 lines.
- **Copy and paste:** ⌘C and ⌘V on Mac; the edit menu on iOS.
- **Overlays inside the tab**, with the scrollback visible underneath:
  - **Connecting, Authenticating, Reconnecting:** a spinner, the attempt and next retry, and Cancel.
  - **Closed:** a plain-language reason (§8) with **Reconnect** and **Edit Connection**.
  - **Not connected** (restored): **Connect**.
- **Prompt sheets** are attached to the tab:
  - **Trust:** the key type and fingerprint.
    - For a new key: **Trust and Connect** and **Cancel**.
    - For a changed key: a red warning, the old and new fingerprints, **Cancel** as the default, and **Replace Key and Connect** behind a second confirmation.
  - **Credential:** the username and password (or key passphrase) fields, with the "Save to this computer" or "Update saved password" toggle when `can_save`.
  - **Keyboard-interactive:** the server's name and instructions, then one field per prompt; secure fields where `echo` is false.

### iPhone, and iPad at compact width

- The tree stays the root. Opening a session presents a full-screen session view with the **tab strip at the top**:
  - **☰** back to the tree (sessions stay open).
  - Scrollable tab chips with status dots.
  - **＋** to open the tree and add a session.
- Swipe on the strip to switch tabs. Long-press a chip for Close, Reconnect, Duplicate, Edit Connection.
- The tree shows an "N sessions" pill that returns to the last tab.
- In landscape the strip hides itself; tapping the top edge or a small floating tabs button brings it back.
- **Extra keys row** (the input accessory above the software keyboard):
  - Esc, Ctrl and Alt (sticky: tap once to latch for one key, twice to lock), Tab, arrow keys, `|`, `~`, `/`, `-`.
  - A second page with F1–F12, Home, End, PgUp and PgDn.
  - The row is hidden while a hardware keyboard is attached.

### Keys UI (Credentials manager and the credential editor)

- **New SSH Key…:** a name, a username and an optional passphrase. Calls `generate_ssh_key`, then shows the public key.
- **Import SSH Key…:**
  - A file importer (Files or Finder) or a paste field.
  - If the key is encrypted, a passphrase field and a "Save passphrase" toggle.
  - Errors are shown inline.
- An SSH key credential shows its **public key** (an OpenSSH line in monospace) with **Copy** and **Share**, its type and its SHA256 fingerprint.

### Mac entitlements

Add `com.apple.security.network.client` to both macOS entitlements files (signed and ad-hoc).

## 8. Errors

| `CloseReason` | Message (example) | Actions |
|---|---|---|
| `Network { Dns }` | "Couldn't find db01.example.com." | Reconnect, Edit Connection |
| `Network { Refused }` | "db01 refused the connection on port 22." | Reconnect, Edit Connection |
| `Network { Timeout / Unreachable }` | "db01 didn't respond." | Reconnect, Edit Connection |
| `Network { Lost }` | "The connection to db01 was lost." | Reconnect |
| `AuthFailed` | "Sign-in to db01 failed." | Reconnect, Edit Connection |
| `TrustRejected` / `HostKeyChanged` | "Not connected: the host key wasn't trusted." | Reconnect |
| `Unsupported { what }` | "db01 needs something Halo doesn't support yet: …" | Edit Connection |
| `RemoteClosed` | "Session ended." (plus the exit status when it isn't 0) | Reconnect |
| `UserClosed` | (the tab closes, or shows "Not connected" if the close came from a prompt) | Connect |
| `Internal` | "Something went wrong in Halo." | Reconnect |

- No message or log line contains a secret. Addresses in logs go through the existing redaction rule.
- Key import and generation errors use `HaloError` with the new kinds (§5) and are shown inline in the form.

## 9. Testing

**Rust (Linux CI, no Docker)**
- **Shared in-process russh server**, configurable per test: users, passwords, authorized keys, keyboard-interactive scripts, host key, an echo shell, exit codes, and a "drop the connection" switch.
- **`proto-ssh`:**
  - Sign-in by password, keyboard-interactive (a single password prompt, and a two-question OTP script), and Ed25519, ECDSA and RSA keys.
  - An encrypted key with and without a passphrase; a wrong password.
  - New and changed host keys.
  - PTY echo, window-change, exit status, and the 15 s timeout (to an unroutable address, using paused time where possible).
- **Keys:**
  - Parse every checked-in test-only fixture: OpenSSH and PEM, plain and encrypted.
  - Generate → OpenSSH text → parse round trip.
  - Fingerprints equal to values recorded from `ssh-keygen -lf` for the fixtures.
- **`session`**, using a fake `ProtocolDriver` and Tokio's paused clock:
  - The backoff sequence and the 5-minute give-up.
  - No reconnect after a first-connect failure.
  - An immediate retry on `network_changed(true)`.
  - Stopping on a changed host key mid-reconnect.
  - One re-prompt and no more after a rejected saved credential.
  - Prompted secrets reused on reconnect and zeroized on close.
  - Output coalescing into 64 KiB events and the 1 MiB pause.
  - `Reconnected` emitted once per reconnect.
- **`core-store`:** add, find and replace `KnownHost` records, encrypted at rest, with one record per host and port.
- **`ffi`:** `open_ssh` → events → `send`/`resize` → `close`, end to end against the in-process server. Also the save-on-success credential flow, and that the saved credential is assigned to the host.

**App (macOS CI)**
- **`crates/test-sshd`:** a binary that runs the shared server on `127.0.0.1:2222` with a fixed test user and password (test-only values kept in the crate) and an echo shell.
  - The `apple` job builds it and starts it in the background before `xcodebuild test`, then stops it.
  - The iOS simulator shares the Mac's network, so iOS UI tests reach it too.
- **UI tests:**
  - Add a computer at `127.0.0.1` with SSH on port 2222 → Connect → accept the trust prompt → sign in with "Save" on → type `echo hello` → see `hello`.
  - ⌘W shows the confirmation.
  - iPhone: two tabs, ☰ back to the tree, the sessions pill returns.
  - Relaunch: tabs come back as "Not connected".
  - Generate a key: the public key is shown.
- **Manual checklist:**
  - Real OpenSSH on Linux and macOS.
  - `vim`, `htop` and `tmux` rendering.
  - A Wi-Fi to cellular switch.
  - Backgrounding for 10 s and for 5 minutes.
  - An iPad with a hardware keyboard.
  - VoiceOver on the tab bar and strip.

## 10. Delivery

- **Plan C1 (Rust):**
  - `KnownHost` model and repository.
  - `proto-ssh`, with the test server and fixtures.
  - `session`.
  - The FFI session and key APIs plus the new error kinds.
  - `test-sshd`.
  - CI: the Rust gate covers the new crates; the `apple` job builds `test-sshd`.
- **Plan C2 (Swift):**
  - SwiftTerm package.
  - `SessionStore` and tab persistence.
  - `SessionTabBar` and `TerminalTabView` with overlays and prompt sheets.
  - The iPhone strip, pill and extra keys row.
  - The keys UI, the theme picker and the Settings toggle.
  - The network-monitor and backgrounding glue.
  - The entitlement, the UI tests, and CI starting `test-sshd`.
- C2 depends on C1's FFI. It can be written while C1 is being built, using the generated Swift API from C1's FFI task as its reference, as B2 did with B1.
- The workspace MSRV stays as it is unless russh requires more. Raise `rust-version` if it does.

## 11. Changes made while planning C1

- **Test server crate:** it is `crates/ssh-testserver` (`halo-ssh-testserver`), and the `test-sshd` binary lives inside it. The spec named a separate `crates/test-sshd` and a shared module.
- **Key generation and import:**
  - `generate_ssh_key(name, username)` takes no passphrase. The vault already encrypts the key, and there's no key export in this milestone.
  - `import_ssh_key` gains `save_passphrase: bool`. The passphrase is always checked, and kept only if asked.
- **`SshSession.reconnect()`** only skips the current backoff wait. Reconnecting a `Closed` tab means opening a new session; Plan C2 swaps the tab's session object.
- **Initial command:** it is sent followed by `\r`, as if the user pressed Return, not `\n`.
- **Saving a typed password:**
  - It updates the host's or connection's own *password* credential.
  - Otherwise it creates a new credential named `user@address`. The new credential is set on the connection when the connection has its own credential setting, and on the host otherwise.
  - A rejected key credential is never turned into a password credential.
  - A typed key passphrase is offered for saving only when the key credential is the host's or connection's own.
- **Connect timeout (15 s):** it covers name lookup, TCP and the handshake up to the host-key check. It stops while the user decides about the key.
- **Malformed SSH:** errors (`Protocol`) close as `Internal` and are not retried.
- **Vault locked during a reconnect:** the session uses the last resolved target, and the host key it already accepted.
- **`KnownHost.added_at_ms`** is spelled out in milliseconds (the spec said `added_at`).

## 12. Changes made while planning C2

- **Saved tabs file:** `session-tabs.json` in Halo's data folder stores each tab's **host id and endpoint id**. The spec said endpoint ids only; there's no FFI lookup from endpoint to host.
- **Cursor:** the terminal uses a **steady block cursor**. It's Terminal.app's default and saves battery, and a blinking caret also keeps XCUITest from ever seeing the app idle (each UI step then waits 60 s). Programs can still change the cursor style.
- **iPhone taps:** tapping a computer in the tree, or in Favorites, connects its default connection when that connection is SSH, and otherwise opens the editor. Swiping offers **Edit**. Search results still open the editor.
- **Mac menus:** ⌘W closes the selected tab, or the window when no tabs are open. It replaces File ▸ Close. A new **Session** menu has:
  - Connect (⌘↩) and Connect in New Tab (⌥⌘↩);
  - next and previous tab (⌃Tab / ⌃⇧Tab), and tabs 1–9 (⌘9 is the last tab);
  - Bigger, Smaller and Actual Size (⌘+ / ⌘− / ⌘0).

  On iPad, the same shortcuts come from hidden buttons, and a toolbar **Connect** button handles ⌘↩.
- **Edit Connection:** on Mac and iPad it selects that connection in the sidebar and opens the inspector. On iPhone it closes the sessions screen and pushes the connection's editor.
- **Notice banners** (C1 fix round): `SessionEvent.notice` shows a dismissible banner over the terminal, which fades after 10 s.
- **New SSH keys in the credential editor** go through `importSshKey`, which checks the key and its passphrase. The editor offers **Save passphrase**, on by default. Editing an existing key credential still uses `updateCredential`.
- **Returning to the foreground** calls `networkChanged(true)`, so sessions already waiting to reconnect retry at once. A connection that iOS killed while suspended is noticed when the socket errors, or by keepalive within about 90 s. Checking a session on return is a follow-up; see the manual checklist.
