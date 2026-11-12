# Halo Server Recovery and Audit — Design

**Status:** Design approved, 2026-11-11
**Parent spec:** `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. This is slice 5, the last of its build order (§8): recovery admins, the break-glass key, per-vault recovery, user recovery, and the audit log in the web admin.
**Builds on:**
- slice 2 (`2026-11-08-halo-server-core-design.md`, with its §10 change log): per-user key pairs wrapped by the Halo passphrase and Recovery Key, sealed boxes, devices and tokens, the web admin, backups and `halo-server restore`, `test-halo-server`;
- slice 3 (`2026-11-09-halo-server-shared-vaults-design.md`, with its §12 change log): the membership log (`vault-log`), key commitments, pins and fingerprints, departed members, staged rotation, overlays under the derived Personal Key;
- slice 4 (`2026-11-10-halo-server-ldap-design.md`, with its §12 change log): directory users, the sync task, group rules and pending grants fulfilled by a Manager's app.

## 1. Goal and scope

A user who loses their Halo passphrase **and** Recovery Key gets their vaults back without anyone breaking end-to-end encryption for vaults that opted out. The server has one **recovery key**, held only in the Halo apps of **Recovery admins** and on a printed **break-glass code**. Each vault is **recoverable by admins** (on by default) or not. The user asks for recovery in the app with a new key pair; a Recovery admin approves it. Recoverable vaults come back at once through an escrowed copy of their keys; the others come back when one of their Managers confirms. Slice 3's missing "legitimate change of a user's key pair" is a new signed log entry, `recover`.

The server keeps a **hash-chained audit log** of sign-ins, devices, admin actions, membership and role changes, rotations, recovery and directory sync, written in the same transaction as each change, copied to stdout as JSON lines, retained for a year by default, verifiable and exportable. The web admin shows all of it; the app shows each vault's signed history and the user's own account activity.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Escrow | Per vault, **on by default**; a Manager can turn it off. The vault key and CAK are sealed to the server's recovery key and re-sealed at every rotation |
| Recovery key | One per server: a 256-bit seed (the **break-glass code**) from which an X25519 and an Ed25519 key derive. Generated in a Recovery admin's app; the server and web admin never see the seed |
| Who recovers | A **Recovery admin** flag on a user (admin or not, must have a key pair). A new holder gets the seed only when an existing holder's app confirms |
| How recovery fits the log | A limited **recovery signer**: `recovery_on` / `recovery_off` (Manager-signed) and `recover` (replace an existing member's keys, same role and scope), which a Manager, or the recovery key while recovery is on, may sign. Nothing else |
| After a `recover` | `rotation_due`: the old (lost, perhaps stolen) key opens nothing new. Turning recovery off also rotates |
| Starting a recovery | The user asks in the app after signing in, with a new key pair; a Recovery admin approves in their app, signing a `key_reset` statement. An admin can also **Reset keys** from the web admin (lost or stolen device) |
| Vaults with recovery off | Re-added only after one of their Managers confirms a prompt in the app; never automatically |
| Existing vaults | A Manager's app turns recovery on at its next open, once the server has a recovery key, unless the vault ever had `recovery_off`; a one-time notice offers **Turn off** |
| Audit storage | `audit_log` table, SHA-256 hash chain, each event in the same transaction as its change |
| Audit outside copy | Every event also written to stdout as one JSON line with its hash |
| Retention | 365 days by default, 30 days to Forever; pruning leaves a checkpoint event |
| In the app | Members ▸ History from the verified membership log (every member); Account Activity from the server (each user, own events) |
| API | Major version 4; slice 4 apps pause with "Update Halo" |

### 1.2 Out of scope

Device approval without a passphrase, OIDC, SAML (still "later" in the parent spec). Splitting the recovery key between several holders (threshold schemes). Two-person approval of a recovery. Syslog or other built-in log forwarding. Logging ordinary sync traffic. Recovering saved sign-ins (overlays) or vaults with recovery off whose only Manager lost their keys (§5.7). Detecting a forked log across devices (as slice 3).

## 2. Components

| Crate | Change |
|---|---|
| `core-vault` | The recovery seed and its two keys, break-glass code display and parse, sealing purposes `"recovery-seed"`, `"recovery-vault-key"`, `"recovery-cak"`, the `successor` and `key_reset` statements (§3.4), recovery key fingerprints (same function as user fingerprints) |
| `vault-log` | Kinds `recovery_on`, `recovery_off`, `recover`; the recovery signer; replay rules (§4) |
| `server` | Migration v7; recovery key, holders, requests, escrow, pending recovers; the audit log, its stdout copy, verification, pruning, export; API major 4; web admin pages; `halo-server audit verify`; `test-halo-server` seeds |
| `server-api` | The new request and response types; `API_VERSION` 4.0 |
| `sync-http`, `ffi` | Recovery admin flows, the lost-keys request, escrow at `recovery_on` and rotation, `recover` fulfilment, pin moves, History, Account Activity |
| App | Recovery screens, History, Account Activity, Set New Passphrase…, New Recovery Key…, the re-add prompt |

## 3. The server's recovery key

### 3.1 Keys and the break-glass code

- **Seed:** 32 random bytes. X25519 secret = HKDF-SHA256(ikm = seed, info = `"halo recovery x25519 v1"`); Ed25519 signing seed = HKDF-SHA256(ikm = seed, info = `"halo recovery ed25519 v1"`).
- **Break-glass code:** the seed in the Recovery Key's alphabet and grouping, with a 16-bit checksum (twice the Recovery Key's length). Parsing is as forgiving as the Recovery Key's (case, spaces, dashes).
- **Fingerprint:** the user fingerprint function (slice 3 §4.4) over the two public keys; 6 groups of 5 digits and a QR code `halo-recovery-fp:<hex>`.

### 3.2 Holders

- **Recovery admin** is a flag an admin sets on a user in the web admin. The user needs a key pair. It is independent of the admin flag; the LDAP admin group never sets it.
- The server stores, per holder, the seed sealed to that holder's X25519 key (purpose `"recovery-seed"`, ids = recovery fingerprint ‖ holder user id), or nothing while the holder is **waiting**.
- **Setup:** while the server has no recovery key, a Recovery admin's app shows **Set Up Recovery**. It generates the seed, shows the break-glass code once ("Print it or write it down. It's the only copy outside Halo."), asks for it to be typed back, then `PUT /recovery/key` with the public keys and its own sealed seed. A second setup racing it gets 409 `recovery_exists` and the app fetches the existing key.
- **New holder:** flagging another user makes them waiting. Each confirmed holder's app lists them: "*admin* made *bob* a Recovery admin. Share the recovery key with *bob*?", with bob's fingerprint and pin state (a pin mismatch stops it). **Share** seals the seed to bob's pinned key. Confirmation is required because a lying server could flag a user of its own.
- **Removing a holder** (unflagging, deleting the user, or the holder's own key reset §5.3) deletes their sealed seed. Their device may have cached it, so the web admin then shows "Consider replacing the recovery key". Removing the last confirmed holder warns "Only the break-glass code will remain".
- **Break-glass:** Settings ▸ Servers ▸ *server* ▸ Recovery ▸ **Use Break-Glass Code** in any user's app. The app derives the keys, checks them against the server's public keys, and acts as a holder until it locks; nothing is stored. From there, **Make Me a Holder** shares the seed to the user's own key, after an admin has flagged them.

### 3.3 Pins

- Each device pins the recovery public keys per server account the first time it sees them: from `GET /recovery/key`, or from a verified `recovery_on` entry.
- Members accept whatever key a Manager-signed `recovery_on` names; that Manager vouches for it. Managers' apps are where the key is checked before being written into a log (§3.4).

### 3.4 Statements

Fixed binary encodings, signed by the recovery Ed25519 key:

| Statement | Signed bytes |
|---|---|
| `successor` | `"halo recovery successor v1"` ‖ old X25519 ‖ old Ed25519 ‖ new X25519 ‖ new Ed25519 ‖ time (u64 BE) |
| `key_reset` | `"halo key reset v1"` ‖ request id ‖ user id ‖ old X25519 ‖ old Ed25519 ‖ new X25519 ‖ new Ed25519 ‖ time |

### 3.5 Replacing the recovery key

- **Replace Recovery Key** (any holder's app, or a break-glass session): generates a new seed and code (typed back), signs a `successor` with the old key, and in one `POST /recovery/successor` uploads the new public keys, the statement, its own sealed seed, and the seed sealed to every other confirmed holder (they were already trusted). Old sealed seeds are deleted.
- `GET /recovery/key` returns the current key and the chain of `successor` statements back to the first key.
- A Manager's app whose pin reaches the new key through valid `successor` statements moves its pin silently, and at the vault's next open signs `recovery_on` with the new key and a new escrow.
- A new key with no valid successor chain from the pin (old seed and code both lost, or a lying server) never moves a pin silently. Managers see "The server's recovery key changed", with the new fingerprint and **Trust New Key**. Until then that vault stays on its old key.
- The web admin's Recovery page lists "*n* vaults still use the previous recovery key; they move when a Manager opens them". Their escrow opens only with the old code until then.

## 4. Membership log changes and escrow

### 4.1 Entries

| Kind | Number | Body | Signed by |
|---|---|---|---|
| `recovery_on` | 10 | recovery X25519, recovery Ed25519 | a Manager |
| `recovery_off` | 11 | — | a Manager |
| `recover` | 12 | user id, new X25519, new Ed25519 | a Manager, or the recovery signer |

The **recovery signer** is the all-zero signer id. Its signature verifies against the Ed25519 key of the latest `recovery_on`. User ids are never all-zero; the server refuses one.

### 4.2 Replay rules

In addition to slices 3 and 4:
1. `recovery_on` and `recovery_off` are signed by a Manager in the state before them. `recovery_on` while recovery is on must name a different key (a replacement). `recovery_off` needs recovery on.
2. The recovery signer may sign only `recover`, and only while recovery is on.
3. `recover` names a current member, with keys different from the member's current keys. Its signer is not the subject. The member's role, scope, and rule-managed state are unchanged; CK commitments still hold, because the CKs themselves don't change.
4. After `recover`, the member's keys in the state are the new ones: later entries they sign verify against them.

The replayed state adds `recovery: Option<(X25519, Ed25519)>` and `recovery_ever_set` (whether the log ever held `recovery_on` or `recovery_off`).

### 4.3 Pins and `recover`

A verified `recover` is the one legitimate key change. A device that verifies it moves its pin for that user to the new keys, clears Verified, and shows "Keys reset *date*" on the user. Outside any shared vault (search results, holder lists), a `key_reset` statement signed by the device's pinned recovery key, served by `GET /users/{id}/key-reset`, moves the pin the same way. Without one, the user is "Key changed" as in slice 3, with the label "Keys reset *date*" when the server reports one.

### 4.4 Escrow

- Per vault while recovery is on: the VK sealed to the recovery X25519 key (purpose `"recovery-vault-key"`, ids `vault_id`) and the CAK (purpose `"recovery-cak"`, ids `vault_id`), at the vault's current `key_id` and `cak_key_id`, plus the recovery fingerprint.
- It is sent with `recovery_on` in `POST /vaults/{v}/log` (`{ entry, escrow }`), refused without it (409 `escrow_required`).
- **Rotation commits** must carry a fresh escrow at the new `key_id` while recovery is on (409 `escrow_required` otherwise). The Manager's app seals it to the key the log names.
- `recovery_off` deletes it and sets `rotation_due`, so keys a holder might have cached open nothing new.
- A holder's app opens the escrow and checks both keys against the log's commitments before using them. A mismatch refuses: "This vault's recovery copy doesn't match its signed member list".
- Legacy vaults with the derived CAK (`cak_key_id` 1) escrow it like any other.

### 4.5 Turning recovery on

- **New vaults:** right after `POST /vaults` (which carries only the genesis), the app posts `recovery_on` and the escrow through `POST /vaults/{v}/log`, when the server has a recovery key whose pin the app holds or just made. This is best effort: if it fails, or there is no such key, the vault starts without recovery and a Manager's next open turns it on (below).
- **Existing vaults, and vaults created before the server had a key:** when a Manager's app opens the vault, the server has a recovery key, and the replayed log has `recovery_ever_set` false, the app appends `recovery_on` with the escrow and shows a one-time notice: "*vault* is now recoverable by admins" with **Turn off**. A vault that ever had `recovery_off` is never turned on automatically.
- **Switching:** Members ▸ Recovery for Managers. Every member sees "Recoverable by admins" or "Not recoverable".

## 5. User recovery

### 5.1 Smaller losses (self-service)

| Lost | Fix |
|---|---|
| Passphrase, has the Recovery Key | "Use Recovery Key instead" (exists), then the app requires a new Halo passphrase (`POST /me/keypair/passphrase`) |
| Passphrase, has a device Face ID / Touch ID still unlocks | Server Account ▸ **Set New Passphrase…** after a biometric prompt; the unlocked key pair is rewrapped |
| Recovery Key, has the passphrase or an unlocked device | Server Account ▸ **New Recovery Key…**: rewraps the key pair under a new Recovery Key (`POST /me/keypair/recovery`), shown once and typed back |

### 5.2 Lost both: the request

1. The user signs in on any device (password and TOTP; a directory user's password is reset in the directory, a local user's by re-issuing their invite). A directory-disabled account can't sign in, so it can't ask.
2. At the passphrase screen: **I lost my passphrase and Recovery Key…**. The app explains: vaults recoverable by admins come back after approval; other shared vaults come back when a Manager re-adds you; saved sign-ins, and vaults with recovery off where nobody else is a Manager, are lost.
3. The user types their username to confirm, sets a new Halo passphrase and confirms a new Recovery Key (the existing screens). The app generates a new key pair and sends `POST /me/recovery-request` with the public keys and both wraps.
4. One open request per user (409 `request_pending`). The old key pair stays live: **Cancel** (`DELETE /me/recovery-request`) if the passphrase turns up. A request expires after **7 days**.
5. The waiting screen shows "Waiting for a Recovery admin" and, after approval, each vault as it comes back or "Waiting for a Manager of *vault*".

### 5.3 Approval

- Holders' apps (and break-glass sessions) list open requests, with a badge and the `recovery_requests` stream event: user, created, device and IP, the new fingerprint, and the user's vaults as "*n* recoverable, *m* need a Manager". The sheet says to check with the person in person or by phone and compare the fingerprint on their screen.
- **Approve** signs `key_reset` (§3.4) and sends `POST /recovery/requests/{id}/approve { statement }`. The server checks the signature against the current recovery key and the request's keys, then in one transaction:
  - replaces `user_keys` with the request's keys and wraps;
  - revokes every device of the user except the one that made the request (stream `signed_out: revoked`), and ends their web admin sessions;
  - deletes their overlay records (they were under the lost key);
  - removes their holder copy if they were a Recovery admin (they are waiting again);
  - stores the statement for `GET /users/{id}/key-reset`;
  - creates a **pending recover** `(vault_id, user_id)` for every vault whose log has them as a member.
- **Deny** (`POST /recovery/requests/{id}/deny`, holders and web admins) ends it; the user's app shows "Your recovery request was denied. Contact your administrator."
- **No recovery key on the server:** a web admin approves in the web admin (no statement). Every vault then needs a Manager (§5.5).

### 5.4 Recoverable vaults

Right after approving, the holder's app works through the pending recovers of recoverable vaults (`GET /recovery/pending`); any holder's app picks up what is left at its next unlock. Per vault:
1. fetch the log, the escrow and (for a Selected member) the credential records named by the member's scope, all served to holders only while that pending recover exists;
2. verify the log from genesis, check that `recovery_on` names this recovery key, open the escrow and check commitments;
3. check the user's current server keys equal the approved `key_reset`'s new keys;
4. seal the VK, and the CAK (scope All) or each selected CK (opened from its credential record through the CAK) to the new key;
5. sign `recover` as the recovery signer and `POST /recovery/vaults/{v}/recover { entry, grant }`.

The server checks the entry like any append (§7.2) and sets `rotation_due`.

### 5.5 Vaults with recovery off

The pending recover is shown to that vault's Managers (`pending_recovers` stream event; `GET /vaults/{v}/pending-recovers`). Their app asks: "*bob* lost their keys and an admin approved a reset. Re-add them with the same access?", with the new fingerprint, and lists it in Members as "Waiting for you: *bob* (keys reset)". **Re-add** seals the keys and signs `recover`; **Not now** keeps it pending; **Remove Instead** signs a `remove` (rotation as usual). Nothing happens without a Manager's confirmation. Recoverable vaults are left to holders and don't prompt Managers.

### 5.6 Admin-started reset

**Reset keys…** on the web admin's user page (typed username) is for a lost or stolen device:
- the stored wraps are cleared (`user_keys.reset_at` set), so the old key pair can no longer be fetched and unwrapped;
- every device and admin session of the user is ended;
- the next sign-in goes straight into §5.2 (the sign-in response's `keys_reset: true`); `PUT /me/keypair` stays refused, so a new key pair only ever arrives through an approved request.

### 5.7 Edges and known limits

- A rotation follows every `recover`. If the recovered user is a vault's only Manager, their own app rotates at its next open.
- Overlays (saved sign-ins) are lost; they were under a key derived from the lost X25519 secret.
- A vault with recovery off whose only Manager lost their keys can't be re-granted or rotated. Its other members keep using it. The web admin flags it "No Manager can manage this vault".
- Whoever holds a user's password and TOTP can ask for a recovery; the Recovery admin's check with the person is the safeguard.
- A Recovery admin, or anyone with the break-glass code, can read every recoverable vault. That is what escrow means; members see the badge.
- Directory users recover exactly like local users. Only the password side differs.

## 6. Audit log

### 6.1 Storage (migration v7)

`audit_log (seq INTEGER PRIMARY KEY, time, actor_kind, actor_id, actor_name, ip, device_id, event, target_kind, target_id, target_name, vault_id, details, prev_hash, hash)`, indexed on `time`, `actor_id`, `target_id`, `vault_id` and `event`.

- `actor_kind`: `user` (API), `admin` (web admin), `directory`, `system` (background tasks), `cli`, `recovery` (a holder acting through the recovery key; `actor_id` is the holder).
- `details` is a JSON object with sorted keys. It never holds secrets, tokens, passwords, TOTP codes, wrapped keys or credential ids; scopes are summarised as counts.
- Names are stored as they were at the time.
- `hash` = SHA-256(`"halo audit v1"` ‖ `prev_hash` ‖ a length-prefixed encoding of every other column). The first event's `prev_hash` is 32 zero bytes.
- An event is written in the **same transaction** as the change it records, after the change's own checks, so neither exists without the other. Refusals (a failed sign-in, a denied request) are written in their own transaction.

### 6.2 Events

| Area | Events |
|---|---|
| Sign-in and devices | `signin.ok`, `signin.failed` (reason: `password`, `totp`, `locked`, `disabled`, `unknown_user`, `directory`), `signin.throttled` (one summary per throttle key per hour with a count), `totp.enrolled`, `signout`, `device.revoked` (by whom), `device.idle_expired`, `refresh.reuse` (device revoked), `password.changed`, `passphrase.changed`, `recovery_key.changed` (the user's own Recovery Key), `keypair.created` |
| Web admin | `admin.signin.ok`, `admin.signin.failed`, `user.created`, `user.invite_issued`, `user.disabled`, `user.enabled`, `user.deleted`, `user.admin_granted`, `user.admin_revoked`, `user.totp_reset`, `user.devices_signed_out`, `user.keys_reset`, `user.recovery_admin_granted`, `user.recovery_admin_revoked`, `settings.changed` (key, old → new; the LDAP bind password only as `"changed"`), `ldap.tested`, `ldap.sync_requested`, `ldap.brake_applied`, `ldap.brake_kept`, `member.removed_by_admin`, `rule.deleted_by_admin`, `vault.deleted_by_admin`, `backup.requested`, `audit.exported`, `audit.verified` |
| Vaults | `vault.created`, `vault.deleted`; one event per appended log entry: `member.added`, `member.changed`, `member.removed`, `member.left`, `rule.added`, `rule.removed`, `recovery.enabled`, `recovery.disabled`, `member.recovered`; `rotation.started`, `rotation.committed`, `rotation.abandoned` |
| Directory | `user.provisioned`, `user.disabled_by_directory`, `user.enabled_by_directory`, `user.gone_from_directory`, `user.admin_from_directory`, `user.admin_lost_directory`, `ldap.sync` (counts and outcome), `ldap.sync_paused`, `pending_grant.created`, `pending_grant.fulfilled` |
| Recovery | `recovery.key_created`, `recovery.key_replaced`, `recovery.holder_waiting`, `recovery.holder_confirmed`, `recovery.holder_removed`, `recovery.request_created`, `recovery.request_cancelled`, `recovery.request_expired`, `recovery.request_approved`, `recovery.request_denied` |
| Server | `server.started` (version), `server.migrated` (from, to), `server.restored` (written into the restored database by `halo-server restore`), `server.reset_admin`, `backup.made`, `audit.pruned` |

Not recorded: record reads and writes, token refreshes that succeed, stream connections, `/changes` pages, health checks.

### 6.3 Outside copy

After each audit transaction commits, the server writes every new event to stdout as one line, `{"halo_audit": { …all columns, hashes in hex… }}`, regardless of the log filter. A crash between commit and write can lose a line; verification of the table is unaffected.

### 6.4 Verification

**Verify chain** (web admin) and `halo-server audit verify` (CLI, server running or not) recompute every hash from the lowest remaining `seq` and report either "*n* events, chain intact" or the first `seq` whose hash or `prev_hash` doesn't match. A restore rolls the table back with the database; the `server.restored` event and the stdout copy show the gap.

### 6.5 Retention and pruning

- Server settings ▸ Audit ▸ **Keep events for**: 365 days by default; 30 days to Forever (`audit_retention_days`, 0 = Forever).
- The nightly backup job, after the backup, deletes events older than that, in batches, and appends `audit.pruned { through_seq, through_hash, count }`. The lowest remaining event's `prev_hash` equals `through_hash`, so verification starts there.

### 6.6 Export

The Audit page's current filters, as **Download CSV** or **Download JSON Lines**, streamed (no size cap), every column included. Each export is an `audit.exported` event with its filters.

## 7. Server

### 7.1 Storage (migration v7)

- `audit_log` (§6.1).
- `recovery_keys (id, public_x25519, public_ed25519, successor_statement, created_by, created_at, replaced_at)`: the current key has `replaced_at` null.
- `recovery_holders (user_id PRIMARY KEY, sealed_seed, key_id, flagged_by, flagged_at, confirmed_by, confirmed_at)`: `sealed_seed` null while waiting.
- `recovery_requests (id, user_id, public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, device_id, ip, created_at, expires_at, state, decided_by, decided_at, statement)`: `state` is `open`, `approved`, `denied`, `cancelled` or `expired`; one open per user.
- `vault_escrow (vault_id PRIMARY KEY, key_id, cak_key_id, recovery_key_id, sealed_vk, sealed_cak, updated_at)`.
- `pending_recovers (vault_id, user_id, request_id, created_at, PRIMARY KEY (vault_id, user_id))`.
- `user_keys` adds `reset_at` and `key_reset_statement`. `vaults` adds `recovery` (`never`, `on`, `off`, mirrored from the log).
- `server_settings` adds `audit_retention_days`.

### 7.2 Server checks

- The server replays the new kinds like the others.
- A `recover` append is accepted only when a pending recover exists for that user and vault and the entry's keys equal the user's current `user_keys`. It then deletes the pending recover, replaces the grant, and sets `rotation_due`.
- A recovery-signed `recover` comes only through `/recovery/vaults/{v}/recover` from a holder; a Manager-signed one through `POST /vaults/{v}/log`.
- `recovery_on` needs the escrow, at the vault's current `key_id` and the current recovery key (or, during a replacement, either).
- A rotation commit needs a fresh escrow while recovery is on.
- Pending recovers are deleted when the user leaves the vault or is removed.

### 7.3 API (`/api/v1`, `Halo-Api` major 4)

| Method and path | Who | Purpose |
|---|---|---|
| `GET /recovery/key` | any user | Current public keys, fingerprint, and the `successor` chain; 404 `recovery_not_set_up` |
| `PUT /recovery/key` | flagged holder | First key: `{ public_x25519, public_ed25519, sealed_seed }`; 409 `recovery_exists` |
| `POST /recovery/successor` | holder | `{ public_x25519, public_ed25519, statement, sealed_seeds: [{ user_id, sealed }] }` |
| `GET /recovery/holders` | holder | Holders with state and public keys; waiting ones to confirm |
| `PUT /recovery/holders/{user}` | holder | `{ sealed_seed }`: share the seed with a waiting holder |
| `GET /recovery/seed` | holder | The caller's own sealed seed |
| `POST /me/recovery-request` | user | `{ public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery }` |
| `GET /me/recovery-request` | user | State and, after approval, per vault: recovered, waiting for a Manager |
| `DELETE /me/recovery-request` | user | Cancel |
| `GET /recovery/requests` | holder | Open requests with the user's vault counts |
| `POST /recovery/requests/{id}/approve` | holder | `{ statement }` |
| `POST /recovery/requests/{id}/deny` | holder | — |
| `GET /recovery/pending` | holder | Pending recovers in recoverable vaults: vault id, user, role and scope summary |
| `GET /recovery/vaults/{v}/material?user=` | holder | Log, escrow, and the credential records the user's Selected scope names, only while that pending recover exists |
| `POST /recovery/vaults/{v}/recover` | holder | `{ entry, grant }` |
| `GET /vaults/{v}/pending-recovers` | Manager | Users waiting for a Manager in this vault, with new keys and approval info |
| `POST /vaults/{v}/log` | Manager | Also `recovery_on` (`{ entry, escrow }`), `recovery_off`, and Manager-signed `recover` (`{ entry, grant }`) |
| `PUT /vaults/{v}/escrow` | Manager | Re-seal after a recovery key replacement, with a matching `recovery_on` entry |
| `POST /vaults/{v}/rotations/{r}/commit` | Manager | Adds `escrow` (required while recovery is on) |
| `GET /users/{id}/key-reset` | any user | The latest `key_reset` statement for that user, or 404 |
| `POST /me/keypair/recovery` | user | `{ wrapped_by_recovery }`: a new Recovery Key wrap |
| `GET /me/activity?before=` | user | Own audit events (actor or target), last 90 days, 50 per page: time, event, device name, IP, a short description |
| `POST /auth/signin`, `/auth/refresh` | — | Responses add `keys_reset`, `recovery_admin`, `recovery_request` (state or null) |
| `GET /stream` | — | Adds `{ "recovery_requests": n }` and `{ "recovery_holders": n }` to holders, `{ "pending_recovers": v }` to Managers, `{ "recovery_request": state }` to the requester |

"Holder" means a confirmed Recovery admin. A break-glass session proves holding by signing a server challenge (`POST /recovery/challenge` → nonce; the signature goes in a `Halo-Recovery-Proof` header) and can then use the holder endpoints for that access token.

### 7.4 Web admin

- **Audit** (`/admin/audit`): newest first, 100 per page; filters for time range, event, user (actor or target), vault; a row expands to its details. **Verify chain** and **Download CSV / JSON Lines**. User and vault pages link to **Activity** (Audit filtered to them).
- **Server settings ▸ Recovery:**
  - whether the server has a recovery key, its fingerprint, creator and date;
  - holders (confirmed, waiting for a holder to share);
  - "Consider replacing the recovery key" after a holder is removed;
  - vaults still on a previous key.
  - Without a key: "A Recovery admin sets this up in the Halo app".
- **Server settings ▸ Audit:** Keep events for.
- **Users:**
  - badges "Recovery admin", "Recovery admin (waiting)", "Recovery requested", "Keys reset";
  - **Make / Remove Recovery admin** (needs a key pair; an admin may make themselves one, but a new holder only receives the seed from an existing holder or through first-key setup);
  - **Reset keys…** with a typed username;
  - open requests with **Deny**, and **Approve** only while the server has no recovery key.
- **Vaults:** a "Recoverable" column (On, Off, Not set); "No Manager can manage this vault" when every Manager is departed, keys-reset or gone and recovery is off.

## 8. Client

### 8.1 `sync-http` and `ffi`

- **`ServerAccount`:**
  - `recoveryState()` (no key, holder, waiting holder);
  - `setUpRecovery()` → break-glass code;
  - `confirmBreakGlass(code)`;
  - `useBreakGlassCode(code)`;
  - `replaceRecoveryKey()`;
  - `waitingHolders()` / `shareRecoveryKey(user)`;
  - `recoveryRequests()` / `approve(id)` / `deny(id)`;
  - `requestRecovery(passphrase)` → new Recovery Key;
  - `cancelRecoveryRequest()` / `recoveryRequestStatus()`;
  - `setNewPassphrase(passphrase)` (unlocked key pair);
  - `newRecoveryKey()`;
  - `accountActivity(before)`.
- **`VaultMembers`:** `recovery()` (on / off / not set, fingerprint), `setRecovery(on)`, `history()` (verified entries in plain form), `pendingRecovers()` / `readd(user)` / `removeInstead(user)`.
- **Background work on Halo's thread**, debounced like slice 4's fulfilment:
  - holders fulfil recoverable pending recovers;
  - Managers' apps turn recovery on (§4.5);
  - Managers' apps move vaults to a successor key;
  - every rotation adds the escrow.
- **Listener methods:** `recoveryRequestsChanged`, `recoveryHoldersChanged`, `pendingRecoversChanged`, `recoveryRequestChanged`, `recoveryTurnedOn(vault)`, `recoveryKeyChanged(vault)`.
- **Checks** before any signature: the recovery key equals the pin or follows it by successors; escrow commitments; the `key_reset` statement against the pin; the user's server keys against the approved keys. A failure is refused and reported, never signed.

### 8.2 App

- **Key pair screen:** "I lost my passphrase and Recovery Key…" leads to the explanation, typed username, new passphrase and Recovery Key, then the waiting screen (Cancel; per-vault progress).
- **Server Account:** Set New Passphrase… and New Recovery Key…; Account Activity.
- **Settings ▸ Servers ▸ *server* ▸ Recovery** (holders and break-glass sessions; badge count): Set Up Recovery, Holders to Confirm, Requests (fingerprint check, Approve with progress through recoverable vaults, Deny), Replace Recovery Key…, Use Break-Glass Code… (offered to everyone).
- **Members ▸ Recovery:** the state, the recovery fingerprint, the switch for Managers (turning off explains the rotation), the one-time "now recoverable" notice with Turn off, and the "recovery key changed" confirmation for Managers.
- **Members ▸ History:** every verified entry, newest first: "*ada* added *bob* as Editor (3 credentials)", "*ada* removed *cy*", "Keys rotated", "*ada* added the group rule *halo-ops*", "Admin recovery gave *bob* new keys", "*cy* turned recovery off". Times are as the signer claimed them.
- **Re-add prompt** for Managers (§5.5), and "Waiting for you: *bob* (keys reset)" in Members.

## 9. Errors

In addition to slices 2–4:

| Situation | Behavior |
|---|---|
| `recovery_not_set_up` | Recovery screens offer Set Up Recovery (holders) or say none is set up |
| `recovery_exists` on setup | Another holder finished first; the app fetches the key and its own copy waits for sharing |
| `request_pending` | The waiting screen for the existing request |
| Request expired or denied | The user's app explains and offers to ask again |
| `escrow_required` | The app adds the escrow and retries |
| Escrow commitment mismatch | Refused: "This vault's recovery copy doesn't match its signed member list"; reported, the pending recover stays |
| Recovery key without a successor chain | Managers: "The server's recovery key changed", Trust New Key; nothing moves until then |
| `key_reset` signature invalid | Pin not moved; "Key changed" as in slice 3 |
| Break-glass code wrong | "That code doesn't match this server's recovery key" |
| `keys_reset` at sign-in | Straight to the request flow |
| `PUT /me/keypair` after a reset | 409; only an approved request sets keys |
| Audit chain broken | Verify chain shows the first bad `seq`; the server keeps running |

## 10. Testing

| Area | Tests |
|---|---|
| `core-vault` | Seed → key derivation is fixed (test vectors); break-glass display and parse round trip and checksum; statement signing and refusal on any changed byte; sealing purposes don't cross |
| `vault-log` | Round trips of the new kinds; refused: the recovery signer outside `recover` or while off, `recover` of a non-member or with unchanged keys or by its subject, `recovery_off` while off, `recovery_on` with the same key; a member's later entries verify under their new keys |
| `server` | Every endpoint in §7.3 and its refusals; the approval transaction; `recover` acceptance rules; escrow on `recovery_on` and rotation; pending recovers created, served and cleared; admin Reset keys; one audit event per row of §6.2's table with the actor; the chain, verify, pruning checkpoint, export, `server.restored`; migration v7 of a slice 4 database |
| `sync-http` end to end | A sole-Manager vault recovered through escrow, then rotated by the recovered user; a recovery-off vault re-added by a second Manager after the prompt; the old key opens nothing after rotation; Selected scopes recovered; auto-on of an existing vault and Turn off; a successor key moved into vaults; break-glass approval |
| Malicious server | Swapped escrow, forged `key_reset`, a recovery key without successor, a `recover` naming keys other than the approved ones, recovery material for a vault without a pending recover: each refused |
| Web admin | Snapshots of Audit, Recovery and the user page badges; CSRF on every form; Approve only without a key; Reset keys' typed confirmation |
| `test-halo-server` | `cy` (who has a key pair) is a confirmed Recovery admin; the server starts with a recovery key from a fixed test seed, whose break-glass code the test helpers know |
| App UI tests | `bea` requests recovery, `cy` approves in their app (a second launch, as in slice 3's two-device tests), `bea` sees the vault again; Members ▸ History lists the `recover`; Account Activity shows the sign-in |
| Manual | §12 |

## 11. Plans

| Plan | Covers | Needs |
|---|---|---|
| **R1: keys and log** | `core-vault` recovery seed, code, statements, purposes; `vault-log` kinds and replay | — |
| **R2: server** | Migration v7, audit log (chain, events across the existing code, stdout, verify, prune, export, CLI), recovery endpoints and checks, web admin pages, `test-halo-server` | R1 |
| **R3: client** | `sync-http` and `ffi`: holder flows, requests, escrow, fulfilment, prompts, pins, History, Account Activity, malicious-server tests | R1 (end-to-end tests need R2) |
| **R4: app** | Recovery screens, lost-keys flow, Members ▸ Recovery and History, Account Activity, Server Account additions, UI tests | R3 |

R2 and R3 can run in parallel.

## 12. Manual checklist

Run once before release, on a real server, a Mac and an iPhone:

- **Set up and break-glass:** make yourself Recovery admin in the web admin; Set Up Recovery on the Mac; print the code. On the iPhone as another user, Use Break-Glass Code with the printed code: the Recovery screens open; a mistyped code is refused.
- **A full recovery:** as a second user on the iPhone, with one recoverable vault they own alone and one recovery-off vault shared by the Mac's user as Manager, choose "I lost my passphrase and Recovery Key…". On the Mac, approve after comparing fingerprints: the recoverable vault returns on the iPhone within a minute; the Mac then prompts to re-add the user to the other vault, and after Re-add it returns too. Both vaults rotate; the iPhone's History shows "Admin recovery gave *user* new keys".
- **Audit:** the web admin's Audit page shows each step with the right actors; Verify chain passes; `docker logs` shows the same events as JSON lines; download the CSV.
- **Stolen device:** Reset keys on a user from the web admin: their devices sign out at once and the next sign-in goes to the request flow.

## 13. Changes made while planning and building R1–R4

Plan R1 (keys and log):

- **The seed's sealing ids are the holder's user id only,** not the recovery fingerprint as well; the client checks that an unsealed seed derives the server's recovery public keys, so a seed served for another key is refused.
- **The break-glass code is 11 groups of 5 (55 characters),** in the Recovery Key's alphabet with its checksum.
- **The `successor` and `key_reset` statements live in `vault-log`,** beside the entries whose keys they move, not in `core-vault`.
- **`follow_successors` returns the pin unchanged, without checking the chain, when the pin is already the chain's last key;** otherwise it starts at the link whose old key is the pin, ignores earlier links, and checks every later link's continuity and signature (an empty chain or an unknown pin is `BadSuccession`).
- **New log errors:** `BadSuccession` (a broken successor chain), `RecoveryNotOn`, `RecoveryKeyUnchanged`, `KeysUnchanged` and `ReservedId`.
- **The nil user id is refused in the log itself:** an `add` of it, or a genesis naming it as creator, fails replay with `ReservedId`, so it can only ever mean the recovery signer.
- **`recover` may give a member keys equal to another member's or to the recovery key;** its signer could choose any keys it controls anyway, so replay only requires keys different from the member's own.

Plan R2 (server):

- **The audit tailer writes stdout from its own thread,** so slow stdout never stalls the runtime; `server.migrated` is written in the same transaction as the last migration step and echoed to stdout.
- **The chain is anchored at its lowest row:** `seq` 1 with a zero `prev_hash`, or else the newest `audit.pruned` checkpoint's `through_seq` and `through_hash`; a deleted prefix therefore fails verification.
- **Prune writes its `audit.pruned` checkpoint in the first batch's transaction,** so a crash cannot leave an unrecorded gap.
- **The throttle summary is capped** at 1000 keys plus an overflow bucket, each key truncated to 64 characters.
- **Sign-in failure reasons:** `locked` is never written (throttled refusals are summarised as `signin.throttled`, and the attempt that trips a lock is `totp`), and `not_admin` is added for a valid non-admin's web admin sign-in.
- **`recovery.break_glass_used` is a new event** written when a break-glass proof succeeds (actor, ip, device).
- **A break-glass proof is bound to the access token** (stored in `recovery_proofs`, no `Halo-Recovery-Proof` header) and signs the challenge message, so a proof cannot be reused on another session.
- **`RequestExpired` maps to 404,** as there is no 410 arm in `http_status`.
- **An admin may make themselves a Recovery admin,** since single-admin servers need it; the guard is that a new holder gets the seed only from an existing holder or first-key setup.
- **A holder cannot approve their own request** (403), so every recovery that needs a holder involves two people.
- **Reset keys denies the user's open requests,** and approval is refused when the request's device is revoked or the user is disabled (views show "Device signed out").
- **Departed members** (removed admins or directory users) get no pending recover, because they have lost access and the rotation removes them.
- **An unsigned (admin-approved) recovery goes to the vault's Managers** even in recoverable vaults, and is left out of `/recovery/pending`.
- **A `recover` grant needs credential keys only for live credentials,** so a Selected scope naming deleted credentials is still recoverable by a holder.
- **Escrow is refused (400) when it comes with other entries,** and `PUT` escrow is applied through `Appender::Reseal`.
- **`GET /users/{id}/key-reset` returns `{"statement": blob}`** (the `ApproveRequest` shape), which R3 reads.
- **An admin's device revoke targets the owner** (device in `device_id` and details), so it reaches the owner's Account Activity.
- **Account Activity shows the IP only for the caller's own actions,** not for admins' actions on them.
- **The CSV export guards against formula injection** by prefixing cells that start with `=`, `+`, `-` or `@`.
- **Known limit:** the chain is unkeyed, so database write access can recompute it, and removing the newest rows is visible only against the stdout copy.
- **`halo-server` depends on `sha2`, `ed25519-dalek` and `rand`** (already in the lock; `ThirdPartyNotices.txt` is unchanged), and `test-halo-server` seeds `cy` as a confirmed Recovery admin holding a recovery key made from the seed `[0x5a; 32]`.
- **Reset keys clears both wraps** (passphrase and recovery) of the user's key pair and keeps the public keys, so existing grants to them stay addressable.
- **`PUT /vaults/{v}/escrow` is an alias of `/log`** that accepts a `recovery_on` only while recovery is already on, applied through `Appender::Reseal`.
- **`recovery_on` accepts any key the server has had in its chain,** so a Manager whose pin is behind the current key can still write.
- **Keep paused became a CSRF-protected POST form** on the web admin.
- **A directory add writes `user.created` with source `directory`.**
- **`test-halo-server` depends on `halo-vault-log`** (for `PublicKeys`; already in the lock).

Plan R3 (client):

- **A device whose recovery pin differs from the server's key refuses every use of the seed,** break-glass included, until `trust_new_recovery_key`, because the pin is the device's anchor.
- **`request_recovery` returns only the Recovery Key code;** the private bytes reach Swift once, in `RecoveryRequestInfo.private_key`, after this device adopted the keys.
- **The app must call `recovery_request_status` on `recovery_request_changed(Approved)` and again on `status_changed` when the key pair just unlocked,** or it can miss `private_key`.
- **A refused vault in a background holder pass is reported through `recovery_regrant_refused(vault_id, message)`,** a new listener method (§8.1 "refused and reported"), so the listener has eight new required methods.
- **Vaults are not auto-attached after an approval;** the app attaches a vault by `entry_id` when it shows Recovered, which keeps attaching in one place.
- **Resume checks the Keychain keys against the server in the background,** so offline unlock keeps working, and keys the server no longer holds are forgotten when the check fails.
- **`trust_new_recovery_key(fingerprint)` is bound to the fingerprint the Manager compared** and refuses when the server's key no longer matches it, the same race as approval.
- **A vault's recovery key never moves backwards:** an automatic move follows only a signed successor chain from the logged key, and ends at the end of that chain; otherwise a Manager confirms.
- **Replacement seals go only to holders already pinned as Match on this device;** new or changed holders wait for an explicit Share (§3.5 "already trusted").
- **Approval is bound to the keys `recovery_requests` showed,** and `readd` is bound to the keys `pending_recovers` showed on that `VaultMembers`, so the app calls them in that order.
- **An approve can return "The request was approved, but..."** when a vault was refused after the approval stood; that is not a failed approval.
- **`open_grant` accepts a recover-built grant lacking credential keys for Selected ids whose credential no longer exists,** while live ids stay exact, matching what the server allows; otherwise recovered members stay locked out until a rotation.
- **Members whose log keys differ from the device's pin are not sealable:** rotation and change refuse with "Re-add or remove <name> first", because the device holds signed proof the keys were replaced.
- **A not-yet-re-added reset member blocks every rotation of the vault,** a removal's included, until a Manager re-adds or removes them; sealing to replaced keys is worse than waiting.
- **`reset_from` keys are accepted only for entries up to the device's last verified checkpoint;** later entries by the reset Manager are refused (§4.3 "Key changed") until re-added.
- **`KeyTrust` gains `KeysReset(at)`** and `ErrorKind` gains `RecoveryNotSetUp`, `NotRecoveryAdmin`, `RecoveryRequestPending`, `KeysReset`, `RecoveryKeyChanged`, `EscrowMismatch` and `BreakGlassMismatch`; `RecoveryStatus` has `key_changed` and `ServerAccountInfo` has `recovery_admin`, `keys_reset` and `recovery_request`.
- **`trust_new_recovery_key` can move to a mid-chain key the Manager vouched for by fingerprint,** by design, and the pin may move ahead of a refused vault.
- **Known limit:** the first sight of a recovery key pins it on a non-Manager device before verification finishes (and an off vault counts as consistent), so such a device may keep a stale pin, with spurious warnings and refused `key_reset` pin moves; a Manager's open repairs it.
- **Known limit:** a Manager-signed `recover` in any vault moves the user's pin account-wide (§4.1 and §4.3 allow it).
- **Known limit:** the server may omit `key_reset`, so `readd` then relies on the fingerprint comparison alone.

Plan R4 (app):

- **Entry points:** "I lost my passphrase and Recovery Key…" sits on the sign-in key pair step, Server Account holds Recovery, Account Activity, New Recovery Key and Set New Passphrase, and Members holds the vault's Recovery, "Waiting for you" and History.
- **The requester's waiting screen shows the new key's fingerprint,** so the admin can compare it (§5.3); this added `fingerprint` to the FFI's `RecoveryRequestInfo`, taken from the pending keys while open and from the account's keys once approved.
- **The waiting screen polls every 30 seconds** while the request is open or approved, plus Check Again, because a later re-grant raises no per-vault event.
- **A failed Keychain save of the recovered private key sends the user to unlock with the new passphrase,** since the key cannot be fetched from Rust again and unlocking returns and saves it.
- **Recovered vaults not on this device are not attached automatically;** after approval the existing vault picker lists them for the user to add, and vaults already on the device open by `entry_id`.
- **A request that is open or approved at sign-in goes straight to the waiting screen,** from the fresh `ServerAccountInfo.recovery_request`.
- **Vault notices cover all eight listener methods:** `recovery_regrant_refused` shows as a vault notice, or in Server Account's Recovery section when the vault is not on this device.
- **Trust New Key asks first** (in the notice and in Members), shows the fingerprint, and passes exactly the fingerprint shown.
- **Turning recovery off asks first** ("Admins won't be able to recover this vault. Keys will rotate."), and a refusal that names a member to re-add shows Rust's text and reloads "Waiting for you" instead of a generic message.
- **A "The request was approved, but…" error is shown as a warning,** not a failure, and approve and deny act only on the request ids in the list the admin is looking at.
- **Set New Passphrase proceeds without a biometric prompt when no Keychain item exists,** as the key pair is already unlocked in memory.
- **History is ordered by `seq`** (newest first), not by the signer-claimed time.
- **The recovery UI test needs a freshly started `test-halo-server`** and restores bea's passphrase at its end so `SharedVaultFlowTests` can still unlock her.

Final review:

- **Vault creation turns recovery on in a second request:** `POST /vaults` carries only the genesis; the app then posts `recovery_on` and the escrow through `POST /vaults/{v}/log`, best effort (`crates/ffi/src/server_recovery_vault.rs`, `on_at_creation`), so a failure leaves the vault without recovery until a Manager's open turns it on (§4.5).
- **Holders re-grant a member in a vault only when the latest `key_reset` resets the keys that vault's log holds:** its `old` must equal the user's keys in the replayed log. After two recoveries (A to B, then B to C), a vault not re-granted in between still logs A, so its pending recover goes to the vault's Managers: `GET /vaults/{v}/pending-recovers` lists it without a `key_reset` (the latest statement resets other keys, so the Manager relies on the fingerprint comparison, as after a web admin's approval), `GET /recovery/pending` and the material leave it out, the request shows it as waiting for a Manager, and the stream tells its Managers. Before this, holders refused it forever and Managers never saw it.
- **`halo-server audit verify` opens the database read-only:** it runs no migration and leaves a restore marker for the server to record; it refuses a database older than v7 ("run the server once to upgrade the database first") or newer than the build supports.
- **Expiring requests takes a write lock only when one is due:** a read finds whether any open request is past its time first, so polling `GET /me/recovery-request` doesn't serialise on writes.
- **Known limit:** a lying server can fabricate a recovery key on a device that has no recovery pin yet (first sight from `GET /recovery/key`, typically before admins set one up), and later forge `key_reset` statements with it, turning a blocking "Key changed" into a non-blocking "Keys reset" for users this device sees outside vaults (search, holder lists, group-grant fulfilment). The extra harm is bounded, because slice 4 already trusts the server for group membership and for first-sight keys.
- **Known limit (parked first-sight recovery pin cases):** `pin_recovery_key_first` pins before verification succeeds; a vault with recovery off is treated as consistent with any key; and other `server_key` callers pin on first sight on a device with no pin. A Manager's open repairs a stale pin through `PinTo`.
