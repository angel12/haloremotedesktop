# Beta readiness: gap list (2026-11-01)

This audit checks `main` at `5ad2136` before Halo replaces Devolutions Remote Desktop Manager on the Mac. It compares the app with the parent spec (§1 v1 scope, §6 sessions, §7 UI, §8 error handling), the milestone specs, `2026-10-20-core-foundation-followups.md` and the manual checklists. Sync, CloudKit, the iCloud entitlements and Join vault belong to the iCloud sync work and aren't covered here.

## Must fix before real data

| Gap | Status |
|---|---|
| **No backup, export or restore.** `core-store` could snapshot and restore, but neither the FFI nor the app used it. Settings said snapshots would come "in a later update". | Fixed on this branch. Settings ▸ Backups now has: **Export Backup…** (the encrypted database), **Restore from Backup…** (it also works on the Welcome screen of a new install), and a daily snapshot on unlock, keeping 7, each restorable. A restore saves the current vault as a snapshot first, checks the file before touching anything, and leaves the vault locked. |
| **The sandboxed Mac app couldn't read or write a file the user picks**, which the save and open panels for backups need. | Fixed: `com.apple.security.files.user-selected.read-write` is in both Mac entitlements files. |

Everything else that the data relies on checked out:

| Item | Evidence |
|---|---|
| Header MAC | `VaultHeader::verify_key` checks `key_check`, which seals a digest of every header field (`core-vault/src/header.rs`). A tampered field gives `Malformed`. |
| KDF floor | The app opens the core with `KdfParams::DEFAULT` (64 MiB, t=3). `create_vault` and passphrase changes reject anything below `MIN_CREATE` (`check_create`). `INSECURE_FOR_TESTS` only exists under `cfg(test)` or the `test-support` feature. |
| Recovery-key typos | The code has a checksum group (`core-vault/src/recovery.rs`). A typo gives `RecoveryKeyTypo`, not "wrong key". |
| Quarantine banner | `BannerSection` shows the quarantined count with Export…, and "N items need a newer version". |
| Corrupt-vault recovery | A key verified against the header (`Repository::new_verified`) quarantines unreadable rows instead of failing with `WrongVaultKey`, so passphrase, Recovery Key and Keychain unlocks all open a vault whose only node is corrupt. |
| WAL pragmas | `Store::open_with` sets `journal_mode=WAL` and `busy_timeout` 5 s. The migration takes a `.pre-vN.bak` first. |
| Auto-lock | `AutoLock` defaults to 5 minutes and can be Immediately, 1, 5, 15 or 60 minutes, or Never on the Mac. `CoreStore.scenePhaseChanged` counts switching away on the Mac. `AutoLockTests` and `CoreStoreTests` cover it. |
| Face ID / Touch ID | The key is a data-protection Keychain item, `WhenUnlockedThisDeviceOnly` and `.userPresence`. A key that no longer matches is deleted, and Halo asks for the passphrase (`testStaleKeychainKeyIsDeletedAndStaysLocked`). |
| Recovery Key | The lock screen unlocks with it. Settings can regenerate it, behind a confirmation gate that blocks auto-lock. |
| Upgrades keep the vault | See "Upgrades and the vault's location" in `docs/beta-release.md`. The data is at `Application Support/Halo/halo.sqlite` inside the sandbox container for `com.spencermcguire.halord`. The Keychain group is `Z4JCFHY88D.com.spencermcguire.halord`, service `com.spencermcguire.halord.vault`. Nothing in a build changes either one, and losing the Keychain item only costs one passphrase unlock. |

## Should fix soon

- ~~**Wrong-passphrase rate limiting**~~ (spec §8). Fixed for 1.0: after five wrong passphrases or Recovery Keys in a row, each try waits 30 s, 1 min, 5 min, then 15 min (`UnlockThrottle`). The count is kept in Halo's folder, so quitting doesn't reset it.
- **Restore vs sync state.** A restored database brings back an old outbox and old `remote_version`s. The sync work owns this (core-foundation follow-ups, "Restore vs sync state"). Until sync lands, restore is safe.
- **Snapshots only when you unlock.** On a Mac that stays unlocked for days (auto-lock Never), no new daily snapshot is taken. Take one on a timer, or when the app comes to the front.
- **Sidebar:** no multi-select (the Rust API already takes lists), no Recents (last 10), and no Duplicate or New Credential in the context menu.
- **Sessions:** no tear-off tabs into their own window (two remote screens side by side), no toolbar on SSH tabs, and no live clipboard switch. Disconnect was added for 1.0: ⋯ More, the tab's context menu and Session ▸ Disconnect (⇧⌘D). It keeps the tab, to connect again.
- ~~**Export Diagnostics** has no log lines yet.~~ Fixed for 1.0: it ends with up to 500 of this launch's Halo log lines, with IP addresses and host names removed (`DiagnosticsLog`). Earlier launches aren't included.
- **Manual checklists:** most of the VNC checklist and all of the RDP checklist (`2026-10-30-rdp-manual-checklist.md`, "Result: not yet run") are still open. Run the RDP sections against the Windows PC in the first week: certificate trust and change, the sign-in forms, display scaling, keyboard layouts and sound. Also record the golden fixtures (E1 Task 10 Step 5).
- **RDP sound:** Windows' 186 ms sound blocks are longer than the jitter buffer's targets (E3 follow-up). Fix it if you hear gaps.

## Fine for beta

- Passphrase strength hint, Retry on the error banner, dimming inherited values in the inspector, and thin VoiceOver and Dynamic Type coverage.
- The iPhone toolbar has seven controls on RDP tabs. A prompt on a background tab has no sign on the tab.
- Return and Escape in sheets on an iPad with a hardware keyboard (checklist item).
- Migration failure runs "read-only" (spec §8). There's only one schema version so far, and the pre-migration backup exists.
- The "Hardening and tests (any time)" items in the core-foundation follow-ups.
- Audio "Remote", `ironrdp-server` from git, and zlib (RDP E1 follow-ups).
