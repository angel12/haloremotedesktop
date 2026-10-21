# Spike 3: CKSyncEngine driving a passive Rust sync engine through UniFFI

Date: 2026-10-20/21. Spec: §5 (Sync), §10 item 3.
Throwaway code: `spikes/cloudkit/` on branch `claude/spike-cloudkit-6ef4a8` (not merged).

## Verdict: PASS

`CKSyncEngine` (Swift) drives a passive Rust store over UniFFI 0.32.2 with no deadlocks, crashes or lifetime problems. Tested on a Mac and a physical iPhone 17 Pro Max signed in to the same iCloud account:

| Case | Result |
|---|---|
| Round 1: both offline. Mac `name`, `user=mac`; iPhone later `name=""`, `port`, `user=Phone` | Mac pushed first → `serverRecordChanged` → `resolve_conflict` → re-queued. Converged to the newer iPhone value for every field, including the shared field `user`. |
| Round 2: both offline. Mac `name=mac-round2`; iPhone `port=3333` | Same conflict path. Both converged to `name=mac-round2` (from the Mac) and `port=3333` (from the iPhone). The iPhone got the merged record by itself, without "Sync now". |
| Cold start (both devices) | Engine state restored from Rust (`decoded=true`). No refetch storm, no spurious pending changes. A pending zone save made before a quit was sent after relaunch. |

The merge is per-field last-writer-wins on a hybrid logical clock. It behaved exactly as designed. The only "surprise" in round 1 was an accidental empty write, which correctly won because it was newer.

## UniFFI interface shape that worked

**Swift drives, Rust is a passive object. The callback interface is only a notification channel.** `CKSyncEngine` pulls work through its delegate, which is a natural fit for a passive core. Nothing needed Rust to call into Swift to make progress.

```rust
#[derive(uniffi::Object)] struct SyncStore;            // Arc, internal Mutex
impl SyncStore {
  #[uniffi::constructor] fn open(path, node) -> Result<Arc<Self>>;
  fn pending_changes(limit: u32) -> Vec<String>;        // ids only
  fn outgoing(id: String) -> Option<OutgoingRecord>;    // payload, fetched lazily
  fn apply_remote(records: Vec<RemoteRecord>) -> Result<ApplyReport>; // ApplyReport.requeued
  fn push_succeeded(id, version: Vec<u8>, sent_payload: Vec<u8>) -> Result<bool>; // still dirty?
  fn resolve_conflict(id, server: RemoteRecord) -> Result<OutgoingRecord>;
  fn save_engine_state(bytes: Vec<u8>) -> Result<()>;
  fn load_engine_state() -> Option<Vec<u8>>;
  fn reset_sync_state() -> Result<()>;                  // account switch / zone gone
  fn set_listener(Option<Arc<dyn SyncListener>>);
}
#[uniffi::export(with_foreign)]
trait SyncListener: Send + Sync {
  fn outbox_changed(&self, ids: Vec<String>);   // driver adds .saveRecord to engine state
  fn records_changed(&self);                    // UI refresh
}
```

### Changes needed to the §5 interface

1. **Split `pending_changes` into ids plus lazy payloads.** `CKSyncEngine.RecordZoneChangeBatch(pendingChanges:recordProvider:)` asks for each record by id at send time. The batch is built from the engine's own pending list, which the engine persists. Rust's outbox stays the source of truth: on start and on `outbox_changed`, the driver registers the ids with the engine. `outgoing(id)` returns `None` when a record is no longer dirty, and the driver then removes it from the engine's pending list.
2. **`version` must be bytes, not `String`.** It is the CKRecord's archived system fields (`encodeSystemFields`, `NSKeyedArchiver`), about **1.9 KB** per record. Rust stores it opaquely and returns it with every outgoing record, so the save goes out with the right change tag.
3. **`push_succeeded` must know what was sent.** If the user edits while a send is in flight, clearing the outbox entry on success loses that edit. The spike passes the uploaded payload (from `savedRecords[i]["payload"]`) and compares it. Production should use an outbox generation counter or a content hash, and return "still dirty, re-queue".
4. **`apply_remote` must report which records need pushing.** Those are the ones where the merged local copy differs from the server copy (`ApplyReport.requeued`). The same comparison clears the outbox when the merge equals the server copy. In round 1 that dropped a stale Mac save cleanly: the second batch's provider returned `nil` and the change was removed.
5. **`resolve_conflict` should return nothing (or a bool).** Its `OutgoingRecord` result went unused, because the driver simply re-queues the id and the lazy provider reads the merged payload from Rust.
6. **Add `reset_sync_state`.** It forgets versions and the engine state and marks every record dirty. Call it on `accountChange` signOut/switchAccounts, on zone deletion, and on `unknownItem`. (Spec §5 already says never to upload into a different account's zone; production should pause there rather than requeue.)

## Threading and async notes

- **UniFFI 0.32.2 Swift output is Swift 6–friendly.** Objects are generated as `open class SyncStore: …, @unchecked Sendable`, and the callback protocol as `protocol SyncListener: AnyObject, Sendable`. The harness builds with `SWIFT_VERSION 6` and `SWIFT_STRICT_CONCURRENCY=complete` with **zero warnings**. The only fix was marking the closures stored in the listener `@Sendable`.
- **Make the driver an `actor` conforming to `CKSyncEngineDelegate`.** Both delegate requirements are `async`, so actor isolation fits without workarounds. Engine events arrive on several CKSyncEngine threads (several thread ids were seen in the logs) and the actor serializes them.
- **Call Rust synchronously from inside the actor.** The calls are sub-millisecond, and blocking the actor's executor for that long is fine. Production SQLite writes should stay short too. If they ever aren't, export `async` Rust functions rather than hop threads by hand.
- **The `recordProvider` closure is `@Sendable` and may run off the actor.** It captures the `SyncStore` directly, which is safe because the store is internally locked.
- **The Rust→Swift callback runs synchronously on the calling thread.** Rule: **Rust must release its lock before calling a listener.** The spike's listener calls straight back into `store.records()` (re-entrant), which would self-deadlock with a held `std::sync::Mutex`. With the lock released, nothing deadlocked.
- **Swift listeners must only hop, never block.** They use `Task { await driver.enqueue(ids) }` and `Task { @MainActor … }`; never `DispatchQueue.main.sync`, which deadlocks when the Rust call came from the main thread. Hop ordering is not guaranteed, which is fine because `enqueue` is idempotent.
- **Don't call `engine.sendChanges()` or `fetchChanges()` from inside delegate callbacks.** Let `automaticallySync` do it after `state.add(...)`. The spike re-queues inside `handleEvent` and never awaits the engine there.
- **`sendChanges()` throws `CKError.partialFailure` even when the conflict was handled.** The same failure is also delivered through `sentRecordZoneChanges`. Treat errors from manual sync calls as informational; the events are the source of truth.
- **Lifetimes were a non-issue.** `SyncStore` is an `Arc` held by both the app model and the actor. The listener holds `@Sendable` closures capturing the store and driver, which forms a retain cycle that is harmless for an app-lifetime object. Production should capture weakly or clear the listener on teardown.

## CloudKit gotchas

- **`CKContainer.default()` is `iCloud.<bundle id>`, not the container in the entitlements.** With a different container ID, every operation fails with a misleading `CKError.notAuthenticated (9) "Could not determine iCloud account status"`, while `accountStatus()` on the right container reports `.available`. Always use `CKContainer(identifier:)` and keep the ID in Info.plist or build settings.
- **The engine's automatic fetches swallow that failure.** You get `willFetchChanges`/`didFetchChanges` with no error event. Check `accountStatus()` at startup and surface it.
- **Zone creation:** on first run (no saved state), add `pendingDatabaseChanges: [.saveZone(Vault)]`. The pending zone save is part of the state serialization, so it survived a quit and was sent together with the first record. Also handle `zoneNotFound` on a record save (re-add the zone save and re-queue) and zone deletion in `fetchedDatabaseChanges` (reset, then recreate).
- **Change tokens are invisible.** They live inside `CKSyncEngine.State.Serialization` (`Codable`). JSON-encoded it was about **2.9–5.3 KB**: a JSON wrapper around a base64 keyed-archiver plist. It also holds the pending change list. Save it on every `stateUpdate` event; there were roughly 5–10 per sync cycle, so the write must be cheap.
- **`accountChange(.signIn)` fires on the first launch** that reaches the account, even when restoring saved state. Don't treat it as an account switch.
- **Record size:** the CKRecord limit is 1 MB (assets excluded), and system fields add about 2 KB per record locally. Envelopes as `payload: Bytes` are fine. Anything large (icons, key files) would need `CKAsset`.
- **Development vs production schema:** in Development the `Envelope` record type and `payload: Bytes` were created on the first save (just-in-time schema). Production never does this. Before any TestFlight or App Store build, every field (`payload`, `rtype`, `schema`) must exist in Development, then go through CloudKit Console → *Deploy Schema Changes…*. `CKSyncEngine` doesn't query, so no extra indexes are needed. Development and production data are separate; debug builds use Development (`aps-environment = development`).
- **Push-driven fetch works with no app code.** The `aps-environment` entitlement plus iOS's `remote-notification` background mode were enough for the engine to register itself; the iPhone picked up the Mac's merge on its own.

## Entitlements and setup the user had to do

- **Paid team `Z4JCFHY88D`**, taken from the Apple Development certificate. `HALO_TEAM_ID` in `~/.config/halo-spikes/.env` is **empty** and should be filled in. The container `iCloud.com.example.halo.spike` already existed on the team. Bundle ID: `com.example.halo.spike.syncharness`.
- **Entitlements:**
  - `com.apple.developer.icloud-container-identifiers` = [container]
  - `com.apple.developer.icloud-services` = [CloudKit]
  - `aps-environment` (iOS) or `com.apple.developer.aps-environment` (macOS) = development
  - iOS `UIBackgroundModes` = [remote-notification]
- **First iOS signing must happen in Xcode.** From the agent's shell, `xcodebuild -allowProvisioningUpdates` fails with "No Accounts" because it can't use the Xcode account. The user had to:
  1. Confirm their Apple ID under Xcode → Settings → Accounts.
  2. Open the project and set Team on the iOS target.
  3. Check the iCloud container under Signing & Capabilities.
  4. Run once with ⌘R.

  After that the agent could build and install from the shell. The Mac app signed from the shell using the profile Xcode had created.
- **Both devices signed in to the same Apple Account**, with iCloud enabled.
- **The spike's Mac app ran unsandboxed** so the agent could read its logs and drive it through a command file. CloudKit doesn't require the sandbox; the real app keeps it.

## Test-method notes

- **The Mac's "offline" was simulated:** the app launched with the CloudKit engine not started (`HALO_OFFLINE`), because turning off the Mac's Wi-Fi would cut off the agent. The iPhone used real Airplane Mode. Rust's outbox and the persisted engine state behave the same either way.
- **`HALO_SEND_FIRST` forced a push before fetch** on reconnect, so the `serverRecordChanged` path definitely ran. Without it the engine usually fetches first, and the conflict resolves through `apply_remote` instead. Both paths converge.
- **The wireless `devicectl --console` stream drops** when the iPhone enters Airplane Mode. The app keeps running; use a cable or read the in-app log.

## Recommendation

- **`core-sync`:** keep it passive and synchronous. Adopt the six interface changes above:
  - ids plus `outgoing(id)` instead of payloads in `pending_changes`;
  - `version: Vec<u8>` (and `RemoteRecord.version` as bytes; the future HTTP server can put any opaque token there);
  - generation-checked `push_succeeded`;
  - `requeued` in `ApplyReport`;
  - `resolve_conflict` without a return value;
  - `reset_sync_state`.

  Keep `save_engine_state` and `load_engine_state` as opaque blobs in SQLite, written on every `stateUpdate`. Store the outbox in SQLite with a per-record generation counter. Add the ">5 conflict retries → flag" counter from §5 in Rust, keyed by record id; the driver only re-queues.
- **CloudKit driver (Swift):** an `actor` implementing `CKSyncEngineDelegate`. It maps `CKRecord` to and from `RemoteRecord`/`OutgoingRecord`, does nothing else, and calls Rust synchronously.
  - Container from config, never `CKContainer.default()`.
  - `accountStatus()` checked at start and on `accountChange`.
  - Zone bootstrap through `pendingDatabaseChanges`.
  - Handle `serverRecordChanged`, `zoneNotFound` and `unknownItem`.
  - Never await the engine inside delegate callbacks.
- **One UniFFI callback interface** (`SyncListener`) is enough for "outbox changed" and "data changed". Document the rule that Rust never holds a lock while calling it, and enforce it with a test that re-enters from the callback.
- **No blockers for the planned design.** The only spec text to change is `version: String` → bytes and the `pending_changes` shape.
