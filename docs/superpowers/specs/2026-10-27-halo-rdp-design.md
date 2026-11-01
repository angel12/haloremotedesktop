# Halo RDP — Design

**Status:** Design approved, 2026-10-27
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This is the second half of build step 5 ("VNC and Screen Sharing, then RDP, using the Metal pipeline"), and it refines parent §2, §3, §6 and §7.
**Builds on:**
- the VNC and Screen Sharing milestone (`2026-10-23-halo-vnc-screen-sharing-design.md`, plans D1–D3, merged as PRs #5–#7 with iPhone fixes in #8–#10): the framebuffer and its C interface, `MetalSessionView`, display modes, the input model, clipboard sync and graphical tabs;
- the SSH milestone: the session layer, the pulled event stream, prompts, reconnects and `KnownHost`;
- spike 1 (IronRDP on iOS), `docs/superpowers/spikes/2026-10-20-ironrdp-ios.md`, whose code is archived as tag `archive/spike-ironrdp`.

## 1. Goal and scope

The goal is to view and control Windows desktops over **RDP** in the same tabs as VNC and SSH, reusing D1–D3's graphical groundwork. RDP adds:
- TLS with certificate pinning;
- NLA sign-in;
- live resizing with Windows scaling;
- server pointer shapes;
- a Unicode clipboard;
- sound.

**In scope**
- **The `proto-rdp` crate on IronRDP (§4–§6):**
  - TLS, with NLA (CredSSP over NTLM, HYBRID and HYBRID_EX), or TLS alone when the connection's NLA setting is off;
  - RemoteFX at 32 bpp, then planar, interleaved and raw bitmaps;
  - Display Control resizing with Windows scaling, plus deactivation–reactivation;
  - pointer shapes from the server;
  - the clipboard channel (Unicode text);
  - the sound channel with PCM;
  - the auto-reconnect cookie;
  - keys as scancodes, and typed text as Unicode key events.
- **The `PinnedCert` trust record and the certificate prompt (§5).** The prompt also says whether the system's certificate authorities trust the certificate.
- **The `DpiScale::LowResolution` model variant** and the display scaling rules (§6, §8).
- **Session and FFI additions (§7):** `RdpDriver`, `CertificatePrompt`, the `RemoteClosed` message, `next_audio`, and the scale on `request_size`.
- **App (§8):**
  - RDP in graphical tabs;
  - the certificate sheet;
  - the Display Scaling menu;
  - sound playback;
  - RDP keys in Send Keys and the extra keys row.
- **Testing (§10):** the `rdp-testserver` crate with its `test-rdpd` binary, golden fixtures captured from a Windows 11 Pro host, the tests, and a manual checklist.

**Out of scope:**
- the graphics pipeline (GFX with AVC420/AVC444), which is its own milestone as the parent spec says;
- Kerberos sign-in and RD Gateway;
- multiple monitors;
- drive, printer, smart-card and microphone redirection;
- compressed audio formats (AAC, Opus, ADPCM);
- files on the clipboard;
- RemoteApp, and importing `.rdp` files;
- Standard RDP Security (RC4 without TLS), which is refused;
- server-initiated pointer moves;
- syncing `PinnedCert` records, which are stored ready for `core-sync`, as `KnownHost` and `InsecureAck` records are.

**Decisions**

| Topic | Decision |
|---|---|
| Library | IronRDP library crates at the spike's versions plus `ironrdp-cliprdr` 0.7, `-rdpsnd` 0.9, `-svc` 0.8 and `-input` 0.7. Not `ironrdp-client` (an app crate) and not `ironrdp-tls` (no certificate checks, honours `SSLKEYLOGFILE`). |
| Test host | Windows 11 Pro, which allows 32 bpp, so RemoteFX runs. A 16 bpp session (the `color_depth` setting) covers interleaved and planar. |
| Certificates | Pin on first use, always: the first connection asks once and pins the SHA-256, and a later change is a hard warning, as with SSH host keys. The prompt also says whether the system's certificate authorities trust the certificate; trust by them alone never skips the prompt. |
| ⌘ key | Sends the Windows key, as in VNC (where it sends Super). |
| Sound | In scope: RDPSND with uncompressed PCM, played through AVAudioEngine, following the existing local / remote / off setting. |
| Display scaling | One per-connection setting (the existing `dpi_scale`), inheritable and switchable live from the toolbar: **Auto** (pixels at the screen's scale), **n%** (pixels with Windows at n%) or **Low resolution** (points at 100%). |
| Tests | An in-process `rdp-testserver` on `ironrdp-server`, `test-rdpd` for UI tests, and golden-frame fixtures captured once from the Windows 11 host. |
| Pixels | IronRDP's `ActiveStage` decodes into its own BGRA image on a dedicated thread per connection; changed rectangles are copied into the shared `Framebuffer`. |
| Sound path | A second pulled stream, `GraphicalSession.next_audio()`, separate from the event stream. |
| Delivery | Plans **E1** (Rust), **E2** (Swift display and trust) and **E3** (Swift input, sound, UI tests, CI). See §11. |

## 2. Repository layout

```
crates/proto-rdp/              halo-proto-rdp
  src/connect.rs               TCP, X.224, the TLS upgrade, the CredSSP loop, connector steps
  src/tls.rs                   rustls + ring client; records the leaf certificate; system CA check (information only)
  src/cert.rs                  CertInfo: SHA-256, subject, issuer, validity, public key for CredSSP
  src/session.rs               ActiveStage on a `halo-rdp-session` thread; damage → Framebuffer
  src/input.rs                 HID usage → scancode table, text → Unicode events, wheel accumulation, 15-event split
  src/clipboard.rs             cliprdr backend (CF_UNICODETEXT)
  src/sound.rs                 rdpsnd handler (PCM) → bounded audio queue
  src/display.rs               Display Control requests, size and scale clamping
  src/error.rs                 RdpError; NTSTATUS and ErrorInfo → messages
crates/rdp-testserver/         in-process RDP server on ironrdp-server; bin `test-rdpd`
crates/core-model, core-store  PinnedCert record; DpiScale::LowResolution
crates/session                 RdpDriver and RdpEnvironment; CertificatePrompt; RemoteClosed message; audio queue
crates/ffi                     open_graphical takes RDP; GraphicalOpen; next_audio; request_size scale
app/Halo/Graphics, Sessions    RDP settings, certificate sheet, Display Scaling menu, AudioPlayer, RDP keys
```

The workspace `rust-version` is already 1.89, which IronRDP requires. The Rust build keeps `IPHONEOS_DEPLOYMENT_TARGET` and `MACOSX_DEPLOYMENT_TARGET` matched to the app (parent §2), because ring's C objects otherwise target the SDK's minimum OS.

## 3. What is reused, and what is new

| Area | Reused from D1–D3 | New for RDP |
|---|---|---|
| Framebuffer | `Framebuffer`, damage merging, epochs, the C interface | Nothing |
| Display | `MetalSessionView`, renderer, Smart sizing and Actual size, zoom, the cursor overlay, low-memory handling | The Display Scaling menu; an initial size at open |
| Input | `InputEvent`, Mac capture and the ⌃⌥⌘ escape, iOS trackpad and direct touch, the extra keys row, `PointerThrottle` | HID → scancodes in Rust; RDP's Send Keys list |
| Clipboard | `ClipboardSync` and its rules | Unicode text instead of Latin-1 |
| Tabs | `SessionStore`, tabs, overlays, prompt sheets, persistence, Notices | `canConnect` and `isGraphical` include RDP |
| Trust | `answer_trust`, the `KnownHost` handling of locked vaults and reconnects | `PinnedCert`, `CertificatePrompt` and its sheet |
| Sound | — | `next_audio`, `AudioPlayer` |

## 4. `proto-rdp`: connecting and signing in

**Connect sequence.** Each phase is reported, as in the spike's `connect`:
1. **TCP** with a 15 s timeout, and TCP keepalive (30 s idle, then 3 probes 10 s apart) as in VNC D1.
2. **X.224 negotiation:**
   - with NLA on, Halo asks for HYBRID_EX, HYBRID or SSL;
   - with NLA off, it asks for SSL only.
   - A server that offers only Standard RDP Security closes as `Unsupported("This computer only offers RDP without TLS.")`.
   - A server that requires NLA while the connection has it off closes as `Unsupported("This computer requires Network Level Authentication. Turn on NLA for this connection.")`.
3. **TLS upgrade:** tokio-rustls with the ring provider, and no key log.
   - The custom verifier still checks the handshake signature against the certificate's public key.
   - It accepts any chain and records the leaf certificate.
4. **Trust (§5)** runs after the handshake and before anything else is sent, so no prompt runs inside rustls, and no credentials leave until the certificate is trusted.
5. **`Authenticating`** is reported (not on reconnects, as for VNC).
6. **CredSSP:** the spike's step-by-step loop, NTLM only, with no `NetworkClient`. The server public key comes from the trusted certificate.
7. **The connector's remaining steps** run until `Connected`, and `DesktopResized` is the first event, as in VNC.

**Connector settings**, from the spike's `connector_config`:
- the platform (iOS or macOS);
- K64 bulk compression;
- the desktop size and scale from `GraphicalOpen` (§7);
- the color depth from the `color_depth` setting (built-in default 32 bpp). RemoteFX is advertised only at 32 bpp; planar, interleaved and raw are always available.
- Software pointer rendering is off.
- The audio flags follow §6.
- The keyboard layout is the Windows KLID for the `keyboard_layout` setting. "auto" means the hardware keyboard's layout, which the app passes as a BCP-47 tag. A small table maps common tags (en-US, en-GB, de-DE, fr-FR, es-ES, it-IT, nl-NL, sv-SE, ja-JP and so on), and unknown tags fall back to 0x0409.

**User names.** The credential's `username` and `domain` become NTLM's user and domain:
1. a non-empty `domain` field is used as it is;
2. otherwise `DOMAIN\user` is split at the first backslash;
3. `user@domain` (a UPN, or a Microsoft account's email address) is passed whole with an empty domain, which NTLM accepts;
4. `.\user` means a local account (domain `.`).

The credential prompt's user-name field hints "DOMAIN\user or user@domain".

**Sign-in failures:**
- CredSSP's NTSTATUS, or HYBRID_EX's Early User Authorization Result, becomes `AuthFailed(message)`. The messages are:
  - "The user name or password is incorrect.";
  - "The password has expired.";
  - "The account is locked.";
  - "The account is disabled.";
  - "This account isn't allowed to sign in remotely.".
- **Retries:** a failure re-prompts once with the message, as VNC does (D2 §14). Each retry opens a fresh connection, so no socket is held open while a prompt waits, and a reconnect never prompts.
- **Saving works as for VNC:**
  - a typed credential is kept for this session's reconnects, keyed by host and port;
  - "Save" writes it to the connection;
  - a saved credential is read afresh for every attempt.
- Unlike a VNC password, RDP credentials inherit as usual, because NTLM doesn't expose the password to offline guessing the way security type 2 does.

**NLA off:** the credentials go in the Client Info PDU for automatic sign-in, inside TLS. If there are none, Windows shows its own sign-in screen in the session.

## 5. Trust: `PinnedCert` and the certificate prompt

- **Record:** `PinnedCert { id, host, port, protocol, sha256, subject, not_after_ms, added_at_ms }`.
  - It's encrypted and stored like `KnownHost`.
  - There's one record per `(host, port)`, with the host normalized by `KnownHost::normalize_host`.
  - Accepting a changed certificate replaces the record.
  - `sha256` is the SHA-256 of the leaf certificate's DER, written as uppercase hex pairs separated by colons.
- **The check runs in order:**
  1. a pin that matches connects silently;
  2. no pin asks as **New**;
  3. a pin that differs asks as **Changed**.
- **System trust (information only):**
  - `rustls-platform-verifier` checks the chain and name: Security.framework on Apple, so roots that MDM or the user installed count.
  - It gives `trusted_by_system` and `name_matches`.
  - Neither one skips the prompt.
- **Event:** `CertificatePrompt { prompt_id, host, port, sha256, subject, issuer, not_before_ms, not_after_ms, trusted_by_system, name_matches, kind }`, where `kind` is `New` or `Changed { old_sha256, old_not_after_ms }`. It's answered with the existing `answer_trust`.
- **New:**
  - The prompt reads "Halo hasn't seen this computer's certificate before." and shows the subject, issuer, validity and fingerprint.
  - It also shows "Issued by an authority this device trusts" or "Self-signed, or not trusted by this device".
  - A name that doesn't match is shown plainly, not as an alarm. Windows names its certificate after the computer, not the address typed into Halo.
  - The choices are **Connect** (pins) and **Cancel**.
- **Changed:** a hard warning, with **Cancel** as the default button.
  - If the old certificate had expired, or would within 30 days, the prompt adds: "The previous certificate expired on <date>. Windows renews its own certificate, so this is expected if nothing else changed."
  - Otherwise it adds: "This could mean someone is intercepting the connection."
  - **Connect** replaces the pin.
- **Declining** closes as `TrustRejected`.
- **Locked vault and reconnects** work as for SSH:
  - a vault that can't be read asks as New;
  - a certificate that differs from one accepted earlier in this session is Changed, whatever the vault says;
  - the session remembers the certificate it accepted.
  - A reconnect never prompts: a new or changed certificate there closes as `HostKeyChanged`, which the app shows as "The certificate changed" for RDP.
- **Saving the pin** failing (a locked vault, say) is a Notice, as for `KnownHost`.

## 6. `proto-rdp`: the live session

**Pixels**
- `ActiveStage` runs on a dedicated `halo-rdp-session` thread per connection.
  - The tokio reader feeds it frames through a bounded queue, which takes a share of a 64 MiB byte budget, as in VNC D2.
  - The thread hands outgoing PDUs back to the writer task.
- IronRDP decodes into its own `DecodedImage` (`PixelFormat::BgrA32`). After each `GraphicsUpdate(rect)`, that rectangle is copied into the session's `Framebuffer`.
  - The bitmap path has no frame markers, so some tearing within one update is accepted (parent §6).
  - Damage merges between display ticks.
- **Hardening:** at most 8192 pixels per side, matching Display Control's maximum.

**Resize and Windows scaling**
- **The app asks with `request_size(width, height, scale_percent)`.** It's clamped to Display Control's limits:
  - width 200–8192, rounded down to an even number;
  - height 200–8192;
  - desktop scale 100–500%;
  - device scale 100, 140 or 180, whichever is nearest.
- **A request made before the server opens Display Control** is held and sent once it does, as D1 holds an early VNC size.
- **The server's answer is deactivation–reactivation:**
  1. the connector re-runs the capabilities exchange;
  2. `DecodedImage` and the `Framebuffer` resize, which bumps the epoch;
  3. `DesktopResized` goes to the app.
- **A server without Display Control** keeps its size, and Smart sizing scales. There's no reconnect to resize.
- **Fixed resolution:** requests are ignored. The app sends none for Fixed or MatchDisplay (§8).

**Pointer**
- Server pointer bitmaps (color, new, large and cached) become the existing `Cursor` event.
- "Hidden" sends an empty `Cursor`.
- "Default" sends a built-in arrow bitmap from Rust, because D2's overlay draws whatever shape it's given.
- RDP accepts cursors up to 384 pixels per side, since Windows sends large pointers at high scales. Larger ones are ignored.

**Clipboard** (the `clipboard` setting; when it's off the channel isn't opened)
- **Remote to local:** when Windows announces CF_UNICODETEXT, Rust requests it at once and sends `Clipboard { text }`. D3's rules in the app (iOS only while the tab is in front) are unchanged. Text over 8 MiB is dropped.
- **Local to remote:** `send_clipboard(text)` announces CF_UNICODETEXT and answers Windows' data request with that text.
- Full Unicode works, unlike VNC's Latin-1.

**Sound** (the `audio` setting)
- **Local** (built-in default):
  - The RDPSND channel offers 16-bit stereo PCM at 48, 44.1 and 22.05 kHz.
  - An empty RDPDR (device redirection) channel goes with it, with no drives or printers (§15).
  - Each wave becomes an `AudioChunk { sample_rate, channels, pcm }` on a per-session queue holding at most 500 ms, which drops the oldest chunks when full.
  - Wave confirms go back to Windows from Rust as soon as a wave is queued.
  - Volume and pitch PDUs are ignored.
- **Remote:** no channel, and `INFO_REMOTECONSOLEAUDIO`, so sound plays on the PC.
- **Off:** no channel, so Windows plays nothing.
- **Bandwidth:** PCM uses about 1.4 Mbit/s. The checklist notes the cost on cellular.

**Input** (`proto-rdp::input`)
- **Keys:** a HID usage maps to a scancode set 1 code with the extended flag. The table covers letters, digits, punctuation, F1–F24, navigation, the keypad and the modifiers.
  - ⌘ sends LWin or RWin, ⌥ sends Alt, and ⌃ sends Ctrl.
  - Keys that aren't in the table are dropped.
- **Text:** fast-path Unicode key events, one press and release per UTF-16 code unit, so no Shift handling is needed.
  - Escape, Delete, Tab and newline type those keys.
  - Other control characters are dropped, as in D3.
- **Pointer:** absolute moves in desktop pixels. The buttons are left, right and middle, plus X1 and X2 for back and forward.
- **Scroll:** 12 wheel units per point, so 10 points make one notch of 120 (matching VNC's 10 points per click), sent in finer steps. Horizontal scrolling uses the horizontal wheel.
- **Batching:** fast-path input PDUs carry at most 15 events, because longer batches end the session.
- **At connect** a Synchronize event turns the lock keys off.
- **Ctrl+Alt+Del** can't be sent over RDP. The app's Send Keys sends Ctrl+Alt+End, which Windows treats the same way (§8). (Sent as Ctrl+Alt+Delete; see §15.)

**Reconnect**
- A lost TCP connection or a TLS error reconnects with the existing backoff.
- The reconnect uses the server's auto-reconnect cookie (from the Save Session Info PDU) and the credential typed in this session.
- The `Framebuffer` is kept, so the last image stays under the overlay.

## 7. Session and FFI

- **`RdpDriver<E: RdpEnvironment>`** implements the existing `Driver` trait. It owns the session's `Arc<Framebuffer>`, as `VncDriver` does, and remembers what the user typed and accepted.
- **`RdpEnvironment`:**
  - `resolve() -> RdpTarget`, re-read before every attempt. It gives the host, port, credential (user, domain, password), save offer, NLA, color depth, resolution, audio, clipboard and keyboard layout.
  - `pinned_cert(host, port) -> Option<PinnedCertInfo>`;
  - `pin_cert(host, port, &CertInfo)`;
  - `save_typed(&RdpCredential)`.
- **`Writer::request_size`** gains `scale_percent: u32`, which VNC ignores.
- **Audio queue:** a per-session queue next to the event queue, read with `next_audio()`. It's never mixed into the event stream.
- **`CloseReason::RemoteClosed`** gains `message: Option<String>`, which SSH and VNC leave as `None`. Windows' Set Error Info PDU maps to:
  - **`RemoteClosed { message }`, with no reconnect:**
    - logoff by the user: "You signed out of Windows.";
    - disconnected by another connection: "Someone else signed in to this computer.";
    - idle or logon timeout;
    - an administrator's disconnect or logoff.
  - **`Unsupported`:** licensing errors.
  - **`Internal`:** protocol errors.
  - **Not retried:** malformed PDUs close as `Internal`, as in VNC.
- **FFI:**
  - `HaloCore.open_graphical(endpoint_id, view: GraphicalOpen)` now also accepts RDP endpoints. `GraphicalOpen { width, height, scale_percent, keyboard_layout }` is a UniFFI record.
    - **VNC and Screen Sharing** ignore it, keeping D1's "no initial size".
    - **RDP** uses it for the first connection, and reconnects use the latest size requested.
  - `GraphicalSession.next_audio() async -> AudioChunk?` returns `nil` once the session is closed.
  - `GraphicalSession.request_size(width, height, scale_percent)`.
  - `SessionEvent.certificatePrompt(...)` and `CloseReason.remoteClosed(exitStatus:, message:)`.
- **Model and store:**
  - `PinnedCert` lives in `core-model::trust`, with repository `find_pinned_cert` and `put_pinned_cert`.
  - `DpiScale` gains `LowResolution` (`low_resolution` in JSON). A new variant only, so existing records load unchanged.
  - The inspector's RDP section shows "Display scaling" as Auto, a percentage, or Low resolution.
- **The Swift API record** for these additions is written in E1 as `docs/superpowers/plans/<date>-halo-ffi-rdp-swift-api.txt`, as D1 wrote its own.

## 8. App

- **Connecting:** `SessionStore.canConnect` becomes true for RDP, and `isGraphical` includes `.rdp`. Tabs read "pc01 · Remote Desktop".
- **`GraphicalSettings`** reads the `rdp.*` keys: resolution, scaling, DPI scale and clipboard.
- **`GraphicalOpen`** is computed when a tab connects:

| Resolution | Size | Scale |
|---|---|---|
| FitWindow | the view, in pixels (in points for Low resolution) | Auto: the screen's scale × 100 (200% on a Retina Mac or iPad, 300% on iPhone), clamped to 100–500%; n%: n; Low resolution: 100% |
| MatchDisplay | the screen, in pixels (in points for Low resolution) | as for FitWindow |
| Fixed | the fixed size | Auto: 100%; n%: n; Low resolution: 100% |

- **Live resize:** only FitWindow sends `request_size`, after D2's 500 ms debounce and on rotation, and never the same size and scale twice in a row.
- **Toolbar:**
  - The display mode (Smart sizing or Actual size) is D2's.
  - For RDP, a **Display Scaling** menu offers Auto, 100%, 125%, 150%, 200%, 300% and Low resolution.
    - It applies live through `request_size`; with Fixed or MatchDisplay it takes effect on the next connection.
    - It offers **Save as Connection Default**.
- **`CertificatePromptView`:** a new sheet next to `TrustPromptView`, with the wording from §5. `RemoteClosed` messages show in the existing closed overlay.
- **`AudioPlayer`:** one per RDP tab, fed by a task that awaits `next_audio()`.
  - It runs AVAudioEngine with an AVAudioPlayerNode, converting 16-bit interleaved PCM into the node's float format.
  - It keeps a jitter buffer of about 100 ms, and drops audio that arrives late rather than letting it drift.
  - Only the tab in front plays; other tabs read and discard their audio.
  - On iOS the audio session is `.playback` with `.mixWithOthers`: like a video app, it plays in Silent mode, and it mixes with other apps (§15).
- **Keys:**
  - The extra keys row labels ⌘ as "Win" on RDP tabs (it's the same key).
  - **Send Keys** for RDP lists Ctrl+Alt+Del (sent as Ctrl+Alt+End; see §15: it is sent as Ctrl+Alt+Delete), Win, Win+R, Win+L, Alt+Tab, Alt+F4 and F1–F12.
  - Mac keyboard capture, the ⌃⌥⌘ escape, iOS touch modes, `PointerThrottle` and `ClipboardSync` are reused unchanged.

## 9. Errors

The `CloseReason` cases are reused:
- **Sign-in failure:** `AuthFailed`, with the messages from §4.
- **Missing support:** `Unsupported`, covering no TLS, NLA required but off, and licensing.
- **Ended by Windows:** `RemoteClosed { message }` (§7).
- **Certificate:** `TrustRejected` when the user declines, and `HostKeyChanged` on a reconnect.
- **Malformed data:** `Internal`, not retried.
- **Network errors:** classified and retried as for SSH and VNC.

## 10. Testing

**Rust (Linux CI):**
- **`proto-rdp` unit tests:**
  - the scancode table, including the extended flags and ⌘ → Win;
  - text → Unicode events, and control characters;
  - wheel accumulation;
  - the 15-event split;
  - Display Control clamping;
  - user name and domain parsing;
  - the NTSTATUS and ErrorInfo messages;
  - the keyboard-layout table;
  - `CertInfo` parsing (fingerprint, names, validity, public key) from fixed DER files, and the expiry hint;
  - the bounded audio queue.
- **Golden fixtures:**
  - **What they hold:** update PDUs captured once from the Windows 11 Pro host. One capture is a 32 bpp session for RemoteFX; another is a 16 bpp session for interleaved and planar.
  - **What the tests check:** each fixture is replayed into `ActiveStage`, and the resulting framebuffer must match a fixed hash.
  - **How they're captured:** a debug-only `proto-rdp` feature, `capture`, writes the decrypted PDUs after TLS and CredSSP, so the fixtures hold no credentials. It's never built into the app. The captured desktop should still show nothing private.
- **`rdp-testserver`** (in process, scriptable, built on `ironrdp-server` 0.13):
  - **Security:** NLA (`with_hybrid`) with the test user `halo` and password `halo-test`, plus a TLS-only mode.
  - **Certificate:** generated at start, with a "rotate the certificate" switch.
  - **Pixels:** a fixed test pattern, sent as RemoteFX and as bitmaps.
  - **Channels:** Display Control resizing (honouring the requested scale), a pointer shape, clipboard both ways, and a sine tone over sound.
  - **Failures:** a "drop the connection" switch, and Set Error Info on demand.
  - **Log:** the scancodes, Unicode keys, pointer events and clipboard text it receives.
  - **`test-rdpd`:** the binary listens on 127.0.0.1:3390 (not 3389, so a Windows machine's own RDP never answers in its place). It reports its log on 3391, as `test-vncd` does on 5960.
- **End to end** (session and FFI, against the test server):
  - the handshake;
  - New, then pinned with no second prompt;
  - Changed after a rotation, and declining it closing as `TrustRejected`;
  - a wrong password, one re-prompt, then Save;
  - the first frame by pixel hash;
  - a resize bumping the epoch, and the scale reaching the server;
  - clipboard both ways;
  - input arriving as the expected scancodes and Unicode keys;
  - audio chunks arriving;
  - a reconnect after a drop, with no prompt;
  - ErrorInfo logoff closing without a reconnect.
- **Dependency check:**
  - `ironrdp-server` turns on `ironrdp-tokio`'s `reqwest` feature, which may bring in aws-lc. The test server is only a dev-dependency, and E1 confirms that `cargo tree` for `halo-ffi`'s normal build shows no aws-lc or OpenSSL.
  - E1 also confirms that `rustls-platform-verifier` builds with the ring provider.

**App:**
- **Unit tests:**
  - `GraphicalOpen` for every resolution mode, DPI choice and screen scale;
  - the certificate prompt wording (New, Changed, the expiry hint);
  - `AudioPlayer` buffering and dropping late audio.
- **Metal test (macOS):** the existing end-to-end pixel test, run against `test-rdpd` as well as `test-vncd`; it skips when the server isn't running.
- **UI tests (iPhone, against `test-rdpd`):**
  - the certificate prompt asked once;
  - sign-in with Save;
  - the Display Scaling menu reaching the server log;
  - Ctrl+Alt+Del arriving as Ctrl+Alt+End (sent as Ctrl+Alt+Delete; see §15);
  - Paste to Remote;
  - an RDP tab next to a VNC tab.
- **CI:** the `apple` job starts `test-rdpd` next to `test-vncd` and `test-sshd`.

**Manual checklist** (written in E3 as `docs/superpowers/<date>-rdp-manual-checklist.md`; run on Windows 11 Pro):
- **Sign-in:** a local account (`PCNAME\user` and `.\user`), a Microsoft account with a password (`user@outlook.com`), and a wrong password.
- **Certificates:** the prompt on first connect; a renewed certificate showing the expiry hint.
- **Codecs:** RemoteFX confirmed in a verbose log, which counts the codec for each update as the spike's `CodecLayer` did.
- **Performance:** 1080p video on iPhone and 4K on the Mac, with fps and CPU in Instruments; bandwidth at each scaling choice.
- **Display:** each Display Scaling choice applied live; rotation and window resize; Fixed and MatchDisplay.
- **Keys:** Win shortcuts (⌘ as Win), Ctrl+Alt+Del through Send Keys, the extra keys row, a non-US hardware keyboard layout.
- **Clipboard:** non-Latin text both ways.
- **Sound:** each audio mode; Silent mode; only the front tab playing.
- **Sessions:** Wi-Fi to cellular reconnect; signing in locally on the PC ending the session with "Someone else signed in".

## 11. Delivery

- **E1 (Rust):**
  - first, capturing the golden fixtures from the Windows 11 Pro host, with the user present. Credentials come from `~/.config/halo-spikes/.env` and are never typed or printed;
  - `proto-rdp` in full, sound included;
  - `rdp-testserver` and `test-rdpd`;
  - `PinnedCert` and `DpiScale::LowResolution`;
  - `RdpDriver`, the audio queue and the `RemoteClosed` message;
  - the FFI changes and the Swift API record;
  - building `test-rdpd` in CI.
- **E2 (Swift display and trust):**
  - RDP tabs, `GraphicalSettings` and `GraphicalOpen`;
  - the Display Scaling menu;
  - `CertificatePromptView` and the `RemoteClosed` message;
  - the Metal test against `test-rdpd`.
- **E3 (Swift input, sound and finish):**
  - RDP's Send Keys and the "Win" label;
  - `AudioPlayer`;
  - UI tests, CI starting `test-rdpd`, and the manual checklist.

Each plan is written from code that has already been drafted and verified, then replayed task by task, as C1–D3 were.

## 12. Risks

- **RemoteFX on Windows 11 without GFX.** Windows 11 prefers the graphics pipeline; without it, it should fall back to RemoteFX surface commands at 32 bpp. The fixture capture in E1 confirms this first. If Windows sends only bitmaps, the milestone still works, at higher bandwidth.
- **Bandwidth on cellular** stays high until GFX/AVC lands (parent §10). Low resolution and Audio Off are the user's levers until then.
- **`ironrdp-server` as a test server** may not encode every path the client must decode. The golden fixtures cover real Windows output.
- **The Windows certificate renews about every six months.** The expiry hint keeps that from looking like an attack, but the user still confirms each renewal.

## 13. Changes made while planning E1

- **IronRDP versions.** `proto-rdp` uses the crates.io release of 2026-10-23 (`ironrdp-connector` 0.11, `-session` 0.12, `-tokio` 0.11, `-pdu` 0.10, `-graphics` 0.10, `-svc`, `-dvc` and `-displaycontrol` 0.9, `-cliprdr` 0.8, `-rdpsnd` 0.10, `-input` 0.8, `-core` 0.3), each pinned with `=`. The spike's versions can't share a workspace with `russh`: their `picky` pins a release candidate of `curve25519-dalek`.
- **The test server comes from git.** `ironrdp-server` for that release was never published (crates.io's 0.13.0 is a release behind, and Cargo allows only one `picky` 7.0.0-rc per workspace), so `rdp-testserver` takes it from the release's commit, `e899a8261170063ef995e6d337ea873da2e449e2`. It's a test-only crate; it pulls in aws-lc, which never reaches the app (`cargo tree -p halo-ffi -e normal` has none).
- **Rustls always gets ring by name**, because test builds link aws-lc too. For the same reason the test server builds its own TLS acceptor rather than IronRDP's `make_acceptor`.
- **The app links the system `libz`.** IronRDP's connector always enables `sspi`'s smart-card support, whose `winscard` turns on `flate2`'s C zlib backend. Cargo unifies the feature, so VNC's ZRLE inflation also moves from `zlib-rs` to Apple's zlib. The VNC checklist's CPU measurement covers it.
- **Audio "Remote" behaves as Off for now.** IronRDP 0.11's connector can't set `INFO_REMOTECONSOLEAUDIO`, so Remote opens no sound channel and Windows plays nothing.
- **No byte budget on the session queue.** A frame is at most 64 KiB, so the reader's 64-message queue to the `halo-rdp-session` thread bounds memory on its own.
- **A prompt drops the connection.** After a certificate or credential prompt, the driver connects again and checks the certificate is the one just accepted, as VNC does for sign-in.
- **Windows' reasons for ending a session** reach Halo only as IronRDP's description text, so the known codes are matched by it. Unknown codes, licensing errors included, close as `RemoteClosed` with no message rather than `Unsupported`.
- **`GraphicalOpen`** carries the first size, scale and keyboard layout to `open_graphical`; VNC ignores it. `Writer::request_size` takes a `RemoteSize`, `ConnectCtx` carries the last size asked for, and an RDP request equal to the current size is skipped. Fixed and MatchDisplay ignore requests in Rust as well as in the app.
- **A saved RDP credential** keeps its domain in the user name (`CORP\alice`), and `RdpCredential::new` splits it again. It's saved on the connection, as VNC's are.
- **The pointer.** The default pointer is a built-in arrow from Rust, cursors over 384 pixels per side are ignored, and hotspots are clamped inside the shape.
- **The test server hangs up instead of refusing a client without NLA**, so "turn on NLA" is unit-tested only; Windows sends the refusal.
- **Golden frames record fast-path updates with bulk compression off**, so each recorded frame decodes on its own; `tests/golden.rs` replays every recording in `crates/proto-rdp/tests/fixtures`, and a capture round trip against the test server runs in CI.

## 14. Changes made while planning E2

- **The first size waits for the view.** An RDP tab connects as it opens, before its view has been laid out, so it waits (showing "Connecting…") until layout gives the Metal view a non-zero size, at most 1 s (`SessionStore.layoutWait`); then `GraphicalOpen` uses the drawable's size. After 1 s it falls back to the tab's own window's content area, or failing that the screen (on iOS, the foreground scene's key window, then the screen). The Mac never uses another window. Reconnecting a laid-out tab doesn't wait: it uses the view's last drawable size, since a tab that isn't selected has no window (`GraphicalController.openSpace`). VNC and SSH connect as before.
- **Sizes are fitted as Rust fits them.** The app asks for each side clamped to 200–8192 pixels and the width rounded down to even (`DisplayRequest::fit`), for the first size, a Fixed size and live resizes, so Rust never sees a size that differs from the one it would send.
- **Live resize needs Smart sizing, for RDP as for VNC.** FitWindow follows the view only in Smart sizing; in Actual size the remote is never resized, so Low resolution with Actual size keeps the last size instead of shrinking the desktop to a quarter. Switching back to Smart sizing asks at once, at the tab's scaling.
- **The tab keeps its display scaling**, as it keeps its display mode: it starts from `rdp.dpi_scale`, the toolbar changes it, and Connect and Reconnect use the tab's choice. Save as Connection Default writes it to `rdp.dpi_scale`. A percentage the menu doesn't list (175% from the inspector) shows as an extra choice while the tab uses it.
- **The menu says when a change waits.** With Fixed or MatchDisplay, the Display Scaling menu adds "Applies the next time you connect"; with FitWindow in Actual size, "Applies in Smart Sizing or the next time you connect".
- **An RDP tab without its settings keeps RDP's display defaults.** `GraphicalSettings` is told the protocol, so a tab whose inspector failed, or restored from the Trash, still has FitWindow at Auto.
- **The keyboard layout.** The app sends the setting unless it's "auto" (Rust makes the same choice). For "auto", the Mac reads the current keyboard layout from Text Input Sources. A small table covers layouts whose language alone picks the wrong Windows layout, each checked against E1's Rust table: British → en-GB (0x0809), Irish → en-IE (0x1809), Swiss French → fr-CH (0x100c), Swiss German → de-CH (0x0807), Belgian → fr-BE (0x080c), Brazilian ABNT2 → pt-BR (0x0416) and Latin American → es-MX (0x080a). Other layouts send their first language, so Canadian English (US-like) is "en", 0x0409. iOS doesn't expose the hardware keyboard's layout, so it sends the first keyboard language (`UITextInputMode.activeInputModes`), skipping emoji and dictation.
- **The expiry hint's tense.** It reads "expired on" for a date that has passed and "expires on" for one in the next 30 days.
- **A changed certificate has no second confirmation.** Connect (destructive) replaces the pin at once. Cancel is the default button, so Return cancels, and Escape cancels too. The sheet also shows the previous certificate's fingerprint, and its expiry when the pin has one (an unknown expiry gets no hint). SSH's host-key prompt keeps its confirmation dialog.
- **The prompt's other wording.** The titles are "Trust This Computer?" and "Certificate Changed", and Changed's headline is "The certificate for <host> has changed." A name that doesn't match reads "It's issued to PC01, not pc01.local. Windows names its certificate after the computer, so this is usual." The server line leaves out port 3389.
- **The closed overlay for RDP.** `HostKeyChanged` reads "The certificate changed. Reconnect to check the new one." (Reconnect opens a new session, which asks as Changed.) `TrustRejected` reads "Not connected: the certificate wasn't trusted."
- **The user-name hint** "DOMAIN\user or user@domain" (§4) shows in the credential prompt of RDP tabs, since E2 is the first plan in which an RDP prompt can appear.
- **`canConnect` is true for every protocol.** Its call sites stay, so a later protocol can opt out again.
- **The end-to-end test** lays the view out at 800 × 600 pixels at 100%, so the session starts at that size, then resizes to 640 × 480 at 150% and checks `test-rdpd`'s log: the resize's size and scale appear once more than before the tab opened, and requests for 800 × 600 don't grow, since the session started at it. The log covers the server's whole life, so the test compares counts and passes on a reused server. It doesn't save the credential.
- **No FFI changes**, so the Swift API record from E1 stands.

## 15. Changes made while planning E3

- **Ctrl+Alt+Del is sent as Ctrl+Alt+Del, not Ctrl+Alt+End.** Over RDP the server takes Ctrl, Alt and Delete as the secure attention sequence; Ctrl+Alt+End is only Windows' own client's local shortcut, which it turns into Ctrl+Alt+Delete before sending (IronRDP's mstsc-compatible control does the same). So Send Keys' Ctrl+Alt+Del sends Ctrl, Alt and Delete, and the tests check those arrive.
- **Send Keys for RDP** lists Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab and Alt+F4, with F1–F12 in its Function Keys submenu as for VNC. The tab's protocol chooses the list and the "Win" label (VoiceOver: "Windows key"), so an RDP tab without its settings still gets them.
- **The jitter buffer.** Sound is scheduled on the player's own sample clock, so it can't drift. The first block after the start or a gap waits 100 ms; once more than 200 ms is queued, blocks are dropped until the queue is back to 100 ms. A new format, or an output that stopped (another device), starts the output again; one that won't start is tried again after 1 s. Two seconds after the queued sound runs out, the output stops, so the engine and the iOS audio session don't stay on while the remote is quiet; the next block starts it again.
- **Only the tab in front plays.** Each block asks whether its tab is the selected one (on iOS, also whether Halo is active), so switching tabs stops the sound within a block, and the output stops until the tab is in front again. A session's sound is read from `attach` until `detach` or its close, so a tab that waited for its layout starts reading once.
- **Sound is read only with "Play on this device".** With "Play on the remote computer" (which behaves as Off, §13) or Off, the tab doesn't read `next_audio` at all.
- **Device redirection goes with sound.** Windows 11 makes the "Remote Audio" device for RDPSND alone, but starts the channel (its Server Audio Formats PDU) only once the client also has RDPDR open. IronRDP's own client attaches RDPDR with sound, and FreeRDP is reported to turn it on whenever sound is on. So "Play on this device" adds an RDPDR channel with IronRDP's no-op backend, announcing no drives or printers. Found on the real PC after E3: `test-rdpd` starts sound without it. Windows offered no `AUDIO_PLAYBACK_DVC`, so the dynamic sound channels stay out.
- **The clipboard answers Monitor Ready.** When Windows sends Monitor Ready, the client replies with its capabilities and a format list (MS-RDPECLIP 3.2.5.1): text if the app has offered some, otherwise empty. Text offered earlier waits for that reply. Without it the channel never finished starting on the real PC, so copying on Windows reached nothing; `test-rdpd` didn't need it because its tests copy from the app first.
- **iOS sound plays in Silent mode.** The audio session is `.playback` with `.mixWithOthers` instead of `.ambient`, so remote sound behaves like a video app's: Silent mode doesn't mute it, and other apps' music keeps playing with it. It still plays only while Halo is active and the tab is in front. The user chose this after testing on an iPhone.
- **Keyboard layouts.** Rust's table now maps en-CA to US (0x0409; 0x1009 is Canadian French) and fr-CA to Canadian French (0x1009, Windows' default; 0x0c0c is its legacy layout), and has two private-use tags for layouts no language names: `en-US-x-intl` (United States-International, 0x20409) and `fr-CA-x-csa` (Canadian Multilingual Standard, 0x11009). The Mac sends Canadian – PC as fr-CA, Canadian – CSA as `fr-CA-x-csa`, Brazilian and U.S. International – PC (US keys with dead accents) as `en-US-x-intl`, and Brazilian – Legacy (US keys) as en-US. Brazilian – ABNT2 stays pt-BR. A private-use part Rust doesn't know (`fr-CA-x-other`) is ignored, so the region still counts.
- **One name for display scaling.** The inspector's field is "Display scaling" and its first choice "Auto", as in the toolbar's Display Scaling menu.
- **`test-rdpd` rotates its certificate on request:** each connection to the port after its log port (3392) gives later connections a new certificate, so UI tests can see the Changed prompt. CI doesn't probe that port.
- **UI tests run on iPhone only,** as for VNC, with the connection's sound off so the simulator stays quiet. Return and Escape on a changed certificate are left to the manual checklist: the simulator's synthesized keys don't reach the sheet's shortcuts. The macOS end-to-end tests run against `test-rdpd`, whose tone plays into a fake output; the new one checks input and sound.
- **No FFI changes**, so the Swift API record from E1 stands.
