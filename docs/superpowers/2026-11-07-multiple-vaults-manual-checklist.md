# Multiple vaults — manual checklist

Spec: `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md` (§7). Run it on a Mac and an iPhone. You need:
- a Mac and an iPhone on one iCloud account, both running the build from `main` before Plan I2, with iCloud sync on and several credentials saved;
- the I2 build, to install over them.

Tick each box, and write down anything odd next to it: what you did, what you saw, and the time.

## 1. Upgrade with sync on, both devices at once

- [ ] **Install together.** Install the I2 build on the Mac and the iPhone together and open both.
  - [ ] Each shows one iCloud section named "Halo" with the same connections.
  - [ ] One Face ID / Touch ID prompt ("Unlock Halo") unlocks it.
  - [ ] Tabs that were open before come back.
- [ ] **Credentials.** Every credential still connects on both devices (the credential migration, spec §3.4).
- [ ] **Sync.** Settings ▸ Sync shows the same status as before.
- [ ] **Keychain.** Keychain Access (Mac) shows `vault-key.<id>` and no `vault-key`.

## 2. A Local vault beside it

- [ ] **New Local Vault…** "Work", with its own passphrase and Recovery Key.
- [ ] **One prompt for both.** Lock, then one Face ID / Touch ID prompt unlocks both vaults (their Keychain items share one authentication context). Automated tests can't check this.
- [ ] **Work's item gone.** Delete `vault-key.<work id>` in Keychain Access and lock.
  - [ ] Only Work stays locked, with **Unlock with Passphrase…**.
  - [ ] Unlocking with the passphrase saves the key again.

## 3. Sidebar

- [ ] Headers show cloud and device icons, and iCloud's sync status.
- [ ] Sections collapse and expand.
- [ ] Drag Work above Halo, quit and reopen: the order stays.
- [ ] Favorites, Unfiled and Trash are per vault.
- [ ] Search finds names in both vaults, grouped by vault.
- [ ] Add ▸ New Computer in ▸ Work.

## 4. Copy and move

- [ ] Drag a folder from Halo onto Work's header: it moves, and Halo's Trash has it (restore it).
- [ ] ⌥-drag copies (Mac).
- [ ] **Copy to Vault ▸** and **Move to Vault ▸** work on the iPhone.
- [ ] A copied computer connects with its inherited credential and port, and its host key isn't asked again.
- [ ] With Work locked, a move says "Unlock Work first."
- [ ] The iPhone sees Halo's changes, never Work's.

## 5. Tabs

- [ ] Open tabs from both vaults.
- [ ] The tooltip (Mac) and the chip's menu (iPhone) name the vault.
- [ ] Lock with tabs open, unlock only Halo: Work's tabs keep their screens, and Reconnect says "Unlock Work first."

## 6. Rename and Settings

- [ ] **Rename…** Halo on the Mac; the iPhone shows the new name after its next unlock.
- [ ] **Vault Settings…** opens on that vault.
- [ ] Change Passphrase, Export Backup and snapshots act on the picked vault only.

## 7. Restore

- [ ] **Restore Backup…** with a backup of Halo offers Replace or Keep Both.
  - [ ] Keep Both adds a Local vault that opens with the backup's passphrase.

## 8. Remove and re-join iCloud

- [ ] **Remove from This Device…** on the iCloud vault: it leaves the Mac, the iPhone still has it, iCloud keeps it.
- [ ] **Join iCloud Vault…** brings it back after its passphrase.
- [ ] Remove Work (typed name, backup offered): its folder and Keychain item are gone.
