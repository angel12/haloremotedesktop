# Halo Server Shared Vaults — Design

**Status:** Design approved, 2026-11-09
**Parent spec:** `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. This is slice 3 of its build order (§8): sharing server vaults with other users, roles and credential scopes, signed grants, key pinning, rotation on removal and "Save for me".
**Builds on:**
- slice 2 (`2026-11-08-halo-server-core-design.md`, including its §10 change log): per-user key pairs (X25519 + Ed25519) wrapped by the Halo passphrase and Recovery Key, sealed boxes, self-grants, sync over HTTP with WebSocket pokes, the web admin, `test-halo-server`;
- slice 1 (`2026-11-07-halo-multiple-vaults-design.md`): per-credential keys (CK) wrapped under a Credentials-All Key (CAK) that is still **derived from the vault key** (`cak_key_id` 1), framed inside a credential row's envelope.

## 1. Goal and scope

A Manager of a server vault shares it with other users of the same server, as **Viewer**, **Editor** or **Manager**, with credential scope **All**, **Selected** or **None**. Every membership change is a signed entry in a per-vault **membership log**, so a member's app trusts a vault key only when a chain of Manager signatures back to the vault's creator vouches for it. Removing a member or narrowing a scope cuts off access at once and **rotates every key** in the background. Members without a credential store their own sign-in with **"Save for me"**.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Key trust | Trust on first use: each device pins a user's public keys when it first sees them. Fingerprints (6 groups of 5 digits, plus QR) can be compared and marked Verified, which is optional. A changed pinned key is a blocking warning |
| Grant authority | A per-vault, hash-chained **membership log**. Each entry is signed by a member who was a Manager just before it, from the creator's `genesis` onwards. Grants (sealed keys) stay as server rows, bound to the log by key commitments |
| Editors | Edit everything within their scope; only scope All creates or deletes shared credentials |
| Managers | Always scope All |
| Removal and narrowing | Server cuts off at once; a Manager's app then does a **full rotation** (new vault key, new CAK, new CKs for everything the departed access could read), staged on the server and committed atomically |
| Web admin | Views members and removes them; adding, role and scope changes happen in the app |
| Save for me | In this slice: per-user Personal Key, owner-only `overlay` records |
| Finding users | Searchable user list on the server (users with a key pair) |
| API | Major version 2; slice 2 apps pause with "Update Halo" |

### 1.2 Out of scope

LDAP, group rules and pending grants (slice 4). Recovery admins, the break-glass key, user recovery, the audit log, and any legitimate change of a user's key pair (slice 5). Detecting a forked log across devices (gossip between members). Folder- or entry-level sharing. Hiding passwords from members who can connect (parent §1.3).

## 2. Roles and enforcement

| | Viewer | Editor | Manager |
|---|---|---|---|
| Connect; read folders and computers | ✓ | ✓ | ✓ |
| Credentials readable | Their scope | Their scope | All (always) |
| Create, edit, delete folders and computers | — | ✓ | ✓ |
| Create or delete shared credentials | — | Scope All only | ✓ |
| Edit a credential they hold | — | ✓ | ✓ |
| Create a trust record (`known_host`, `pinned_cert`, `insecure_ack`) | ✓ | ✓ | ✓ |
| Replace or delete a trust record | — | ✓ | ✓ |
| `vault_settings` (name), `vault_header` | — | — | ✓ |
| Members, roles, scopes | — | — | ✓ |
| Own `overlay` records | ✓ | ✓ | ✓ |
| Leave the vault | ✓ | ✓ | ✓, unless the last Manager |

- **Managers are always scope All:** they hold every CK, so they can seal any credential to a Selected member and rotate. A `change` that makes someone a Manager also sets scope All.
- **Viewers create trust records** so a first SSH or TLS connection can pin; replacing a pin affects everyone and needs Editor.
- **The server enforces this table** from the record's `rtype` and `id` (both already visible) and the caller's grant:
  - reads: `credential` records go to scope All, or to a Selected member whose list holds the id; `overlay` records go only to their owner; everything else goes to every member;
  - writes: refused per record with `forbidden` (the existing result) when the table forbids them. "Create" means the id has no live record on the server. A credential an Editor with scope Selected writes must be one of theirs; deleting a credential needs scope All.
- **The crypto is the real boundary:** a member without the CAK or a CK cannot decrypt the credential even if served.

## 3. Keys

### 3.1 Key set of a server vault

| Key | Encrypts | Reaches members as |
|---|---|---|
| Vault Key (VK), `key_id` n | Every record envelope except overlays (existing) | `wrapped_vk`: sealed, purpose `"vault-key"`, ids `vault_id ‖ user_id` (unchanged) |
| CAK, `cak_key_id` m | Each credential's CK, inside the credential row (slice 1 framing, unchanged) | `wrapped_cak`: sealed, purpose `"cak"`, ids `vault_id ‖ user_id`; only scope All |
| CK, one per credential | That credential's inner envelope (unchanged) | `wrapped_cks[]`: sealed, purpose `"credential-key"`, ids `vault_id ‖ user_id ‖ credential_id`; only scope Selected, only the chosen ids |
| Personal Key (PK), per user per vault | That user's `overlay` records | Never sent: each device derives it, HKDF-SHA256(ikm = the user's X25519 secret, salt = `vault_id`, info = `"halo personal key v1"` ‖ `user_id`). The server neither stores nor supplies it, so it can't substitute one |

- **The CAK of a shared server vault is random** and lives only in grants. It is never sealed under the VK (a None member holds the VK). New server vaults and Move to Server start with a random CAK (`cak_key_id` 2). Migrated slice 2 vaults keep the derived CAK until §6.3.
- **`key_id` and `cak_key_id` go up by one per rotation.** The vault's current `key_id` is server state (§5.1). iCloud and Local vaults are unchanged.
- **Sealing uses the existing format** (`SEALED_VERSION` 1). The commitments (§3.2) bind each key to a `key_id`, so `key_id` is not in the associated data.

### 3.2 Key commitments

`commit(key, vault_id, context) = HKDF-SHA256(ikm = key, salt = vault_id, info = "halo key commit v1" ‖ context)`, 32 bytes. The context is:
- `"vk" ‖ key_id (u32 BE)` for the VK;
- `"cak" ‖ cak_key_id` for the CAK;
- `"ck" ‖ credential_id` for a CK.

The log (§4) carries commitments. A member's app opens each sealed key in its grant and accepts it only if its commitment matches the log's. A mismatch refuses the vault: "This vault's keys don't match its signed member list". This replaces slice 2's trust-on-first-use of the server's grant: a server can no longer hand a device a vault key of its own choosing.

## 4. Membership log

### 4.1 The `vault-log` crate

A new crate with the entry codec, signing and replay, shared by `server` and the client (`core-vault`/`ffi`). It depends on `ed25519-dalek`, `sha2` and `uuid`, with no store or network code.

### 4.2 Entries

A fixed binary encoding: version byte, then length-prefixed fields in a fixed order (no JSON), so the signed bytes are unambiguous.

Common fields: `vault_id`, `seq` (u64, genesis is 0), `prev_hash` (SHA-256 of the previous entry's full bytes; 32 zero bytes for genesis), `time` (unix seconds, informational), `signer` (user id), `kind`, body, and `signature` (Ed25519 over `"halo vault log v1" ‖` every byte before it).

| Kind | Body |
|---|---|
| `genesis` | creator id, creator X25519 and Ed25519 public keys, `key_id`, VK commitment, `cak_key_id`, CAK commitment |
| `add` | user id, user's X25519 and Ed25519 public keys, role, scope (`all`, `none` or the selected credential ids), the CK commitment of each selected id |
| `change` | user id, new role, new scope, CK commitments for a Selected scope |
| `remove` | user id |
| `rotate` | new `key_id`, VK commitment, new `cak_key_id`, CAK commitment, and for each Selected member their CK commitments |

The largest entry is a `rotate` with many Selected members. Entries are limited to 1 MiB.

### 4.3 Replay rules

An app (and the server) replays from `genesis`:
1. `genesis` is signed by its creator's Ed25519 key, which is in its body. The creator becomes a Manager with scope All.
2. Each later entry has the next `seq` and the previous entry's hash as `prev_hash`.
3. The signer is a Manager in the state just before the entry, and the signature verifies against that member's key from the log. The exception is a `remove` whose user is its signer (leaving).
4. `add` names a user who is not a member; `change` and `remove` name a member. A Manager's scope is All.
5. The state after each entry has at least one Manager.
6. A `rotate` lists CK commitments for exactly the Selected members' chosen ids.

The resulting state holds the members, roles, scopes, public keys, `key_id`, `cak_key_id` and commitments. Any failure rejects the whole log.

### 4.4 Pins, fingerprints and verification

- Each device pins `(user_id → X25519, Ed25519)` per server account the first time it sees a user, whether in a log or in a `GET /users` result. Pins live in the account's local data, not in any vault.
- **Fingerprint** = SHA-256(X25519 ‖ Ed25519). It is shown as 6 groups of 5 decimal digits (each group is a big-endian 40-bit chunk of the hash modulo 100000, using the first 30 bytes), and as a QR code holding `halo-fp:<user_id>:<hex>`.
- **Verified** is a local mark set after comparing fingerprints in person or by scanning the QR.
- **A pin mismatch** (a log, member list or search answer carrying different keys for a pinned user) is a blocking warning: "*bob*'s key changed". The app neither seals keys to that user nor accepts a log in which they sign a later entry. The fix is to remove them (rotation) and add them again after checking with them. No legitimate key change exists in this slice.

### 4.5 Rollback and forks

Each device stores the `seq` and hash of the newest verified entry per vault. A log that ends before that `seq`, or has a different hash at it, makes the vault read-only with "This server's member list for *vault* doesn't match what this device saw before" until the server's log matches again.

### 4.6 On the server

The server replays the log too, as defence in depth, and keeps `grants` in step with it. Every append must name the current head as `prev_hash`; otherwise the server answers 409 `log_conflict`. The app then refetches, re-verifies, and reapplies the change if it still makes sense, or tells the Manager.

## 5. Server

### 5.1 Storage (migration v3)

- `vaults` adds `key_id INTEGER NOT NULL DEFAULT 1`, `log_head_seq`, `log_head_hash` (null until a genesis), and `rotation_due INTEGER` (when set, a removal or narrowing awaits rotation).
- `grants` adds `key_id`, `wrapped_cak` (nullable) and `admin_removed_at` (nullable). `role` and `scope` mirror the log.
- New `grant_cks (vault_id, user_id, credential_id, sealed_ck, PRIMARY KEY (vault_id, user_id, credential_id))`.
- New `vault_log (vault_id, seq, bytes, signer, kind, created_at, PRIMARY KEY (vault_id, seq))`.
- New `rotations (id, vault_id UNIQUE, by_user, new_key_id, base_seq, started_at)` and `staged_records (rotation_id, id, rtype, schema, envelope, deleted, staged_from_seq)`.
- `records` adds `owner_id` (non-null exactly for `overlay` records) and `key_id`.
- Existing rows: grants become `role = manager`, `scope = all`, `key_id = 1`; logs are empty (§6).

### 5.2 API changes (`/api/v1`, `Halo-Api` major 2)

| Method and path | Purpose |
|---|---|
| `GET /users?q=` | Users with a key pair who aren't disabled, whose username starts with `q` (case-insensitive), at most 50: `{ id, username, public_x25519, public_ed25519 }` |
| `GET /vaults` | As before; each grant adds `key_id`, `cak_key_id`, `wrapped_cak`, `wrapped_cks: [{ credential_id, sealed }]`, `log_head: { seq, hash }`, `rotation_due` |
| `POST /vaults` | `{ id, genesis, wrapped_vk, wrapped_cak }`; the genesis must be signed by the caller and commit to `key_id` 1 and `cak_key_id` 2 |
| `GET /vaults/{v}/log?after=` | Entries after `seq` (all when absent), as opaque bytes, oldest first |
| `GET /vaults/{v}/members` | Display data for any member: `{ user_id, username, role, scope, admin_removed, added_at }` and the vault's `rotation_due` |
| `POST /vaults/{v}/log` | `{ entry, grant? }` for `genesis` (§6.2), `add`, `change` or `remove`. `add`/`change` include the subject's new sealed keys. The log append and the grant update happen in one transaction. A `remove`, or a `change` that narrows, deletes the access and sets `rotation_due` |
| `POST /vaults/{v}/leave` | `{ entry }`: the caller's own signed `remove` |
| `POST /vaults/{v}/rotations` | Manager only. `{ new_key_id, base_seq }` → `{ rotation_id }`. 409 `rotation_open` while another is open; an open rotation is abandoned 1 hour after its last request |
| `PUT /vaults/{v}/rotations/{r}/records` | Staged re-encrypted records `{ id, rtype, schema, from_seq, envelope, deleted }`, at most 200 per request and 16 MiB |
| `POST /vaults/{v}/rotations/{r}/commit` | `{ entries, grants }` (§5.3) |
| `DELETE /vaults/{v}/rotations/{r}` | Abandon |
| `POST /vaults/{v}/records` | Each record adds `key_id`. A record under a `key_id` older than the vault's gets the per-record result `stale_key` (overlays carry `key_id` 0 and are exempt) |
| `GET /stream` | Adds `{ "members_changed": v }` and `{ "rekeyed": v, "key_id": n }`; a removed member gets `{ "vault_gone": v }` |

**Accepted: any signed-in user can search all users.** `GET /users` needs a session but no shared vault, so any account can list the usernames and public keys of the server's enabled users who have a key pair. This is deliberate (decided 2026-12-26): it assumes one server serves one organization, and you can't add someone you can't find. The keys are public by design, and devices pin them on first sight (§4.4). Revisit this if a server should ever host people who mustn't know about each other; the alternative is to search only people who share a vault with the caller, plus exact usernames.

### 5.3 Committing a rotation

One transaction:
1. The log head still equals the rotation's base. `entries` (any `remove`/`change` plus one `rotate`) replay cleanly from it.
2. Every live record (except overlays) has a staged copy with `staged_from_seq` equal to its current `seq`. Otherwise the commit answers 409 `changed_since_stage` with the ids that are missing or newer.
3. Staged records replace the live ones with new `seq`s, and `records.key_id` becomes `new_key_id`.
4. `grants` (and `grant_cks`) are replaced by `grants`: one per remaining member, matching the replayed state.
5. `vaults.key_id` is set, the entries are appended, and `rotation_due` is cleared.

Afterwards the server sends `rekeyed` to every member.

### 5.4 Web admin

- **Vaults:** a "Members" count column. The vault page lists each member's username, role and scope ("All", "None", "3 of 12 credentials"), and their added date. It shows "Key rotation pending since …" when due, and the log's entry count. **Remove** asks for confirmation and sets `admin_removed_at`; the member is cut off at once and `rotation_due` is set. It is refused for the last Manager while other members remain.
- **Users:** the user page lists the user's vaults and roles, and a key fingerprint labelled "For reference. Compare fingerprints in Halo, not here."
- **Deleting a user:** refused while they are the last Manager of a vault that has other members ("Make another member a Manager in Halo first, or delete the vault"). Otherwise, a vault they own alone keeps slice 2's "delete or keep" choice. In vaults with other members, they are removed as if by Remove.

## 6. Client

### 6.1 Flows

- **Add member** (Manager):
  1. search `GET /users`; pin the user's keys, or stop on a pin mismatch;
  2. choose a role and a scope;
  3. seal the VK, plus the CAK (All) or the chosen CKs (Selected);
  4. sign `add` with the commitments and `POST /log`.
  Widening a scope or role is a `change` the same way.
- **Remove or narrow** (Manager): sign `remove` or `change` and `POST /log`. The server cuts off access and sets `rotation_due`; rotation follows. *Narrowing* means the scope now covers fewer credentials (All → Selected or None, fewer Selected ids, Selected → None). A role change alone (for example Editor → Viewer) changes no keys and needs no rotation; the server enforces it at once. A Selected id whose credential is later deleted stays in the scope harmlessly.
- **Leave:** sign own `remove` and `POST /leave`; the local copy goes through the existing "Access removed" flow.
- **Rotation** (any Manager's app that has the vault unlocked and sees `rotation_due`, or that just removed someone):
  1. new VK and CAK; new CKs for every credential the departed or narrowed access could read; other CKs are kept and re-wrapped under the new CAK;
  2. `POST /rotations`; re-encrypt every live record and stage it in batches;
  3. commit with the pending `remove` (signed now, for an admin removal) or `change`, a `rotate`, and fresh grants for everyone left;
  4. on `changed_since_stage`, pull, reseal those ids, stage them and commit again, up to 5 times; otherwise abandon and retry at the next open. On `rotation_open`, wait for the other Manager's rotation.
- **Receiving `rekeyed`** (every member): fetch and verify the log and the grant and check commitments; keep the previous VK in memory until the local outbox is resealed; reset the cursor and pull from 0 (every `seq` is new); a push that gets `stale_key` is resealed under the new key and resent. A device that was offline catches up the same way on its next sync.
- **Save for me:** connecting with no decryptable credential prompts for one, with a **Save for me** switch.
  - The PK is derived from the user's key pair (§3.1), so there is nothing to create or fetch: Save for me works whenever the key pair is unlocked, offline included.
  - Each saved sign-in is an `overlay` record `{ host_id, credential }` under the PK (`key_id` 0 on the wire). The server stores and serves it only for its owner.
  - **Resolution order:** the computer's own or inherited credential if decryptable, then the user's overlay entry, then the prompt.
  - Overlays survive rotation, and the server deletes them on leave or removal, after the "Access removed" notice offered an export.

### 6.2 Migration of slice 2 vaults

- A vault with an empty log is *legacy*. Its owner syncs it as before, but `POST /log` refuses `add` with 409 `log_missing`.
- On the first unlock after the upgrade, the owner's app signs a `genesis` committing to its current VK (`key_id` 1) and to the derived CAK (`cak_key_id` 1), and posts it. The server accepts a genesis only from `vaults.owner_id` and only into an empty log.
- The owner's other devices verify that genesis against the owner's own public key, which they hold.
- New server vaults and Move to Server send a genesis with `POST /vaults`, with a random CAK (`cak_key_id` 2).
- iCloud and Local vaults are untouched. Slice 2 apps see API major 2 and pause with "Update Halo to keep syncing".

### 6.3 Leaving the derived CAK

While a vault's CAK is the derived one (`cak_key_id` 1), anyone with the VK can derive it. Before the vault's first `add` or `change` with scope Selected or None, the Manager's app therefore runs a full rotation (§6.1) with no member removed. The VK, CAK and every CK become new, so old ciphertexts a server might keep are useless to the new member.

### 6.4 Crate changes

- **`core-vault`:** commitments, the `"cak"` and `"credential-key"` sealing helpers, the derived Personal Key, fingerprints.
- **`core-store`:** a repository that reads a credential under a CK opened from a grant (no CAK), the `overlay` record type under the PK, and resealing every record under a new VK and CAK for a rotation. Rows under another `key_id` stay "unreadable, untouched", as today.
- **`sync-http`:** the new endpoints, `stale_key`, `rekeyed` and `members_changed` handling, the staged rotation upload.
- **`ffi`:**
  - a `VaultMembers` object (list, add, change, remove, leave, verify, pin state, rotation state);
  - pins stored per `ServerAccount`;
  - the genesis migration;
  - Save for me;
  - the vault's role and scope for the UI.

## 7. App

- **Members…** in a server vault's header menu, next to Server Account, for every role.
  - **List:** username, role, scope summary ("All credentials", "3 credentials", "No credentials"), and a badge (Verified, New, **Key changed** in red, Removal pending).
  - **Managers:** Add Member…, role and scope editing, and Remove (confirmation says keys will rotate).
  - **Everyone:** Leave Vault… and a **My saved sign-ins** section (list, delete).
- **Add Member:** search field with live results; the person's fingerprint status with **Verify…**; role picker; scope picker. Selected opens a checklist of the vault's credentials by name.
- **Verify…:** your fingerprint and theirs (6×5 digits and QR); on iPhone, scan theirs; **Mark as Verified**.
- **Credential editor (Managers):** a "Shared with" line ("All-access members" plus Selected members holding it) with an editor that posts `change` entries.
- **Role in the UI:**
  - Viewers get a "View only" badge in the vault header, with editing controls disabled.
  - Editors without scope All don't see New Credential in a shared vault; their connect prompt offers Save for me.
- **Joining:** "Vault from *host*…" lists shared vaults as "Shared by *alice*" with the sharer's fingerprint status. Adding one verifies the log, pins keys and opens the vault.
- **Banners:**
  - "Updating keys…" during a rotation;
  - "Key rotation pending" for Managers when it keeps failing;
  - "*bob*'s key changed" (blocking for grants);
  - the log rollback notice (§4.5);
  - the existing "Access removed" flow.

## 8. Errors

In addition to the slice 2 table:

| Situation | Behavior |
|---|---|
| `stale_key` on a push | Refetch log and grant, verify, reseal, resend |
| `log_conflict` on an append | Refetch, re-verify; reapply if still valid, otherwise tell the Manager what changed |
| Pinned key changed | Blocking banner; no sealing to or accepting entries from that user; remove and re-add fixes it |
| Log rollback or fork | Vault read-only with a notice until the server's log matches |
| Commitment mismatch | Vault does not open: "This vault's keys don't match its signed member list" |
| Rotation keeps failing | Retried at next open; Managers see "Key rotation pending"; removed members are already cut off |
| `rotation_open` | Wait; the other Manager's rotation finishes or is abandoned after 1 hour |
| Last Manager removed, demoted or leaving | Refused by app and server |
| `log_missing` when sharing | The owner's app hasn't written the genesis yet; the owner opens the vault once |

## 9. Testing

| Area | Tests |
|---|---|
| `vault-log` | Encoding round trips; property tests rejecting a forged signature, a non-Manager signer, reordered or dropped entries, a broken hash chain, a state with no Manager, a Manager with a narrower scope; rollback and fork detection |
| `core-vault` | Commitment determinism and separation; CAK and CK sealing round trips; wrong purpose or ids fail; the derived PK is the same on every device and differs per vault and user; fingerprint digits |
| `core-store` | Credential readable by CK alone; overlay under PK; reseal for rotation keeps every record readable under the new keys only |
| `server` | Section 2's matrix for reads and writes; `GET /users`; log append rules, `log_conflict`, genesis rules; rotation stage, commit, `changed_since_stage`, `rotation_open`, abandonment; `stale_key`; overlay ownership; admin removal and last-Manager rules; v3 migration of a slice 2 database |
| `sync-http` end to end | Three users (Manager, Editor with Selected, Viewer with None) and an in-process server: share; filtering; Save for me; removal → rotation, after which the removed user's old keys open nothing new; an offline device catching up after a rotation; a push resealed after `stale_key`; the legacy genesis upgrade; §6.3 before the first None grant |
| Malicious server | A test-only server wrapper that swaps a grant's sealed VK, injects an `add`, drops a `remove`, or serves a rolled-back log; the client refuses each |
| Web admin | Snapshot tests of the vault members page and user page; Remove with and without CSRF; last-Manager refusal; user deletion rules |
| `test-halo-server` | Seeds `ada`, `bea` and `cy` with fixed public passwords and the shared TOTP secret (the code port serves all three) |
| App UI tests | `ada` shares a vault with `bea` as Viewer with None; `bea` signs in, sees the vault, can't edit, and uses Save for me when connecting; `ada` removes `bea`, whose vault shows "Access removed" |
| Manual | §11 |

## 10. Plans

| Plan | Covers | Needs |
|---|---|---|
| **P1: log and keys** | `vault-log` crate; `core-vault` commitments, sealing purposes, fingerprints | — |
| **P2: server** | Migration v3, API, enforcement, log handling, staged rotation, web admin pages, `test-halo-server` users | P1 |
| **P3: client** | `core-store` changes, `sync-http`, `ffi` members, pins, rotation, Save for me, genesis migration, malicious-server tests | P1 |
| **P4: app** | Members sheet, Add Member, Verify, credential sharing, View only, banners, UI tests | P3 |

P2 and P3 can run in parallel (P3's end-to-end tests need P2's server before they finish).

## 11. Manual checklist

Run once before release, with a real server, a Mac and an iPhone, and two users who each have a key pair:

- **QR verification:** in a shared vault on the Mac, open Members…, choose Verify… on the other user, and on the iPhone (signed in as that user) open Verify… on the Mac's user. Scan Their Code on the iPhone reads the Mac's code: both sides' digits match what the other shows, the scan shows Verified, and the badge turns Verified on the iPhone. Scan a code shown for a third user: "That code belongs to someone else", nothing is marked. Deny camera access in Settings: the sheet says camera access is off and offers the digits instead. On the Mac, Mark as Verified after reading the digits aloud.
- **A rotation while a member is offline:** put the iPhone (an Editor with scope Selected) in Airplane Mode with an unsent edit to a computer. On the Mac, remove a third member: the banner shows "Updating keys for *vault*…" with progress, then clears. Bring the iPhone back: it verifies the new log, moves to the new keys, sends its edit, and the Mac shows it. The removed member's device shows "Access removed" and offers an export.
- **Save for me offline:** as a Viewer with scope None, connect to a computer, turn on Save for me and connect. Turn on Airplane Mode, relaunch, unlock: My saved sign-ins still lists it, and connecting on a local network uses it without a prompt.
- **A lying server** isn't checked by hand: `crates/ffi/src/server_lying_tests.rs` swaps a grant's sealed VK, injects an `add` signed by a non-Manager or with a forged key, drops a `remove` and replaces public keys against the in-process server, and each is refused; `server_trust_tests.rs` covers rollbacks and forks.

## 12. Changes made while planning and building P1–P4

Decision made after the P3 review:

- **The Personal Key is derived on each device** (§3.1). Earlier drafts had the server store a sealed Personal Key per member, which let a lying server choose a key it knew. Nothing about the Personal Key reaches the server now, and Save for me works offline.

Plan P1 (log and keys):

- **An empty Selected scope changing to None isn't narrowing;** both cover no credentials, so no rotation is due.
- **A signer who isn't a member is `NotAuthorized`,** the same as a member who isn't a Manager.
- **Replay doesn't judge narrowing,** and the log checks commitment ids, not values: the server and the app decide rotations with `Scope::narrowed_by`, and each member's app checks commitment values against the keys it unseals.
- **`Fingerprint::parse_qr` is strict:** exactly what `qr_payload` produces.

Plan P2 (server):

- **A push is never refused whole for a role:** each record answers `ok`, `conflict`, `stale_key` or a new per-record `forbidden`. A conflict on a record the caller can't read answers `forbidden`, so the server copy never leaks.
- **Error codes the spec left open:** `forbidden`, `not_a_member`, `bad_request`, `log_invalid` (also a full log: 10,000 entries or 64 MiB), `log_conflict` with the head as `log_head`, `changed_since_stage` with `ids`, `not_found` for non-members on the rotation endpoints, and 503 `unavailable` for a busy database.
- **Record types:** `vault_settings` and `vault_header` are Manager only, as is changing a live record's type; a tombstone keeps its type, and no row turns into or out of an overlay.
- **`/changes` scans up to 5,000 rows a page;** hidden rows still advance the cursor, so a page may be empty with `more: true`.
- **Rotation:** any Manager may stage, commit or abandon an open rotation, and the commit's entries must be signed by the committer. A commit may combine `change` entries with the `rotate` (how §6.3 moves a legacy vault in one step). Staging accepts only live non-overlay ids, and is capped at max(256 MiB, 2× the vault's live envelope bytes). The one-hour abandonment counts from the last successful request.
- **Departed members** are any log member without a live grant: an admin removal or a deleted user. A rotation commit must remove every one of them.
- **`rotation_due` and `admin_removed_at` are timestamps,** for the web admin's "pending since". The web admin refuses to remove a vault's only member.
- **`test-halo-server`:** `bea` and `cy` have key pairs under `halo-test-passphrase`; `ada` has none. The code port serves a code later than any user's last, so three sign-ins in a row take about a minute.

Plan P3 (client):

- **A rollback or fork refuses the vault** rather than opening it read-only.
- **Role and scope come from the replayed log,** not the grant or `GET /members`.
- **A changed key blocks a vault only if that user signed an entry;** otherwise the member shows Key changed.
- **A legacy vault's genesis is signed only for a key the device can check:** a device attaching a legacy vault for the first time refuses until the owner opens it on a device that has it.
- **Backups of a server vault re-frame credentials under the derived CAK** so the Local copy can read them.
- **§6.3 runs synchronously** before the add or change that needs it; rotations after a removal or narrowing run in the background. Staging batches are 200 records or 8 MiB.
- **Fresh credential keys** go to every credential someone who lost access could read since the last rotate, from the log, so a member added and removed in between counts.
- **A forbidden push** drops the local change (or the record, if the server never had it), re-pulls, and tells the app.
- **`ServerAccountListener` gains four required methods:** `members_changed`, `rotation_progress`, `vault_trust_problem` and `record_forbidden`.

Plan P4 (app):

- **"Shared by"** in "Vault from *host*…" is the signer of the user's newest `add` or `change`, read before the log is verified. It is display data only: it never shows Verified (a pinned sharer's own username is used), only a Key changed warning, and attaching verifies everything. Listing costs two extra requests per shared vault not yet added.
- **Save for me** is offered to members whose scope isn't All, on username-and-password and API-token prompts, and saves only after the connection succeeds. Viewers aren't offered Save to this computer.
- **A scanned code is checked against the person being verified** before it reaches the core.
- **Members… is also in Settings,** because the vault header's menu can't be reached on iPhone.
- **"Key rotation pending"** is read when a Manager opens the vault and on each member change, not polled. `KeyChanged` keeps the core's message, which names the person.
- **Viewers can drag a computer out of a shared vault** (a copy) but not into it; `LibraryStore` refuses every edit in a Viewer vault, not only the controls.
