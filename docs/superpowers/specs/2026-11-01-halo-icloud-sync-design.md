# Halo iCloud sync — design

**Status:** Design approved 2026-11-01
**Parent spec:** `2026-10-20-halo-remote-desktop-design.md`, §3 (records, tree rules), §4 (vault, Join), §5 (sync engine and CloudKit driver). This document narrows §5 to what gets built and settles what §5 left open. Where they differ, this document wins.
**Spike:** `docs/superpowers/spikes/2026-10-20-cksyncengine-uniffi.md` (passed between a Mac and an iPhone).
**Build step:** 6 of §11, in two plans: **F1** (Rust: clocks, merge, store, engine, FFI) and **F2** (Swift: CloudKit driver, Join, entitlements, account handling, sync UI).

## 1. Goal and decisions

Connections, folders, folder and connection settings, credentials (usernames and secrets) and trust records sync between the user's Mac, iPhone and iPad through their private iCloud database. The user's Mac already holds real data, so **no step may lose or overwrite local data**, every destructive step is preceded by a snapshot, and nothing is ever uploaded into a different iCloud account's zone.

| Topic | Decision |
|---|---|
| Container | `iCloud.com.spencermcguire.halord`, read from the `HaloCloudContainer` Info.plist key (build setting `HALO_ICLOUD_CONTAINER`), never `CKContainer.default()` |
| Turning sync on | Opt-in. Off until the user turns on **Sync with iCloud** in Settings, or chooses **Join vault from iCloud** on a new device |
| While locked | CloudKit keeps fetching. Remote records are stored still encrypted in an inbox and merged on unlock. Local pending edits still upload (pushing needs no key) |
| A device's vault ≠ iCloud's vault | Sync pauses. The user chooses: keep this vault on this device only, use the iCloud vault instead, or copy this device's items into the iCloud vault |
| App preferences | Confirm-close and auto-lock stay per device (`UserDefaults`). "Settings" that sync are connection and folder settings, which live in node records |
| Restore | Built by the Beta readiness session (`Store::restore_from`). Sync extends its `Store::after_restore` hook (§7) |

## 2. Clocks and merge (`core-sync`, pure logic)

### Payload format

The model types (`Node`, `Credential`, `KnownHost`, `InsecureAck`, `PinnedCert`) do not change. The envelope plaintext changes, from the bare record JSON to:

```json
{ "r": <record JSON>, "c": { "<path>": [wall_ms, counter, device], ... } }
```

- `SCHEMA_VERSION` becomes **2**. Schema-1 rows (bare record JSON) still read, with an empty clock map. Every missing path counts as clock zero.
- A build that only knows schema 1 sees schema-2 rows as "newer schema" and leaves them alone, which is correct.
- `device` is a random `u32` per device, stored in `meta` as `device_id`. `after_restore` replaces it, so a backup restored onto another device doesn't share a clock identity.

### Hybrid logical clock

- `Hlc { wall_ms: u64, counter: u32, device: u32 }`, ordered by `(wall_ms, counter, device)`.
- The last issued clock is persisted in `meta` (`hlc_last`).
- **Local tick:** `wall = max(now, last.wall)`; the counter increments if the wall didn't move, otherwise it resets to 0.
- **Receive:** after a merge, `last = max(last, every clock seen)`.
- Clock skew is not clamped in v1 (§9).

### Paths and merge units

A path is a JSON Pointer into `r`. The merge units are:

- **Leaves:** non-object values (strings, numbers, booleans, null, arrays such as `tags`).
- **Atomic objects:** treated as one leaf and never mixed field by field:
  - any object with a `"mode"` key (`Inheritable<T>`, `CredRef`);
  - for credentials, `/secret`, so a password never combines with SSH-key fields;
  - for trust records, the whole record (`""`), because trust records are replaced, never edited.
- **Maps with entries:** `/kind/endpoints`. Each entry `/kind/endpoints/<uuid>` has its own **presence clock**, and its fields are merged inside it.
- **Every other object** (`Node` root, `/kind`, `/kind/defaults`, `/kind/defaults/rdp`, endpoint `settings`, …) is recursed into.
  - A node's kind (`/kind/type`) and an endpoint's protocol (`settings/protocol`) never change after creation, so recursing through these tagged objects can't mix variants.
  - A test asserts that every tagged object reachable in a full sample record is either atomic or never-changing.

The rules are data (a small per-record-type table of atomic paths and map paths), so adding a field to a model type needs no merge code.

### Stamping local edits

`Repository::put` decrypts the stored copy (if any), compares old and new JSON unit by unit, and gives every unit that changed one fresh local tick.

- An added endpoint stamps its presence clock and each of its fields.
- A removed endpoint keeps a presence clock whose value is "absent" (a tombstone in `c`).
- **Moves** change `/parent_id` and `/sort_key`, so they are stamped like any other field. This closes the follow-up "HLC on moves".

### Merging two copies of one record

Unit by unit, the side with the newer clock wins. Equal clocks are impossible across devices, because `device` differs.

- **Map entries:** if one side's presence clock says "absent" and is newer than every clock inside the other side's entry, the entry is deleted. Otherwise the entry survives with its fields merged.
- **The merged clock map:** the per-unit maximum.
- **Determinism:** the merge is commutative and idempotent, and absorbs a copy it already merged; property tests check these. It is not associative across delete-vs-edit of an endpoint, which a hub (every merge is device copy vs. server copy) doesn't need. Any edit inside an endpoint renews its presence clock.

### Breaking cycles

After every batch of remote records is merged, `core-sync` looks for parent loops among live nodes. In each loop, the node whose `/parent_id` clock is newest is moved to the root.
- The move is stamped as a local edit and queued.
- Every device picks the same node, and the results merge to the same value, so devices converge.

`Tree::orphans` also lists nodes stuck in a loop, under "Unfiled", as a last resort.

## 3. Store changes (`core-store`, migration 0002)

| Change | Why |
|---|---|
| `records.version BLOB` (replaces `remote_version TEXT`, which is copied over and then ignored) | CloudKit's archived system fields, about 2 KB, opaque |
| `outbox.generation INTEGER NOT NULL DEFAULT 0` (generations come from a never-repeating counter in `meta`), `outbox.conflicts INTEGER NOT NULL DEFAULT 0`, `outbox.flagged INTEGER NOT NULL DEFAULT 0` | Generation-checked pushes; the conflict retry counter (§5 of the parent spec) |
| New `inbox (id PRIMARY KEY, rtype, schema, envelope, version, seq)`; remote deletes need no key and apply at once through `remote_deleted` | Remote records waiting for the vault key; deletions received before the zone is confirmed wait there as markers |
| `meta`: `device_id`, `hlc_last`, `sync_engine_state`, `sync_enabled`, `sync_account`, `sync_phase`, `sync_remote_header` | All sync state in one place, so a backup carries it consistently |

- **`put_local`** takes the next generation each time. A local edit doesn't reset the conflict counter or the flag; only **Retry** (`unflag`) or `mark_all_dirty` does.
- **`put_remote(row)`** writes the record and its version and never touches the outbox. This closes "Remote apply path".
- **`push_succeeded(id, version, sent_generation)`** stores the version. It deletes the outbox entry only if its generation is still `sent_generation`, and returns whether the record is still dirty. This closes the "`mark_pushed` race"; `mark_pushed` is removed.
- **Tombstones:** a pushed tombstone (`deleted = 1`) is removed from `records` once its delete succeeds.

## 4. Engine (`core-sync` + FFI `SyncEngine`)

### Interface

`HaloCore.sync()` returns an `Arc<SyncEngine>` that shares the core's lock. Swift drives it; Rust never calls out to make progress.

```rust
fn pending_changes(limit: u32) -> Vec<PendingChange>;  // { id, delete }; withheld: flagged ids, ids with an inbox entry, everything while a restore awaits its re-stamp, and everything but the header until the header is confirmed
fn outgoing(id: String) -> Option<OutgoingRecord>;  // None = no longer dirty (or withheld)
fn apply_remote(records: Vec<RemoteRecord>) -> ApplyReport;
fn remote_deleted(ids: Vec<String>) -> ApplyReport;
fn push_succeeded(id: String, version: Vec<u8>, sent_generation: u64) -> bool; // true = still dirty
fn delete_succeeded(id: String) -> bool;
fn resolve_conflict(id: String, server: RemoteRecord);  // merge (or inbox if locked); driver re-queues
fn record_gone(id: String);                         // unknownItem on save: clear version, keep dirty
fn save_engine_state(bytes: Vec<u8>); fn load_engine_state() -> Option<Vec<u8>>;
fn reset_sync_state();                              // clear versions + engine state + inbox, mark all dirty
fn status() -> SyncStatus;
// lifecycle (§5)
fn enable(account: String) -> EnableOutcome; fn disable();
fn account_changed(account: Option<String>) -> AccountCheck;
fn initial_fetch_done() -> FetchOutcome;
fn set_listener(listener: Option<Arc<dyn SyncListener>>);  // outbox_changed(), status_changed()

RemoteRecord   { id, record_type, schema: u32, version: Vec<u8>, envelope: Vec<u8> }
OutgoingRecord { id, record_type, schema: u32, version: Option<Vec<u8>>, envelope: Vec<u8>, deleted: bool, generation: u64 }
ApplyReport    { requeued: Vec<String>, changed: bool }
```

**Listener rule:** no lock is held while calling `SyncListener` or `CoreListener`. A test re-enters `SyncEngine` from inside the callback. Local edits made through `HaloCore` call `outbox_changed()`; the driver then reads `pending_changes`.

### Applying remote records

Every remote record first goes into the `inbox`, and its version is stored. Draining the inbox needs the vault key, so it runs immediately when the vault is unlocked, and otherwise on unlock. For each entry:

| Local state | Result |
|---|---|
| No local row | Decrypt to validate, then `put_remote` |
| Local row, not dirty | The server copy wins whole: it already holds everything this device pushed (merging could bring back fields the server's history dropped) |
| Local row, dirty | Merge. If the merge equals the server copy, drop the outbox entry; otherwise store the merge, keep it dirty and report it in `requeued` |
| Schema newer than this build | `put_remote` the raw envelope untouched; the record is read-only here (§5 "Unknown newer schema"). A dirty local copy is quarantined first, never dropped |
| Fails to decrypt or parse | Quarantine (existing rules), never merge |

The header record is handled separately (§5).

After the inbox drains: break cycles (§2), refresh the in-memory tree and credentials, and notify `CoreListener` with `structure`, `credentials` and `vault` set as needed.

### Conflicts and flags

- `resolve_conflict` merges against the server copy and increments `conflicts`.
- After the **6th** conflict for one id, the record is `flagged`: it is withheld from pushing, the local copy is kept, and the sync status lists it. **Retry** clears the flag.
- When the vault is locked, the server copy goes to the inbox and the id is withheld until unlock.

### 30-day Trash purge

On unlock, nodes whose `deleted_at` is more than 30 days old are replaced with tombstones and queued. The driver sends real CloudKit deletes. When a remote delete arrives (`remote_deleted`), the local row and any outbox entry are removed; a node that is deleted while being edited elsewhere stays deleted.

### Trust records

`KnownHost`, `InsecureAck` and `PinnedCert` sync like any record (atomic, last writer wins). Two devices can trust the same `(host, port)` under different record ids. The load keeps only the newest one per key (`added_at_ms`, then id), and the drain tombstones the others. That way a mismatch warning can't flip between two stored keys.

## 5. Vault header and the entry paths

### Header record

- The header is stored under one fixed record id, the constant `HEADER_RECORD_ID`: a hard-coded UUID that is the same for every vault, so two vaults racing into one zone collide on it. It is stored once per zone, with `rtype = "vault_header"`.
- Its payload is the header JSON, unencrypted. It contains only wrapped keys and the `key_check`.
- It is never merged field by field. When a remote header arrives:
  - **Same `vault_id`, and it passes `verify_key` with the unlocked key:** it replaces the local header. If the vault is locked, it waits in the inbox and is verified on unlock.
  - **Same `vault_id`, but it fails verification** (tampered with, or a key rotation this build doesn't support): sync pauses with a "header could not be verified" status.
  - **A conflict between two passphrase changes:** the server's copy wins, and the status shows "Your passphrase was changed on another device". The losing device's local passphrase change is discarded; its key is unchanged.
  - **Different `vault_id`:** the two-vault state, described below.

### Sync phases

`sync_phase` in `meta` is one of `Off`, `AwaitingFirstFetch`, `UploadingHeader`, `Active`, `Paused(reason)`.

| Reason | Shown as |
|---|---|
| `NoAccount` | Sign in to iCloud to sync |
| `AccountChanged` | A different iCloud account is signed in |
| `DifferentVault` | iCloud holds a different vault |
| `HeaderUnverified` | The vault in iCloud could not be verified |

`pending_changes` returns nothing unless the phase is `UploadingHeader` (the header only) or `Active`.

### Turn on sync (an existing vault, usually the Mac)

1. Check `accountStatus()`. Fetch `userRecordID` and call `enable(account)`, which stores it as `sync_account` and sets `AwaitingFirstFetch`.
2. Take a snapshot: `halo-snapshot-<stamp>-presync.sqlite`, using the Beta readiness shape, which daily pruning never deletes.
3. The driver queues the zone save and calls `fetchChanges()`. When the fetch succeeds, `initial_fetch_done()` decides:
   - **No header in iCloud:** queue the header alone (`UploadingHeader`). When its push succeeds, go `Active`; `enable` already queued every record.
     - If the header save hits a conflict, another device won the race to an empty zone. The phase becomes `Paused(DifferentVault)`, or `Active` if it turns out to be the same vault.
     - No record is ever uploaded before this device's header is confirmed as the zone's header.
   - **Same vault:** go `Active`. The inbox merges, then local dirty records push.
   - **Different vault:** go `Paused(DifferentVault)`.
4. If the fetch fails, sync stays `AwaitingFirstFetch` and retries. Turning sync on offline shows "Waiting for iCloud".

### Join (a new device: no local vault)

1. Welcome → **Join vault from iCloud**.
2. Check the account, call `enable(account)`, and fetch.
3. The header arrives through `apply_remote` and is stored in `meta`. The core's phase goes from `NoVault` to `Locked`. Other records wait in the inbox.
4. If no header is found after the fetch, the screen says "No Halo vault in this iCloud account", with Create vault and Cancel.
5. The user unlocks with the passphrase or Recovery Key, using the existing `unlock_with_*`. The key goes to the Keychain, and the inbox drains.

### Two different vaults (device vault X, iCloud vault Y)

Sync is paused, with a banner and a sheet offering three choices:

- **Keep this vault on this device only:** `disable()`. The inbox and sync state are cleared, and X is untouched.
- **Use the iCloud vault instead:**
  1. Take a presync snapshot of X.
  2. Clear the records, outbox and quarantine, and install Y's header. The phase becomes `Locked`.
  3. The user unlocks with Y's passphrase or Recovery Key, and the inbox drains.
  - X stays in the snapshot, restorable from the Backups list.
- **Copy this device's items into the iCloud vault** (X must be unlocked):
  1. The user enters Y's passphrase or Recovery Key, which unwraps Y's key.
  2. Take a presync snapshot.
  3. In one transaction, re-encrypt every X record (nodes, credentials, trust) under Y's key, with fresh clocks for every unit. Record ids are kept, so credential references still resolve.
  4. Clear versions, install Y's header, and mark everything dirty.
  5. Return Y's key for the Keychain, go `Active`, and drain the inbox.

  Copied items and Y's items sit side by side, and duplicate trust records collapse as in §4.

### iCloud account changes

- Check `accountStatus()` at launch and on every `accountChange` event. `accountChange(.signIn)` at first launch is not a switch. Compare `userRecordID` with `sync_account`.
- **Signed out:** `Paused(NoAccount)`; local data is kept and edits keep queueing.
- **A different account:** `Paused(AccountChanged)`. Nothing uploads.
  - The banner asks **Sync with this account?**
  - Confirming calls `reset_sync_state()`, stores the new account, and continues from step 2 of "Turn on sync": snapshot, fetch, decide. That can lead to the two-vault state.
  - Declining leaves sync paused.
- **The zone is deleted** (`fetchedDatabaseChanges` with a deletion of `Vault`): pause with "iCloud data was deleted". **Upload again** runs `reset_sync_state()` and the "No header" path. Halo never recreates the zone silently.

## 6. Swift (F2)

All new code goes in `app/Halo/Sync/`.

**`CloudSyncDriver`**: an `actor` conforming to `CKSyncEngineDelegate`, shaped like the spike.
- Configuration: private database, zone `Vault`, record type `Envelope` with fields `payload: Bytes`, `rtype: String`, `schema: Int64`, `deleted` handled as CloudKit deletes.
- It maps `CKRecord` to and from `RemoteRecord`/`OutgoingRecord`, calls Rust synchronously, and never awaits the engine inside a delegate callback.
- It saves engine state on every `stateUpdate`.
- Errors it handles:
  - `serverRecordChanged`: `resolve_conflict`, then re-queue.
  - `zoneNotFound` on save: re-add the zone save, then re-queue.
  - `unknownItem`: `record_gone`, then re-queue.
  - Network and quota errors are surfaced in the status.

**`SyncController`**: `@MainActor @Observable`. It owns:
- the driver's lifetime (start on enable and on launch when enabled; stop on disable);
- the account checks;
- the triggers: foreground, about 2 s after an edit (via `outbox_changed`), push, and **Sync now**;
- the status that the views show.

If the container key is empty, as in ad-hoc builds and UI tests, sync shows "Not available in this build" and never touches CloudKit.

**UI:**
- **Settings → Sync:**
  - the switch;
  - account and status;
  - last successful sync;
  - pending count;
  - flagged records with **Retry**;
  - **Sync now**.
- **Sidebar footer:** a small status glyph (synced, syncing, paused, error) that opens the same status as a popover.
- **Welcome:** **Join vault from iCloud** replaces the disabled button.
- **Two-vault sheet**, **account-changed banner**, and **zone-deleted banner** (§5).

**Entitlements**, owned by this work; the Beta readiness session does not touch them:
- `Halo-macOS.entitlements`:
  - `com.apple.developer.icloud-container-identifiers = [iCloud.com.spencermcguire.halord]`;
  - `com.apple.developer.icloud-services = [CloudKit]`;
  - `com.apple.developer.aps-environment = development`.
- A new `Halo-iOS.entitlements` with the same keys, using `aps-environment`, and `INFOPLIST_KEY_UIBackgroundModes = remote-notification`.
- The ad-hoc entitlements and the container build setting stay empty for automated runs.

## 7. Restore and sync

The Beta readiness session's `Store::restore_from` swaps in a whole database, then calls `Store::after_restore`. Sync extends that hook:
- new `device_id`;
- every live record restamped with fresh clocks (so restored values win over newer remote edits when they meet);
- versions, the engine state and the inbox cleared;
- every record marked dirty;
- `sync_phase` set to `AwaitingFirstFetch` if sync was on.

Restamping needs the key, so the hook sets `meta.restamp_pending`, and the restamp runs on the next unlock, before the inbox drains.
- Items created on other devices after the snapshot are kept; a restore brings things back, it doesn't delete newer things.
- This closes the follow-up "Restore vs sync state".

## 8. Testing

**Rust:**
- **HLC:** ordering, ticks, receive.
- **Merge:**
  - per unit;
  - map entry delete vs. edit;
  - atomic objects;
  - property tests for commutativity, associativity and idempotence over random edit sequences.
- **Stamping:** moves stamp `/parent_id` and `/sort_key`.
- **Cycles:** a two-device loop resolves to the same root on both devices.
- **Store:**
  - generation race (edit during a push stays dirty);
  - `put_remote` doesn't enqueue;
  - migration 0002 from a populated v1 database.
- **Engine:**
  - locked inbox, then unlock;
  - header-first upload;
  - the two-vault states and both resolutions;
  - account change pauses;
  - flagged after 6 conflicts;
  - purge;
  - trust dedupe;
  - `after_restore` restamp;
  - a listener that re-enters.
- **End to end:** an in-memory fake backend with change tags syncs two or three `HaloCore`s through create, offline edits on both, conflicts, a credential edit, a move cycle, join, and a deleted zone. They converge.

**Swift:**
- unit tests for the `CKRecord` ↔ record mapping and the `SyncController` state for each `SyncStatus`;
- a UI test that Settings → Sync shows "Not available in this build" in ad-hoc runs.

**Manual:** `docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md`, on a Mac and an iPhone:
- turn on sync with real data;
- join;
- offline edits on both devices;
- conflicting edits;
- a credential edit;
- a move cycle;
- iCloud sign-out and sign-in;
- the two-vault choices on a test account.

## 9. Deferred, with reasons

- **Vault key rotation** (`key_id` > 1): there is no UI for it in v1, and a header with an unknown `key_id` pauses sync rather than guessing.
- **Merging two concurrent header changes:** this needs two passphrase changes on two devices at the same time. "The server wins, with a notice" loses nothing secret, because both passphrases unwrap the same key.
- **Clock-skew clamping:** a device whose clock is far ahead wins ties until real time catches up. Apple devices keep network time, so this is noted as a risk.
- **Large payloads as `CKAsset`:** envelopes are well under 1 MB today, and SSH keys are a few KB.
- **The production CloudKit schema:** deploying it is a release step, done with the Beta readiness session before TestFlight. The checklist names the three `Envelope` fields.

## 10. User steps (Apple Developer account)

1. **Developer portal → Identifiers → iCloud Containers:** create `iCloud.com.spencermcguire.halord`. Alternatively, Xcode creates it in step 2.
2. **Xcode → Halo target → Signing & Capabilities**, once for macOS and once for iOS:
   - add **iCloud**, tick **CloudKit**, and select the container;
   - add **Push Notifications**;
   - on iOS, add **Background Modes → Remote notifications**.

   The entitlements files from F2 already contain these keys; this step registers them on the App ID and in the profiles.
3. **The first signed run from Xcode** (⌘R) on the Mac and on the iPhone. After that the agent can build from the shell.
4. **Before TestFlight:** CloudKit Console → **Deploy Schema Changes**, done together with Beta readiness.
