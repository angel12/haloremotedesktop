# Core foundation: follow-ups

These were found by the per-task and whole-branch reviews of `feat/core-foundation` and deliberately left out of that branch. None of them puts data at risk today.

## Requirements for the Sync plan
- **Hybrid logical clocks on moves.** `Tree::move_node` changes `parent_id` and `sort_key` without updating any clock. The per-field HLC wrapping in the payload must cover moves.
- **`mark_pushed` race.** It always deletes the outbox entry. If the record was edited again after the push started, that edit is never pushed. Compare `queued_at`, or the pushed version, before deleting.
- **Restore vs sync state.** `restore_snapshot` brings back old `remote_version` values and an old outbox. Decide how restore interacts with the next pull. Also take a "pre-restore" snapshot before replacing the database.
- **Breaking cycles.** Nodes whose parents form a loop show neither as root children nor as orphans. The merge must break cycles as the spec (§3) describes, and the UI should show any that remain under "Unfiled".
- **Remote apply path.** `put_local` always adds the record to the outbox. Applying remote records needs a path that doesn't.
- **Purge Trash after 30 days**. Sync `KnownHost`, `InsecureAck` and `PinnedCert` records (stored since Plans C1, D1 and E1).

## Before the App Shell plan exposes vault creation
- **Header MAC.** Authenticate the whole header, not just the wraps. Today tampering can't downgrade or bypass anything, but a MAC would detect it directly.
- **Creation floor for KDF parameters.** Keep `KdfParams::INSECURE_FOR_TESTS` out of production use: put it behind `cfg(test)` or a feature, or enforce a minimum strength when creating a vault.
- **Recovery key typos.** Add a checksum group and map look-alike characters (0→O, 1→I, 8→B).
- **Quarantine banner and export** (spec §8). `Store::unquarantine` now exists. Also surface `LoadedTree.unreadable` ("N records need a newer version or key").
- **Recovery path for a corrupt vault.** If a vault's only remaining node is corrupt, it now reports `WrongVaultKey` on every load. Offer a way out: unlock with the Recovery Key, then quarantine explicitly.
- **Database pragmas.** Set `PRAGMA journal_mode=WAL` and `busy_timeout` once the store is used from more than one thread.

## Hardening and tests (any time)
- **Repository**
  - Refuse to save over a row whose schema or key this build can't read. Spec §5 treats those rows as read-only.
  - `load_credential` should check `schema > SCHEMA_VERSION` and that the decrypted id matches the row id.
  - Count JSON parse failures as successful decrypts in the wrong-key check.
- **Vault**
  - Check `record_type` length with `u16::try_from` instead of `as u16`.
  - Avoid unwiped stack copies in `VaultKey::generate` and `from_bytes`.
  - Reconsider `Clone` on `VaultKey`.
  - Pre-size buffers to avoid reallocation copies (`serde_json::to_vec`, `RecoveryKey::parse`).
- **Store**
  - `quarantine`, `mark_pushed` and `unquarantine` succeed silently on a missing id.
  - `with_extension` backup names can collide.
- **Snapshots:** validate the stamp (no path separators), check `is_file()` when listing, and treat a missing directory as "nothing to prune".
- **Tree**
  - `move_node` allows a soft-deleted folder as the target.
  - Orphans sort case-sensitively.
  - `add_endpoint` silently replaces an endpoint with the same id.
- **Spec gaps**
  - Known-answer test vectors for the envelope and Argon2id (spec §9).
  - The VNC "preferred encodings" setting.
- **Test gaps**
  - Built-in defaults for SSH, VNC and Screen Sharing.
  - Inheritance across two folder levels for settings and port.
  - Sort keys with many appends and prepends.
  - Envelope boundary cases: 44/45-byte input, tampered nonce or tag.
  - Header: wrong recovery key, truncated wraps.
  - Migration rollback leaving a partial schema.
  - Restoring from a corrupt snapshot.
  - The `UnsupportedVersion` path.
- **CI:** use `--locked`, add caching, and add an MSRV job.

## RDP (from Plan E1)
- **Audio "Remote".** Needs IronRDP to let a client set `INFO_REMOTECONSOLEAUDIO`; until then it behaves as Off.
- **`ironrdp-server` from git.** Move `rdp-testserver` to crates.io once IronRDP publishes a server for the release `proto-rdp` uses.
- **zlib.** If VNC's CPU use rises with Apple's zlib, give `flate2`'s C backend `libz-rs-sys` symbols instead of the system library.

## RDP (from Plan E3)
- **Windows' sound blocks are longer than the jitter buffer's targets.** On the Windows 11 PC, each wave was 8192 frames at 44.1 kHz (about 186 ms), against the buffer's 100 ms delay and 200 ms limit; one of the first 50 blocks was dropped as late. If the checklist hears gaps, size the delay and limit from the block length.
- **`test-rdpd` starts sound without device redirection**, unlike Windows, so only the unit test in `connect.rs` guards the RDPDR channel that goes with sound.
- **No test copies on the server first.** The clipboard reply to Monitor Ready (spec §15) is covered by a backend unit test and by end-to-end tests that copy from the app first, which never needed it. A `test-rdpd` case where the server copies first would cover what broke on the real PC.
- **Golden fixtures.** E1 Task 10 Step 5, recording them from the Windows 11 Pro PC, still needs the user (`docs/superpowers/2026-10-30-rdp-manual-checklist.md` has the steps).
- **The iPhone toolbar** has seven controls on an RDP tab. If the checklist finds it cut off, move the less used ones into a menu.
- **A prompt on a tab in the background** has no sign on the tab, for any protocol.
- **Return and Escape in sheets on iOS** have no UI test (the simulator's synthesized keys don't reach the sheet's shortcuts); the checklist tries them on an iPad with a hardware keyboard.
- **A first responder for prompt sheets on iOS.** When a prompt appears, `GraphicalHostView` resigns `MetalSessionView`'s first responder and nothing in the sheet takes it, so `.keyboardShortcut`'s key commands may never be reached. If the iPad checklist item fails, give the sheet a first responder.
- **The remote's clipboard reaching the app** is tested in Rust only, because `test-rdpd` can't be told to copy text from outside.
- **`AVAudioEngine.start()` on the main actor.** It runs when a tab with sound comes to the front; the checklist covers checking for a hitch when switching to a playing tab.
- **A hidden or inactive Halo on the Mac** keeps playing its front tab's sound. That matches §15 and the usual Mac clients; revisit if users ask.
- **`test-rdpd`'s log lines are counted exactly** by the tests, so run one suite at a time per server.
- **The end-to-end sound check has one block of margin,** because `FakeAudioOutput.now` stays 0. Tightening the jitter limit below 120 ms would turn it into a timeout.

## Proxmox Console (from Plan G1)
- **The QEMU reboot edge.** A VM's console survives a reboot, but a container's drops while the guest is briefly stopped. `restart_grace` (120 s) covers a reconnect in that gap only for Reboot or Reset pressed in Halo; a restart started elsewhere that stops the guest at the moment of a reconnect shows the off state until Start is pressed.
- **System trust has no session test.** A certificate the OS trusts is accepted without a prompt, but the test server's certificate is self-signed and the OS store can't be extended in a test; only `check_system_trust` is covered, in `proto-proxmox`.
- **VNC's RFB version isn't exposed.** `proto-vnc` agrees 3.8 with any 3.8 or later server and doesn't report the server's version, so the `capture` example prints "3.8 agreed".
- **Golden fixtures.** `cargo run -p halo-proto-proxmox --features capture --example capture` against a real Proxmox VE still needs the user (it reads `~/.config/halo-spikes/.env`); `tests/fixtures/` holds only `.gitkeep` until then.
- **The app's Proxmox screens are Plan G2's.** Until then the Swift app declines the start prompt, shows the off state as unavailable, stubs the API token sheet and leaves `.proxmox` out of `ProtocolTag.all` and `scalingKey`.
- **The token's header bytes** inside hyper and tungstenite aren't zeroized; only Halo's own copies are.
- **`Api` opens a connection per call** (`Connection: close`), so a Shut Down wait polls over a new TLS handshake each second.
