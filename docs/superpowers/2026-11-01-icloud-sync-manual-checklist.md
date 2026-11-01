# iCloud sync — manual two-device checklist

Spec: `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md`. Devices: your Mac (with your real vault) and your iPhone, both signed in to the same Apple Account with iCloud Drive on. Debug builds talk to CloudKit's **Development** environment, so nothing here touches what a TestFlight build will see.

Tick each box, and write down anything odd next to it (what you did, what you saw, the time).

## 0. Before you start (one time)

- [ ] **Capabilities registered.** Plan F2 Task 1 has the steps (iCloud container `iCloud.com.spencermcguire.halord`, Push Notifications, and on iOS Background Modes → Remote notifications).
- [ ] **First signed run from Xcode:**
  - [ ] the Mac (scheme Halo, My Mac, ⌘R);
  - [ ] the iPhone (scheme Halo, your iPhone, ⌘R).
- [ ] **A backup of the Mac vault exists.**
  - [ ] In Settings → Backups, use **Export Backup…**, and keep the file somewhere safe.
  - [ ] Note how many computers, folders and credentials the Mac shows: ____ / ____ / ____.

## 1. Turn on sync on the Mac (first upload)

- [ ] **Turn sync on.** Settings → iCloud Sync → **Sync with iCloud** → **Turn On**.
  - [ ] The status goes "Waiting for iCloud", then "Uploading your vault", then "Syncing", then "Up to date".
- [ ] **The presync snapshot exists.** A `halo-snapshot-…-presync.sqlite` file appears in Settings → Backups (snapshots list).
- [ ] **The data reached CloudKit.** CloudKit Console → `iCloud.com.spencermcguire.halord` → Development → Private Database → zone **Vault**.
  - [ ] It has one `Envelope` record per item, plus one with `rtype = vault_header`.
  - [ ] The payloads are unreadable bytes. No names or addresses are visible.
- [ ] **The sidebar footer says "Up to date".**

## 2. Join on the iPhone

- [ ] **Join.**
  - [ ] Delete Halo from the iPhone first if it has a test vault.
  - [ ] Launch, then **Join vault from iCloud** → **Join**.
  - [ ] It shows "Looking for your vault in iCloud…", then the lock screen with "Enter your vault's passphrase or Recovery Key to finish joining."
- [ ] **Unlock.** **Use passphrase** → your Mac vault's passphrase.
  - [ ] The tree, credentials and counts match step 0.
- [ ] **Connect.** Open one SSH or RDP connection from the iPhone using a saved credential.
  - [ ] The password works.
  - [ ] A trusted host key or certificate synced, so you aren't asked to trust it again.
- [ ] **Face ID.** Lock, then unlock with Face ID.

## 3. Everyday edits

- [ ] **Mac to iPhone.** Rename a folder on the Mac.
  - [ ] Within about 30 s it shows on the iPhone (foreground the app if needed).
- [ ] **iPhone to Mac.** Add a computer on the iPhone.
  - [ ] It appears on the Mac.
- [ ] **A move.** Move a computer into another folder on the Mac.
  - [ ] It moves on the iPhone.
- [ ] **Trash and restore.** Trash a computer on the iPhone.
  - [ ] It's in the Mac's Trash.
  - [ ] Restore it on the Mac, and it comes back on the iPhone.
- [ ] **Settings.** Change a folder's default SSH port on the Mac.
  - [ ] The iPhone's inspector shows it as inherited.

## 4. Offline edits on both devices

- [ ] **Go offline.** Put the iPhone in Airplane Mode, and turn the Mac's Wi-Fi off (or unplug it).
- [ ] **Edit both.**
  - [ ] On the Mac: rename computer **A**, and change computer **B**'s notes.
  - [ ] On the iPhone: change computer **A**'s notes, and rename computer **B**.
  - [ ] On both: add one new computer each.
- [ ] **Reconnect** the Mac first, then the iPhone.
  - [ ] Both devices end with A's name from the Mac and A's notes from the iPhone.
  - [ ] Both end with B's notes from the Mac and B's name from the iPhone.
  - [ ] Both new computers are on both devices.
  - [ ] Neither shows "items couldn't sync".

## 5. Conflicting edits to the same field

- [ ] **Edit while offline.** With both offline, rename computer **C** on the Mac to "C-mac", then a minute later on the iPhone to "C-phone".
- [ ] **Reconnect both.**
  - [ ] Both show **C-phone** (the later edit wins).

## 6. A credential edit

- [ ] **Change the password.** On the Mac, change a saved credential's password to a new value. (Use a test machine, or change it on the server too.)
- [ ] **Connect from the iPhone** with that credential.
  - [ ] The new password is used.
- [ ] **Switch the secret type.** On the iPhone, change that credential from a password to an SSH key.
  - [ ] The Mac shows it as a key, never a mix of password and key fields.

## 7. A locked device catches up

- [ ] **Edit while the iPhone is locked.** Lock Halo on the iPhone, and leave it in the background for a few minutes. On the Mac, add a folder.
- [ ] **Unlock the iPhone.**
  - [ ] The folder is there right after unlocking.

## 8. Passphrase change

- [ ] **Change it on the Mac.** Settings → **Change Passphrase**.
- [ ] **Check the iPhone.** Sync the iPhone (foreground it).
  - [ ] Settings → iCloud Sync shows "The vault's passphrase was changed on another device."
  - [ ] Lock, then unlock with the **new** passphrase.

## 9. iCloud sign-out and account change (use a spare Apple Account if you have one)

- [ ] **Sign out.** On the iPhone, Settings → Apple Account → Sign Out (keep data on the device).
  - [ ] Halo shows "Paused: sign in to iCloud to sync".
  - [ ] Edits still work locally.
- [ ] **Sign back in** with the same account.
  - [ ] The banner goes away.
  - [ ] The offline edits upload.
- [ ] **Different account (optional).** Sign in with a **different** account.
  - [ ] Halo shows "Paused: a different iCloud account is signed in".
  - [ ] Nothing uploads (CloudKit Console for that account stays empty) until you tap **Sync with This Account**.

## 10. Two vaults (optional; needs a spare device or a reset iPhone)

- [ ] **Create a second vault.** On a device with sync off, create a new vault with one computer "Spare".
- [ ] **Turn sync on** with the same Apple Account.
  - [ ] It shows "Paused: iCloud holds a different vault".
  - [ ] Nothing uploaded.
- [ ] **Copy the items in.** **Choose…** → **Copy This Device's Items into the iCloud Vault…** → the Mac vault's passphrase.
  - [ ] "Spare" appears on the Mac.
  - [ ] The device now unlocks with the Mac vault's passphrase.

## 11. Afterwards

- [ ] **Counts.** The Mac's counts equal step 0 plus what you added.
- [ ] **Quarantine.** Settings → Diagnostics: "Unreadable items" is 0 on both devices.
- [ ] **Clean up.** Remove the test computers.

Report back with the boxes you couldn't tick.
