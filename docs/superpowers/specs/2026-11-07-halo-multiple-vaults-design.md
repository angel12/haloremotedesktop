# Halo Multiple Vaults — Design

**Status:** Design approved, 2026-11-07
**Parent spec:** `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. This is slice 1 of its build order (§8): multiple vaults in the app, and per-credential keys in every vault (§4.1–4.2).
**Builds on:**
- the root spec (`2026-10-20-halo-remote-desktop-design.md`): the vault header, envelopes, inheritance, Keychain unlock;
- the iCloud sync milestone (`2026-11-01-halo-icloud-sync-design.md`): the passive sync engine, merge, the header rules, two-vault resolution;
- backups and snapshots (`crates/ffi/src/backup.rs`).

## 1. Goal and scope

The app holds **several vaults side by side**: at most one iCloud vault plus any number of Local vaults. Each shows as its own sidebar section; sessions open from any of them; one Face ID prompt unlocks all of them; folders and computers can be moved or copied between them. Every vault moves to **per-credential keys** so the server slices can share credentials selectively later.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Shape | One `HaloCore` per vault, each in its own folder, listed by a `VaultRegistry` |
| iCloud vaults | At most one. The CloudKit zone, header id and sync driver are unchanged |
| Local vault protection | Own passphrase and Recovery Key, same flow as today; Face ID day to day |
| Unlock | One biometric prompt unlocks every vault whose key is in the Keychain |
| Locking | Auto-lock and Lock lock all vaults together |
| Move / copy between vaults | Yes: drag moves, ⌥-drag copies, plus menu items; credentials and trust records come along; moves trash the source |
| Credential keys | CAK in a `keyring` record under the VK; one CK per credential under the CAK; migrated on first unlock |
| Session runtime | One shared process-wide tokio runtime instead of one per core |

### 1.2 Out of scope

Server vaults (slice 2), several iCloud vaults, locking vaults individually, per-vault auto-lock settings, sharing anything between vaults by reference (copies only).

## 2. Data layout

```
Application Support/Halo/
  vaults.json                    [{ vault_id, kind: "icloud" | "local", name, order }]
  session-tabs.json              [{ vault_id, host_id, endpoint_id }]   (app-wide; tab order spans vaults)
  vaults/<vault_id>/
    halo.sqlite (+ -wal, -shm)
    snapshots/
    *.pre-vN.bak
```

- `vaults.json` is device-local and never synced. Its `name` is a plaintext cache so the locked sidebar can show names. The real name lives in an encrypted `vault_settings` record (§3.3), which syncs for the iCloud vault.
- DEBUG builds keep using the `HaloTestDataName` temp directory as the root.

## 3. Rust core

### 3.1 `VaultRegistry` (FFI object)

- `open(root_dir)` reads `vaults.json`, runs the upgrade move (§6) if needed, and opens one `HaloCore` per entry, lazily on first use.
- `vaults() -> Vec<VaultEntry>`, `core(vault_id) -> HaloCore`, `create_local(name) -> (vault_id, HaloCore)`, `add_icloud() -> (vault_id, HaloCore)` (refused with `Invalid` if one exists), `rename`, `reorder`, `remove(vault_id, delete_data: bool)`.
- `vaults.json` is written atomically (temp file + rename).
- `HaloCore::open(data_dir)` itself does not change; each core still believes it is the only vault, and all existing tests stay valid.

### 3.2 Shared session runtime

`SessionManager` stops creating a runtime per core and uses one process-wide runtime (a `OnceLock` static, 2 worker threads). Session lifetimes and cancellation are unchanged.

### 3.3 New records

| Record type | Content | Merge |
|---|---|---|
| `vault_settings` | `{ name }`, HLC per field | Field by field, like nodes |
| `keyring` | `{ cak_key_id, CAK sealed under the VK }` | Never merged: on conflict the server copy wins whole, like the header |

Both have fixed record ids per vault, like the header.

### 3.4 Per-credential keys

- A credential record at the new schema version is `{ cak_key_id, wrapped CK (XChaCha20-Poly1305 under the CAK, AAD = credential id ‖ "ck") ‖ envelope under the CK }`. The outer envelope's AAD is unchanged (`record_id ‖ record_type ‖ schema_version`, plus `key_id`).
- The repository reads both the old (under VK) and new formats; it always writes the new format once the keyring exists.
- **Migration** runs on unlock, and for the iCloud vault only after the initial fetch has completed:
  1. If no `keyring` record exists, create one with a random CAK.
  2. Re-encrypt each old-format credential under a fresh CK, in batches; each is a normal local edit that goes to the outbox.
- **Concurrent migration on two devices:**
  - Keyring conflict: the server copy wins; the losing device re-wraps each of its CKs under the winning CAK and re-queues them.
  - Credential conflict: the existing merge decrypts both sides (whatever key each uses) and re-seals the result under one CK.
- **Older app builds** treat new-format credential records as "from a newer schema": kept untouched, read-only, and their secrets unavailable until that device updates.

### 3.5 Copy and move between vaults

`copy_nodes(from_vault, node_ids, to_vault, to_parent) -> Vec<new_id>` and `move_nodes(...)`, on the registry.

- Selected nodes and their descendants get fresh ids in the target vault and keep their relative order (new sort keys under `to_parent`).
- Every credential used, directly or inherited from an ancestor outside the selection, is copied once with a fresh id and re-linked. Inherited credentials are pinned onto the copied top-level node so resolution gives the same result. Inherited protocol settings are pinned the same way.
- Known hosts, pinned certificates and insecure acks for the copied endpoints' host and port are copied if the target lacks them.
- The whole target-side write is one transaction. A move then deletes the originals into the source vault's Trash (restorable for 30 days).
- Both vaults must be unlocked; otherwise `Locked` with the vault named.

## 4. Swift app

### 4.1 Stores

- `CoreStore` splits into an app-wide **`AppStore`** (`VaultRegistry`, app phase, `SessionStore`, auto-lock) and a **`VaultStore`** per vault (`HaloCore`, its Keychain item, `LibraryStore`, and for the iCloud vault `SyncController`).
- `SessionTab` gains `vaultId`; `SessionStore` opens tabs through `appStore.vault(vaultId).core`.
- App phases: `loading`, `welcome` (registry empty), `locked`, `unlocked`, `failed`. A vault-level state (`locked`, `unlocked`, `failed`) lives on each `VaultStore`.

### 4.2 Keychain and unlock

- Each vault's key is a generic password with service `com.spencermcguire.halord.vault`, account `vault-key.<vault_id>`, `WhenUnlockedThisDeviceOnly` + `.userPresence`.
- **One prompt:** `AppStore.unlockWithBiometrics()` evaluates the policy once on an `LAContext` ("Unlock Halo"), then reads every vault's item with `kSecUseAuthenticationContext` set to that context.
- A vault whose item is missing stays locked; its sidebar section offers "Unlock with passphrase…" / "Use Recovery Key…" and saves the key afterwards.
- Lock and auto-lock lock every vault; the global `autoLockSeconds` setting is unchanged.

### 4.3 Sidebar (Mac, iPad, iPhone)

- One collapsible section per vault, in registry order. Header: name, a cloud or device icon, and for iCloud the sync status. Headers can be dragged to reorder.
- Each section has its own Favorites, orphans and Trash. Search spans all vaults, results grouped by vault.
- New folders and computers go into the vault of the current selection; the "+" menu also offers "New Computer in ▸ <vault>".
- Section header context menu: Rename…, Vault settings…, Remove from this device…
- Drag a node onto another vault's section or folder: move. ⌥-drag: copy. Context menu: "Move to Vault ▸", "Copy to Vault ▸".
- Tab titles are unchanged ("db01 · SSH"). With more than one vault, the tab tooltip and the iPhone chip's menu header add the vault name.

### 4.4 Adding and removing vaults

- Sidebar footer "+" and the Welcome screen: **New Local Vault…** (today's create flow: name, passphrase, Recovery Key), **Join iCloud Vault…** (only when none exists), **Restore Backup…** (adds the restored vault as a new Local entry; see §5 for id clashes).
- **Remove a Local vault:** offers a backup export, then requires typing the vault's name; deletes its folder and Keychain item.
- **Remove the iCloud vault:** removes it from this device only (disables sync, deletes the local folder and Keychain item); its data stays in iCloud and can be joined again. While changes made on this device haven't reached iCloud (or sync is off, so Halo can't tell), it warns how many, offers a backup export and requires typing the vault's name, like a Local vault.

### 4.5 Settings

Backup, export and snapshots get a vault picker. The Sync section stays the iCloud vault's. Security (auto-lock, biometrics) stays app-wide.

## 5. Error handling

| Situation | Behavior |
|---|---|
| One vault's database fails to open | Only its section shows "Can't open <vault>" with Recover from Snapshot… and Remove…; other vaults work |
| Credential migration fails partway | Migrated credentials stay migrated; the rest retry on the next unlock; both formats stay readable throughout |
| Copy or move fails | The target write is one transaction; the source is trashed only after it commits |
| Target vault locked during copy or move | Refused: "Unlock <vault> first" |
| Restoring a backup whose `vault_id` is already registered | Ask: **Replace <vault>** or **Keep Both** (the restored copy gets a new `vault_id` and becomes a Local vault) |
| Restoring a backup of the iCloud vault when one already exists | It can only be added as a Local vault (Keep Both) or replace the existing one |

## 6. Upgrading an existing install

1. On launch, before any core opens: if `Halo/halo.sqlite` exists and `vaults.json` does not, read the header's `vault_id` (plaintext in the store's meta) and rename `halo.sqlite`, `-wal`, `-shm`, `snapshots/` and `*.pre-vN.bak` into `vaults/<vault_id>/`. Write `vaults.json` with one entry: `icloud` if the store's `sync_phase` meta key is not `off`, else `local`, named "Halo". Add `vault_id` to every entry in `session-tabs.json`.
2. Each step is a rename and `vaults.json` is written last, so a crash mid-move is finished on the next launch.
3. A store with no vault header yet (installed but never set up) is deleted and the app shows Welcome, but only when it holds no records, quarantined records, outbox or inbox rows and has no snapshots or backups beside it. Otherwise it is moved and registered like a damaged one (§9).
4. On the first unlock, the Keychain item is read from `vault-key`, saved under `vault-key.<vault_id>`, and the old item deleted. Then the credential migration (§3.4) runs.

**Release note: no downgrades.** The move is one-way. A build from before multiple vaults, installed over the new layout (or run on a Mac from an older copy), looks for `Halo/halo.sqlite`, finds none and shows Welcome as if there were no vault; creating one there would start a second, unrelated vault at the root. The data in `vaults/` is untouched, and updating again shows it. Every device, Mac and iPhone, must stay on the updated build; the release notes say so.

## 7. Testing

| Area | Tests |
|---|---|
| Registry | Add, remove, rename, reorder; a second iCloud vault refused; atomic `vaults.json` writes |
| Upgrade | Old layout moved; crash after each step resumes correctly; never-set-up store cleared; tabs file gains vault ids |
| Credential keys | Old→new migration; mixed old and new records readable; two devices migrating concurrently converge on one CAK and every credential stays readable; old builds keep new records untouched |
| Copy / move | Inheritance and settings resolve the same after copying; credentials copied once and re-linked; trust records carried; move trashes the source; failure leaves both vaults unchanged; locked target refused |
| Runtime | Two cores run sessions on the shared runtime; closing one core leaves the other's sessions alone |
| Swift unit | One-prompt unlock across vaults (mocked keychain); missing item leaves only that vault locked; tabs file migration |
| UI tests | Create a Local vault beside the iCloud one; open sessions from both; copy a folder across; relaunch; tabs restore into the right vaults |
| Manual checklist | Upgrade a real install with iCloud sync on, Mac and iPhone migrating at the same time; remove and re-join the iCloud vault |

## 8. Plans

- **I1 — Rust:** registry, upgrade move, shared runtime, `vault_settings` and `keyring` records, per-credential keys and migration, copy and move, FFI.
- **I2 — the app:** `AppStore` / `VaultStore`, Keychain per vault and one-prompt unlock, sidebar sections, add / remove / restore flows, copy and move UI, settings, UI tests.

## 9. Changes made while planning and building I1 and I2

Plan I1 (Rust):

- **No `keyring` record.** The first CAK (`cak_key_id` 1) is derived from the VK and the vault id, so devices migrating at the same time always agree on it and never upload credentials the other can't read. A random CAK stored in a keyring record arrives with rotation in the shared-vaults slice, which must rotate to it before a member with credential scope None or Selected joins.
- **Keyed credentials are framed inside the row's envelope bytes** (`cak_key_id u32 LE ‖ wrapped CK length u16 LE ‖ wrapped CK ‖ inner envelope`) at schema 6, and the CK is kept across edits.
- **Rows whose credential key is unavailable** (no CAK, unknown `cak_key_id`) count as unreadable: never quarantined, kept untouched by merge and reseal.
- **`vault_settings` has the fixed id `…0002`**, next to the header's `…0001`, and is stamped at schema 6.
- **Dropping a `SessionManager` ends its sessions** through its shutdown channel; `remove` calls `close_all`; a plain `lock` still leaves sessions alone, as today.
- **Registry entry ids** equal the header's `vault_id` for new Local vaults (the core is told the id before `create_vault`), but not for iCloud joins or "Keep Both" restores, where the header comes from elsewhere. Clash checks compare header ids.
- **A backup clash is a result, not an error:** `add_from_backup` returns `BackupAdd::AlreadyRegistered { existing_id }`, so Swift's exhaustive `HaloError` switches don't change.
- **A damaged or unopenable legacy store is moved, never deleted,** under a single deterministic id (the one existing `vaults/<uuid>/` folder, else `LEGACY_VAULT_ID`) and registered as Local "Halo"; `core(id)` then reports the error so the app can show "Can't open".
- **`move_nodes` returns `MoveOutcome { new_ids, source_trashed }`.** If the copy committed but the originals couldn't be trashed, the copy stands and the app says so, so a retry can't duplicate it.
- **A copied node whose saved credential is missing in the source** gets `CredRef::Prompt`.
- **Inherited values are pinned generically:** any inherited value that came from a folder outside the selection, or would differ under the new parent (ports, protocol settings, credentials), is written onto the copied top-level node.

Plan I2 (Swift):

- **`CoreStore` became `AppStore` and `VaultStore`,** with `AppStore` keeping the old surface for the focused vault (the one whose sheet is open, else the selection's, else the first unlocked one), so views changed type name only. The app phase is derived from the vaults; `.recoveryKey` stays the first vault's setup screen.
- **A Local vault can't become the iCloud vault.** The Sync section belongs to the iCloud vault; with none, Settings shows iCloud's status only. An upgraded install with sync off is Local and loses "Turn on sync"; Join iCloud Vault… (creating it when iCloud has none, which turns sync on) and copying across replaces it.
- **A new iCloud vault is made through Join:** when Join finds no vault in iCloud, Create Vault creates the iCloud vault on the entry the join registered and turns sync on.
- **The Keychain read checks which items exist first** (attributes only, no prompt), then evaluates `.deviceOwnerAuthentication` once ("Unlock Halo") and reads each item with that context. The old `vault-key` item is read in the same prompt and moved to the vault it opens.
- **Upgrading the Keychain item:** the old `vault-key` item is deleted only after it was saved under its owner vault's own item; a legacy key rejected by one vault is tried on the other item-less vaults; a passphrase unlock no longer deletes it (it's cleaned up on the next biometric unlock).
- **`session-tabs.json` keeps camelCase keys** (`vaultId`, `hostId`, `endpointId`); entries of vaults still locked stay in the file after the open tabs, and restored tabs take their old places among other vaults' tabs. A locked vault's tab keeps running; Reconnect says "Unlock *vault* first."
- **Duplicate and Save as Connection Default on a tab whose vault is locked do nothing** (Duplicate says "Unlock *vault* first."), like Reconnect.
- **One selection, search and sheet for all vaults** (`Workspace`); drags carry `halo-node:<vault>:<node>`. Inside a vault's section, Favorites and Unfiled are disclosure rows (a list section can't hold sections). Search covers unlocked vaults only (a locked vault's names are encrypted).
- **A sheet is presented only in its own vault's library;** locking a vault closes its sheet and clears its selection. `selectsNewItems` is one setting on the shared Workspace.
- **The lock screen has a vault picker** when several vaults are locked and none is unlocked: its passphrase and Recovery Key fields unlock the chosen one; the rest unlock from their sections.
- **"Recover from Snapshot…" is "Recover from Backup…"**, a file picker, offered for a damaged header only; other open failures offer Remove….
- **Welcome names its first vault "Halo"**; New Local Vault… asks for a name.
- **Rename… and Vault Settings… are offered only for unlocked vaults** (renaming a locked vault would be undone by the encrypted name on unlock).
- **⌥-drag copies on the Mac only;** iPad and iPhone use Copy to Vault ▸. A move whose Trash step failed says "Copied to *vault*, but the originals couldn't be moved to Trash." as a notice, not an error; a selection on a moved node is cleared.
- **Settings has a vault picker** for passphrase, Recovery Key, diagnostics and backups; Security and Sessions stay app-wide. Credentials show the focused vault's.
- **A new vault's name goes into its encrypted record when it is created** (Local, Welcome's first vault "Halo", and the iCloud vault made after an empty Join, which keeps its entry's name). Before, only Rename wrote it, so a backup added back with Keep Both came back as "Halo". If the write fails the vault still exists and its Recovery Key is shown; only the sidebar's copy has the name.
- **Removing the iCloud vault with unsent changes asks first:** with changes not yet in iCloud (the sync status's pending count) or sync off, the Remove sheet says how many, offers Export Backup… and needs the vault's name typed; it reads the count again when Remove is pressed. With nothing pending it removes as before.
- **Backup file names are made safe:** `/`, `\`, `:` and control characters in a vault's name become `-` (a name of only dots becomes "Vault"), so a vault named "Home/Lab" exports, including from the Remove sheet.
- **The registry never holds its lock while a core calls listeners:** `rename` and `remove` release it before `set_vault_name` and `lock`, as copy and move already did. A failed encrypted rename puts back only that entry's name, and only if nothing renamed it meanwhile.
- **The upgrade move keeps a header-less store that holds data:** it is deleted only with no records, quarantine, outbox or inbox rows and no snapshots or backups beside it; otherwise it is moved under the legacy id and registered as Local "Halo", so `core(id)` reports the problem.
- **No downgrades** (§6): an older build sees no vault on the new layout. Every device must stay updated.
- **The UI test uses two Local vaults** (test builds have no iCloud container); the iCloud vault's part is in the unit tests and the manual checklist. One Face ID / Touch ID prompt unlocking several vaults' Keychain items (a shared `LAContext`) is verified only by the manual checklist.
