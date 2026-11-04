# Halo Proxmox Console — Design

**Status:** Design approved, 2026-11-03
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This adds a fifth connection type after the parent's build steps.
**Builds on:**
- the VNC and Screen Sharing milestone (`2026-10-23-halo-vnc-screen-sharing-design.md`, plans D1–D3): `proto-vnc`, the framebuffer, `MetalSessionView`, the input model, clipboard sync, graphical tabs and the session toolbar;
- the RDP milestone (`2026-10-27-halo-rdp-design.md`, plans E1–E3): `PinnedCert`, the certificate prompt, and the record-then-decide TLS verifier;
- the SSH milestone: the session layer, the pulled event stream, prompts and reconnects.

## 1. Goal and scope

The goal is to open a **Proxmox VE guest's console** — a QEMU VM or an LXC container — in a Halo graphical tab, the way the Proxmox web UI's noVNC console does, and to **power-manage** that guest from the tab.

Proxmox's console is ordinary RFB carried in binary WebSocket frames over the Proxmox API's TLS port (8006). Halo makes the same API calls the browser does, then runs its existing VNC client over the WebSocket.

**In scope**
- A new `halo-tls` crate holding the certificate code moved out of `proto-rdp` (§3).
- `proto-vnc` running over any byte stream, not only TCP (§4).
- A new `proto-proxmox` crate: TLS, a small API client, and the WebSocket stream (§5).
- `Protocol::Proxmox` and its settings in `core-model` (§6).
- `ProxmoxDriver` in `session`, the start prompt, power commands, and the "guest is off" state (§7).
- FFI: opening a Proxmox tab, listing guests for the picker, power actions (§7).
- App: the inspector's guest row and picker, the toolbar's power menu, and the off screen (§8).
- `proxmox-testserver` with its `test-pved` binary, the tests, and a manual checklist (§10).

**Out of scope**
- Signing in with a user name and password (and so two-factor login). API tokens only.
- SPICE, and the xterm.js serial terminal (`termproxy`).
- Power actions from the sidebar without an open console.
- Importing a whole cluster as a folder of computers.
- Snapshots, migration, backups, hardware changes, suspend/resume.
- Proxmox Backup Server and Proxmox Mail Gateway.

**Decisions**

| Topic | Decision |
|---|---|
| Architecture | Approach A: `proto-proxmox` produces a byte stream over the WebSocket, and `proto-vnc` runs over it. No loopback bridge, no web view. |
| Sign-in | API tokens only, saved as an ordinary password credential: user name = token ID (`root@pam!halo`), password = token secret. Sent as `Authorization: PVEAPIToken=<id>=<secret>`. |
| Guests | VMs (`qemu`) and containers (`lxc`). The API paths differ only in that segment. |
| Choosing a guest | A picker in the inspector lists the cluster's guests (`/cluster/resources`); node, VM ID and type can also be typed. |
| Trust | TLS throughout. A certificate the OS trusts is accepted silently; otherwise `PinnedCert` and RDP's certificate prompt. No "not encrypted" acknowledgement. |
| Inner VNC sign-in | Security type 2 with the `password` `vncproxy` returns for a WebSocket console (§13). |
| Stopped guest on connect | Ask "*name* is stopped. Start it?"; on Start, start it and wait until it runs. A reconnect never asks. |
| Power controls | A power menu in the session toolbar: Reboot, Shut Down, Reset (VMs only), Stop, and Start when off. Each one asks first. Toolbar only. |
| After Shut Down or Stop | The tab shows "*name* is off" with Start and Close, and doesn't retry. |
| Tests | An in-process fake `pveproxy` bridging to `vnc-testserver`, `test-pved` on 127.0.0.1:8007 for UI tests, and a manual checklist against a real server. |
| Delivery | Plans **G1** (Rust) and **G2** (Swift). See §11. |

## 2. Repository layout

```
crates/tls/                    NEW halo-tls (moved from proto-rdp, behaviour unchanged)
  src/cert.rs                  CertInfo, fingerprint, system_trust, name matching, server_name
  src/recorder.rs              Recorder verifier, Presented, `within` (OS-trust time limit)
crates/proto-rdp               depends on halo-tls; keeps its RDP-specific upgrade in tls.rs
crates/proto-vnc               connect_stream() over any stream; connect() opens TCP and calls it
crates/proto-proxmox/          NEW halo-proto-proxmox
  src/tls.rs                   TLS to host:port; the first open yields CertInfo for the trust
                               decision; later opens must present the accepted fingerprint
  src/api.rs                   hyper 1 http1 client, one request per connection: guest_status,
                               power, vncproxy, list_guests
  src/ws.rs                    WebSocket upgrade (tokio-tungstenite over our TLS stream) and
                               WsStream: AsyncRead + AsyncWrite over binary frames
  src/token.rs                 ApiToken (id + secret; Debug hides the secret), header value
  src/error.rs                 ProxmoxError
crates/proxmox-testserver/     NEW fake pveproxy for tests; bin `test-pved`
crates/core-model, core-store  Protocol::Proxmox, ProxmoxSettings, ProxmoxGuest, Defaults.proxmox
crates/session/src/proxmox.rs  ProxmoxDriver, power commands, the guest-off state
crates/ffi                     Proxmox in open_graphical; list_proxmox_guests; power; StartGuest prompt
app/Halo/Inspector/            Proxmox section: guest row, Choose…, typed fields
app/Halo/Graphics/             SessionToolbar power menu; the off overlay
```

## 3. `halo-tls`

`proto-rdp/src/cert.rs` and the shared part of `proto-rdp/src/tls.rs` — the `Recorder` verifier (accepts any chain, keeps it, still checks the handshake signature against the certificate's key), `Presented`, `within` and `SYSTEM_TRUST_LIMIT` — move to `crates/tls` unchanged, along with their tests. `CertInfo::parse` returns a `halo_tls::Error`, which `proto-rdp` maps into `RdpError::Protocol` as it does now. `CertInfo.public_key` stays (CredSSP needs it; Proxmox ignores it).

The rule stays: ring by name, no aws-lc or OpenSSL in the app (`cargo tree -p halo-ffi -e normal` has none).

## 4. `proto-vnc` over any stream

- A trait alias `VncStream: AsyncRead + AsyncWrite + Unpin + Send + 'static`, with a blanket impl.
- `Handshake` and `Authed` hold `Box<dyn VncStream>` instead of `TcpStream`.
- `connect_stream(stream, timeout) -> Result<Handshake, VncError>` runs the RFB 3.8 greeting and reads the offered security types.
- `connect(params)` resolves, opens TCP, sets nodelay and keepalive as now, then calls `connect_stream`.
- `into_split()` becomes `tokio::io::split()`; `read_loop`, `write_loop`, `read_body_len`, `read_body` and `skip` take `ReadHalf` / `WriteHalf`.

Nothing else in the client changes. VNC and Screen Sharing behave exactly as before, and every existing test passes unchanged.

## 5. `proto-proxmox`

### 5.1 TLS

`open(host, port, timeout, expect: Option<&str>) -> Result<(TlsStream, CertInfo), ProxmoxError>`
- connects TCP (nodelay, keepalive), then TLS with `halo_tls::Recorder`, SNI from `server_name(host)`, ALPN `http/1.1`;
- returns the leaf's `CertInfo` so the driver can decide trust *after* the handshake and before anything is sent;
- with `expect` set (a fingerprint already accepted in this connect), a different leaf fails with `ProxmoxError::CertChanged` and nothing is sent.

### 5.2 API

`Api { host, port, token, accepted_sha256 }`. Every call opens a fresh TLS connection (with `expect`), sends one HTTP/1.1 request through `hyper::client::conn::http1`, and reads a JSON body capped at 4 MiB. Paths are under `/api2/json`; `{type}` is `qemu` or `lxc`.

| Call | Request | Returns |
|---|---|---|
| `guest_status` | `GET /nodes/{node}/{type}/{vmid}/status/current` | `GuestStatus { status: Running\|Stopped\|Paused\|Other(String), name, uptime_secs }` |
| `power(action)` | `POST /nodes/{node}/{type}/{vmid}/status/{start\|reboot\|shutdown\|reset\|stop}` | the task's UPID |
| `task_status` | `GET /nodes/{node}/tasks/{upid}/status` | `Running` or `Stopped { exitstatus }` |
| `vncproxy` | `POST /nodes/{node}/{type}/{vmid}/vncproxy` with `websocket=1`; for a container also `width` and `height` (§13) | `VncProxy { port, ticket, password }` (ticket and password zeroized on drop); no `password` → `ProxmoxError::TooOld` |
| `list_guests` | `GET /cluster/resources?type=vm` | `Vec<GuestSummary { node, vmid, kind, name, status }>`, templates left out |

HTTP errors map to `ProxmoxError`: 401 → `Unauthorized`, 403 → `Forbidden(message)`, 404 or a "no such VM/node" message → `NoSuchGuest`, 5xx → `Server(message)`. The message comes from Proxmox's JSON (`message`, or the `errors` map flattened), trimmed to 200 characters.

### 5.3 WebSocket

`connect_console(api, guest, proxy) -> Result<WsStream, ProxmoxError>`
- opens a new TLS connection with `expect`;
- upgrades with `tokio_tungstenite::client_async_with_config` to `wss://{host}:{port}/api2/json/nodes/{node}/{type}/{vmid}/vncwebsocket?port={port}&vncticket={ticket}` (ticket percent-encoded), sending the token header and `Sec-WebSocket-Protocol: binary`;
- limits frames to 64 MiB, matching `proto-vnc`'s `MAX_BODY`.

`WsStream` implements `AsyncRead + AsyncWrite`: reads drain binary frames (text frames are a protocol error), pings are answered, a close frame ends the stream as EOF, and each write becomes one binary frame. `proto-vnc` sees an ordinary byte stream.

Steps 4 and 5 of §7.1 run back-to-back, because the ticket is single-use and expires after about 10 seconds.

## 6. Model

```rust
pub enum Protocol { Rdp, Ssh, Vnc, ScreenSharing, Proxmox }      // default port 8006

pub enum GuestKind { Qemu, Lxc }

pub struct ProxmoxGuest {
    pub node: String,
    pub vmid: u32,
    pub kind: GuestKind,
    /// Display only, from the picker: "web-01 (104)".
    pub name: Option<String>,
}

pub struct ProxmoxSettings {
    /// Which guest; per computer, never inherited. None until one is chosen.
    pub guest: Option<ProxmoxGuest>,
    /// The console's display settings, inherited as VNC's are.
    pub console: VncSettings,
}

// Defaults gains (with #[serde(default)], since older records lack it):
pub proxmox: ProtocolDefaults<VncSettings>,
```

- Folders hand down the credential, port and console settings; the guest lives only on the computer. A "Proxmox" folder holding the token, with a computer per guest, is the expected setup.
- `resolve.rs` resolves `console` with `resolve_vnc`. `EffectiveSettings::Proxmox` carries the guest and the effective VNC settings.
- `PinnedCert.protocol` is `Protocol::Proxmox` for these pins.
- Sync: an older Halo can't decode a `Proxmox` endpoint. G1 stamps those records with schema 3: a computer with a Proxmox endpoint, or a folder with non-default Proxmox defaults. An older app on another device keeps such records untouched and read-only, the way `core-store` already handles records from a newer app. Everything else stays at 2 (see §13).
- The inspector's protocol name is "Proxmox Console".

## 7. Session and FFI

### 7.1 Connecting (`ProxmoxDriver::connect`)

1. **Connecting.** `open()` to `host:port`. If the chain is trusted by the system (within `SYSTEM_TRUST_LIMIT`) and names the host, accept it. Otherwise match against `PinnedCert`: a match is accepted; a new or changed certificate drops the connection and asks with the certificate prompt (`CertificateKind::New` / `Changed`), as RDP does. On accept the pin is saved. A reconnect never prompts: an unpinned or changed certificate fails with `TrustRejected` / `HostKeyChanged`.
2. **Authenticating.** `guest_status`. On `Unauthorized`, ask for credentials with a new `CredentialPromptKind::ApiToken { id_hint }`, which the app shows with "Token ID" and "Secret" fields and the saved token ID as the hint, and retry, using VNC's loop: typed credentials are remembered for the session and can be saved; a reconnect never prompts. `Forbidden` ends with "The token can't open this console (needs VM.Audit and VM.Console)." `NoSuchGuest` ends with "No guest 104 on pve2." No guest set ends with "Choose a guest in the inspector first."
3. **Stopped guest.** If the status is Stopped, a first connect asks with the new prompt `StartGuest { name }` → bool. On Start: `power(Start)`, then poll `guest_status` every second until Running (at most 60 s; otherwise "web-01 didn't start in time"). On Cancel: `Cancelled`. A reconnect doesn't ask; it ends in the off state (§7.3). Paused guests are connected as they are; the console shows the paused screen.
4. **`vncproxy`.**
5. **`connect_console`.**
6. **VNC.** `proto_vnc::connect_stream(ws)`; require security type 2 and `auth_vnc(password)`. If type 2 isn't offered, fail with `Unsupported("security type")`. Then the existing VNC init, encodings and update loop.
7. **Connected.** The driver returns the same `VncSessionReader` / `VncSessionWriter` as `VncDriver`, so the graphical session, framebuffer, input, clipboard and resize don't change.

Every attempt, reconnects included, repeats steps 1–6: tickets are single-use. No connection is held open across a prompt.

### 7.2 Power actions

A new `SessionCommand::Power(PowerAction)`, where `PowerAction` is `Start | Reboot | Shutdown | Reset | Stop`. The driver runs it as a one-off API call with the session's accepted fingerprint and token, so it never prompts.
- `Reset` on a container is refused before any call (the app hides it).
- The driver polls `task_status` (every second, up to 2 minutes for Shutdown, 30 s otherwise). A failed task or API error becomes a `SessionEvent::Notice`: a 403 reads "This token can't power-manage web-01 (needs VM.PowerMgmt)". A Shutdown still running after 2 minutes reads "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
- A new `SessionEvent::GuestStatus { state, uptime_secs }` is sent on connect and after each action, for the menu's header.

### 7.3 Reboot, reset and the off state

- **Reboot / Reset:** QEMU's VNC server usually survives, so the console just redraws. If the WebSocket drops (as container consoles do), the normal reconnect loop opens a new console.
- **Shut Down / Stop** (or any reconnect that finds the guest Stopped): the session moves to a new `SessionState::GuestOff`, which doesn't retry. The app shows the off screen. `SessionCommand::Power(Start)` from that state starts the guest, waits as in §7.1 step 3, then connects as a reconnect would (no prompts).
- An intentional Shut Down marks the driver so the drop that follows goes straight to `GuestOff` rather than to "Reconnecting".

### 7.4 FFI

- `open_graphical` accepts Proxmox endpoints (same `GraphicalSession` object as VNC and RDP).
- `GraphicalSession::power(action)`.
- `list_proxmox_guests(endpoint_id) -> Vec<GuestSummary>` for the picker. It runs §7.1 steps 1–2 (trust, then token) with the same prompt objects a session uses, so the app answers them with the same prompt sheet, then makes one `list_guests` call. A pin or typed token accepted here is saved exactly as a connect would save it.
- The new prompt (`StartGuest`), event (`GuestStatus`) and state (`GuestOff`) are added to the Swift API record, `docs/superpowers/plans/<G1 date>-halo-ffi-proxmox-swift-api.txt` (dated when G1 is written, like the others).

## 8. App

**Inspector.** "Proxmox Console" appears in the protocol picker. Its section has host, port (8006), credential, then a **Guest** row showing "web-01 · VM 104 on pve2" (or "None chosen") with **Choose…**. The picker is a searchable list of name, ID, node, VM/CT and a running dot. Picking one saves the guest. An **Advanced** disclosure has typed node, VM ID and type fields. Console settings are VNC's. The credential editor shows "Token ID (user@realm!name)" and "Secret" labels when the credential is used by a Proxmox connection, with a link to the setup help.

**Session.** The existing graphical tab, Metal view, keys bar and toolbar.

**Power menu** (`SessionToolbar`, Proxmox tabs only). The header shows the state ("Running · up 3 d").

| Item | VM | Container | Confirmation |
|---|---|---|---|
| Reboot | ✓ | ✓ | "Reboot web-01?" (asks the guest OS) |
| Shut Down | ✓ | ✓ | "Shut down web-01?" (asks the guest OS) |
| Reset | ✓ | hidden | "Reset web-01? This is like pressing the reset button; unsaved work is lost." Destructive style. |
| Stop | ✓ | ✓ | "Stop web-01? This is like pulling the power cord." Destructive style. |

Cancel is the default button in each confirmation. Start appears in the menu only when the guest is off.

**Off screen.** "*name* is off", with **Start** (primary) and **Close**. While starting: "Starting web-01…".

**Start prompt.** A sheet: "web-01 is stopped", with **Start** and **Cancel**.

**Setup help.** A short help page: create a token under Datacenter → Permissions → API Tokens, and give it `VM.Console`, `VM.Audit` and `VM.PowerMgmt` on `/vms` (or per guest) — either with privilege separation off, or by granting those to the token itself.

## 9. Errors

| Cause | `ConnectError` / shown |
|---|---|
| DNS, refused, timeout, unreachable, lost | `Network(…)`, as now |
| Certificate rejected / changed on reconnect | `TrustRejected` / `HostKeyChanged`, RDP's wording with "server" for "computer" |
| 401 after prompts, or on a reconnect | `AuthFailed("The API token was rejected.")` |
| 403 | `AuthFailed("The token can't open this console (needs VM.Audit and VM.Console).")` |
| Guest not found | `Internal` worded "No guest 104 on pve2." |
| Start timed out | `Internal` worded "web-01 didn't start in time." |
| No VNC password offered | `Unsupported("security type")` |
| No `password` from `vncproxy` | `Unsupported("This Proxmox VE is too old for Halo's console.")` |
| Other API errors | `Internal(server_message(...))` |
| WebSocket closed during the handshake | `Network(Lost)` |

Token secrets, tickets and generated passwords never appear in errors, logs or `Debug` output.

## 10. Testing

**`proxmox-testserver`** (never shipped):
- TLS from an `rcgen` self-signed certificate that can be rotated, ring by name;
- a hyper server answering `status/current`, the five power actions, `tasks/{upid}/status`, `vncproxy` and `/cluster/resources` from in-memory guests (VMs and containers), checking the token header (401 / 403 by token);
- `vncwebsocket` checking the ticket, port and token, then bridging binary frames to an in-process `vnc-testserver` requiring the generated password;
- hooks to fail any step, delay a start, ignore a shutdown, drop the WebSocket on reboot (container behaviour), and leave `password` out of `vncproxy` (an old server);
- `test-pved --port 8007` for UI tests, with a log on 8008 the UI tests read, as `test-vncd` does.

**Rust tests:**
- `halo-tls`: RDP's certificate tests, moved.
- `proto-vnc`: all existing tests over TCP, plus a handshake over `tokio::io::duplex`.
- `proto-proxmox`: `WsStream` framing (split frames, pings, close, text frame rejected); API parsing against JSON fixtures captured from a real PVE server in G1; error mapping; the token header; `ApiToken`'s `Debug` hides the secret.
- `session`: first connect asks for the certificate, then connects; a changed certificate on reconnect fails; a wrong token prompts, and a reconnect never prompts; stopped → Start prompt → started → connected; Cancel ends it; Reboot redraws; a container's dropped console reconnects; Shut Down → `GuestOff` → Start → connected; a Shutdown ignored for 2 minutes sends the notice (real time, with a short limit); Reset on a container is refused; 403 on a power action is a notice.
- `ffi`: open, power and `list_proxmox_guests` against the test server.

**Swift UI tests** against `test-pved`: choose a guest in the picker, connect and see pixels, each power action's confirmation, the off screen and Start.

**CI** builds and starts `test-pved` next to `test-sshd`, `test-vncd` and `test-rdpd`.

**Manual checklist** (`docs/superpowers/<G2 date>-proxmox-manual-checklist.md`) against a real Proxmox VE: a VM and a container; a self-signed and a Let's Encrypt certificate; a token with and without `VM.PowerMgmt`; each power action; a guest rebooting from inside; iPad and iPhone touch input; a cluster address that forwards to another node.

## 11. Delivery

- **G1 (Rust):**
  - last, with the user present, capturing API JSON fixtures and a console handshake from the user's Proxmox server with the `capture` example, confirming that an API token is accepted on `vncwebsocket` (§12). The token comes from `~/.config/halo-spikes/.env` and is never typed or printed;
  - `halo-tls`;
  - `proto-vnc` over any stream;
  - `proto-proxmox`;
  - `proxmox-testserver` and `test-pved`;
  - the model, `SCHEMA_VERSION` and storage;
  - `ProxmoxDriver`, power commands and `GuestOff`;
  - the FFI and the Swift API record;
  - building and starting `test-pved` in CI.
- **G2 (Swift):**
  - the inspector section, guest picker and credential labels;
  - Proxmox tabs, the start prompt, the power menu and the off screen;
  - setup help;
  - UI tests and the manual checklist.

## 12. Risks

- **API tokens on `vncwebsocket`.** `pveproxy` checks the token on the upgrade request as on any API call, and G1's capture step confirmed it against a real Proxmox VE on 2026-11-03 (settled; see §13).
- **Container consoles** may not support ExtendedDesktopSize, so "Resize remote to window" has no effect there, as with other VNC servers.
- **Ticket lifetime** is about 10 seconds, so `vncproxy` and the WebSocket run back-to-back with every prompt before them. A slow network could still miss it; the error then reads as a lost connection and the reconnect loop retries with a new ticket.
- **Cluster forwarding.** A WebSocket opened on one node for a guest on another relies on `pveproxy` forwarding it. The manual checklist covers it.

## 13. Changes made while planning G1

Read from Proxmox VE's source (`qemu-server` `src/PVE/API2/Qemu.pm` and `pve-container` `src/PVE/API2/LXC.pm`, as of 2026-11-03):

- **The inner sign-in is VNC authentication.** For a WebSocket console, `vncproxy` always generates an 8-character password (printable ASCII), returns it as `password`, and has QEMU (`qm vncproxy`) or the container's `vncterm -notls` check it with security type 2. The returned `ticket` is `<password>:<ticket>`; Halo sends it to `vncwebsocket` exactly as returned. VeNCrypt is used only by non-WebSocket consoles, so Halo never sees it.
- **`generate-password` is not sent.** It is deprecated for VMs, and the container endpoint (`additionalProperties => 0`) rejects it. A response without `password` comes from a release older than this behaviour and fails as `ProxmoxError::TooOld`.
- **A container console takes a size.** The container `vncproxy` accepts `width` (16–4096) and `height` (16–2160), so a container console opens at the window's size, clamped to those limits; `vncterm` can't be resized afterwards. A VM's `vncproxy` takes no size (it refuses parameters it doesn't list), so Halo sends the size only for a container.
- **Both calls go to the same host.** `vncproxy` starts its listener on the node that received the request (reaching another node's guest over SSH) and `vncwebsocket` connects to it on localhost, so Halo must send both to the same address — the computer's host, never a different node.
- **`vncwebsocket` is a GET** whose `port` must be 5900–5999 and whose `vncticket` is at most 512 characters; anything else from `vncproxy` is a protocol error.

Changes made while drafting G1:

- **The schema stamp is per record.** `SCHEMA_VERSION` is 3, but a row is stamped 3 only when it's a computer with a Proxmox endpoint or a folder with non-default Proxmox defaults (`node_schema`); every other row, deletions included, stays at `BASE_SCHEMA_VERSION` 2. A single bump would have made every record the new app writes unreadable on older apps. An older app keeps a Proxmox computer's row untouched and doesn't show it. A folder is stamped 3 when its Proxmox defaults differ from the default, because an older app would otherwise drop them when it re-saves the folder; on an older device such a folder is hidden and its computers show at the top level until the device upgrades. A folder with empty Proxmox defaults stays at 2.
- **The guest is one value when syncing.** `core-sync` treats `/kind/endpoints/*/settings/guest` as atomic, because the guest has a `kind` key and would otherwise merge field by field with its `node` and `vmid` from different devices.
- **`list_proxmox_guests` never prompts.** Rather than taking prompt objects, it returns `ProxmoxListError` (`NoGuestToken`, `Untrusted`, `CertificateChanged`, `TokenRejected`, `Forbidden`, `Network`, `Other`), and the app shows its own sheet. `trust_proxmox_certificate(endpoint_id, sha256)` pins the certificate last seen for that endpoint's address, and only if the fingerprint matches what was seen.
- **`ServerCertificate`** is the record's name for a certificate in that error, because the app already has a `CertificateDetails` of its own.
- **Pin lookup and storing are shared.** RDP and Proxmox both use `find_pin` and `store_pin`; RDP's behaviour is unchanged.
- **A restart has a grace window.** After Reboot or Reset the driver expects the guest to show Stopped briefly (a container's console drops as it goes down). For `restart_grace` (120 s) a reconnect that finds the guest stopped retries instead of showing the guest as off. Shut Down, Stop or a successful connect end the window (a Start leaves it, and the connect that follows clears it), as does a failed power action or a Reboot or Reset whose follow-up status is Running (see the outcome bullet below).
- **A pending power action outlasts the console.** If the console drops while Reboot, Reset, Shut Down or Stop is waiting for its task, the reader holds the loss back until the result arrives, not only for Shut Down and Stop. A successful Shut Down or Stop then ends in the off state.
- **A failed Start goes back to the off state.** Pressing Start replaces the off screen with Connecting, so a failure pushes a Notice and then `GuestOff` again.
- **`GuestOff` closes as `RemoteClosed`** with the message "The guest is off.", so no new `CloseReason` reaches the app.
- **Reset on a container is refused before any request.** `Api::power` returns an error for it, and the session shows a Notice ("dns is a container, which has no Reset. Use Reboot or Stop.") without calling Proxmox.
- **Fixtures are raw.** A `capture` feature on `proto-proxmox` (as on `proto-rdp`) adds `Api::get_raw` and `post_raw` and a `redact` function; the `capture` example saves Proxmox's own bodies with tickets, passwords, UPIDs and the token id replaced. CI builds and tests it.
- **`vncproxy`'s port is a string, and a missing guest is a 500.** Proxmox sends `"port": "5900"`, which the parser accepts as well as a number, and answers a guest that doesn't exist with HTTP 500 and "Configuration file ... does not exist", not 404. A "does not exist" message maps to `NoSuchGuest`, like a 404.
- **A WebSocket that ends without a close frame is the end of the stream.** Proxmox cuts the console that way when a guest stops, so `WsStream` reads it as EOF rather than an error.
- **The VNC writer flushes each message,** because a WebSocket stream holds a frame until it's flushed.
- **A power action's outcome is Ok, Failed or Slow.** Only a failure ends the restart window; a slow Reboot or Reset keeps it, and a Reboot or Reset whose follow-up status is Running ends it, because the guest is back.
- **A refused console upgrade on a first connect names the token.** A 401 on the `vncwebsocket` upgrade is `Network(Lost)` on a reconnect (a stale ticket, retried with a new one), but on a first connect it is `AuthFailed("Proxmox refused the console for this token.")`, so the user isn't left with "connection lost".
- **The ignored-shutdown session test uses real time with a short limit** rather than paused time (spec §10), because the test server answers over real sockets and paused time would fire the 15 s call timeouts.
- **Confirmed against a real Proxmox VE** (2026-11-03, a QEMU guest): an API token is accepted on `vncwebsocket`; the console offers only security type 2 and signs in with the generated password; `vncproxy`'s `port` is a string; the status, guest-list and `vncproxy` replies parse unchanged. The fixtures (`crates/proto-proxmox/tests/fixtures/qemu-*.json`) have node and guest names replaced. A container console wasn't captured.

## 14. Changes made while planning G2

- **The closed overlay shows Proxmox's own messages.** Elsewhere an internal error reads "Something went wrong in Halo."; a Proxmox tab shows its sentence ("No guest 104 on pve2.", "Choose a guest in the inspector first.") and offers Edit Connection next to Reconnect, since the guest is usually the fix.
- **The certificate prompt says "server" for Proxmox.** "Trust This Server?", port 8006 left out of the server line, Proxmox's renewal in the changed-certificate hint, and for a name that doesn't match: "Proxmox VE names its own certificate after the node, so this is usual for an address it doesn't list." RDP's wording is unchanged.
- **A Proxmox tab waits for its layout**, as RDP's does (at most 1 s), and sends the view's size in pixels. Rust uses it only for a container's console.
- **The tab reads its guest when it connects**, so the power menu names it before the console is up. The menu, its questions and the off screen call the guest by its saved name, else "VM 104" / "CT 200".
- **Start doesn't ask** in the power menu or on the off screen; only Reboot, Shut Down, Reset and Stop do. The menu offers only Start while the guest is off, and is disabled until a guest is chosen and the tab is connected or off.
- **The confirmations explain Reboot and Shut Down** as "Halo asks *name*'s operating system to restart / shut down."
- **The power menu's header** shows the largest whole unit of uptime ("up 3 d", "up 5 h", "up 12 min"), counted on from the last status, and just "Running" right after a start.
- **The start prompt** is titled "Start *name*?" and reads "*name* is stopped. Start it and connect to its console?"
- **The guest picker answers its own errors.** An unknown or changed certificate shows the certificate in the picker, with **Trust and Continue** (or **Trust the New Certificate**, destructive); no token, a rejected token and a 403 explain themselves and offer the setup help. The list is sorted by ID, searchable by name, ID and node.
- **Advanced's typed guest keeps the saved name** when the node, ID and type are unchanged; otherwise it has none until it's picked from the list. **Clear** removes the guest.
- **Token labels in the credential editor** show when a computer with a Proxmox connection uses the credential. A folder's credential used only through a folder's Proxmox defaults keeps the usual labels.
- **The setup help** is a sheet ("How to Make a Token…") opened from the token prompt, the credential editor and the picker's token errors.
- **UI tests use only container 200**, since the unit tests' end-to-end runs stop and start VMs 100 and 101 on the same `test-pved` and leave them as they found them.
