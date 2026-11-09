# Halo Server Core — Design

**Status:** Design approved, 2026-11-08
**Parent spec:** `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. This is slice 2 of its build order (§8): the server core, a single owner per vault, sign-in and sync from the app, and moving the iCloud vault to a server.
**Builds on:**
- slice 1 (`2026-11-07-halo-multiple-vaults-design.md`): the `VaultRegistry`, one `HaloCore` per vault folder, the derived CAK and per-credential keys, the shared Keychain unlock;
- the iCloud sync milestone (`2026-11-01-halo-icloud-sync-design.md`): the passive sync engine in `crates/ffi/src/sync.rs` (`pending_changes`, `outgoing`, `apply_remote`, `push_succeeded`, `resolve_conflict`, `record_gone`, engine state), field-level HLC merge.

## 1. Goal and scope

`docker run halo-server` comes up behind Nginx Proxy Manager and prints a setup link. The web admin manages local users (with TOTP for everyone), devices and session settings. The app signs in to the server, creates server vaults, syncs them between Mac and iPhone over HTTP with WebSocket pokes, and can move the iCloud vault onto the server.

Every server vault has exactly one member, its owner, in this slice. The user key pair and Halo passphrase arrive now, so that slice 3 only adds grants to other users and no vault changes format.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Unlocking server vaults | Per-user key pair (X25519 wrap + Ed25519 sign), private half wrapped by the Halo passphrase and by a Recovery Key and stored on the server. Each server vault's VK is wrapped to its owner's public key in a self-grant |
| Image | x86-64 only (`linux/amd64`), pushed by CI to Gitea's registry: `ghcr.io/angel12/halo-server` |
| Reverse proxy | Nginx Proxy Manager; a setup guide ships in `docs/` |
| TOTP | Required for every local account, admins included |
| New users | One-time invite link (7 days); the user sets their own password and TOTP in a browser |
| Tokens | Opaque random tokens, stored hashed; no JWTs |
| Server SQL | rusqlite with a small connection pool, used through `spawn_blocking` |
| Offline | Server vaults keep a full local copy, like iCloud vaults |
| Accounts | One account per server in the app; the key pair and Halo passphrase are per server |
| WebSocket | One socket per server for all of a user's vaults (`/api/v1/stream`), replacing the parent spec's per-vault `/vaults/{v}/stream` |
| Moving from iCloud | Same vault id and VK; the registry entry switches backend in place; a "moved" marker tells other devices |

### 1.2 Out of scope

Grants to other users, roles other than the owner's, credential scopes, signed grants, key pinning (slice 3). LDAP and group rules (slice 4). Recovery admins and the audit log (slice 5). OIDC, SAML, device approval, Postgres, multi-arch images, built-in ACME.

## 2. Components

### 2.1 New crates

| Crate | Job |
|---|---|
| `server-api` | Request and response types shared by server and `sync-http`; `API_VERSION` (`major.minor`). serde only, no logic |
| `server-auth` | `IdentitySource` trait with one implementation, `Local`: argon2id password hashes, TOTP (RFC 6238, SHA-1, 6 digits, 30 s, ±1 step), invite tokens, sign-in throttling |
| `server` (binary `halo-server`) | axum app: `/api/v1`, `/admin`, SQLite storage and migrations, token issuing, the WebSocket hub, nightly backups, CLI subcommands |
| `sync-http` | Client side, linked into `ffi`: reqwest (rustls) + tokio-tungstenite. Drives the existing sync engine for server vaults; no Swift networking for server vaults |

### 2.2 Existing crates

- **`core-vault`:** `UserKeyPair { x25519, ed25519 }`; wrapping the private halves under a passphrase KEK (argon2id, existing bounds) and under a Recovery Key (existing format); `seal_to(public, purpose, ids, key)` / `open_sealed(...)`: X25519 ephemeral sealed box, HKDF-SHA256, XChaCha20-Poly1305, with the purpose and ids as associated data. The Ed25519 key is generated and stored now but signs nothing until slice 3.
- **`ffi`:** a `Server { url, account_id }` vault kind in `vaults.json`; a `ServerAccount` object (sign-in, invite links, key pair setup and unlock, password and passphrase change, device sign-out); "Move to Server" and "moved" handling on the iCloud vault.
- **`session`, `core-store`, `core-sync`, `core-model`:** unchanged, except a `moved_to` field in `VaultSettings` (§5.4).

## 3. Server

### 3.1 Running it

- Image `ghcr.io/angel12/halo-server:{latest,<version>}`, `linux/amd64`, built from a multi-stage Dockerfile (Rust builder, `debian:bookworm-slim` runtime, non-root user, `HEALTHCHECK` on `GET /healthz`).
- `/data` volume: `halo.db`, `config.toml`, `backups/`. A missing `config.toml` is written with defaults on first start.
- Port 8080, plain HTTP. Built-in TLS (rustls, `tls_cert` / `tls_key` in config) is optional.
- `config.toml`: `public_url` (required for invite and setup links), `listen`, `trusted_proxies` (CIDRs whose `X-Forwarded-For` / `X-Real-IP` is believed; default the Docker bridge range `172.16.0.0/12`), `backup_keep` (7), `backup_hour` (03, local time), TLS paths.
- CLI: `halo-server serve` (default), `halo-server backup <path>`, `halo-server restore <backup>` (server stopped), `halo-server reset-admin <username>`, `halo-server version`.

### 3.2 Storage (SQLite, WAL)

Slice 2 tables: `users (id, username, password_hash, totp_secret, is_admin, disabled, created_at)`, `invites (token_hash, user_id, expires_at, used_at)`, `devices (id, user_id, name, platform, refresh_hash, created_at, last_seen_at, last_ip, revoked_at, passphrase_at)`, `access_tokens (hash, device_id, expires_at)`, `user_keys (user_id, public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at)`, `vaults (id, owner_id, created_at, deleted_at)`, `grants (vault_id, user_id, role, scope, wrapped_vk, created_at)`, `records (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)`, `vault_seq (vault_id, next_seq)`, `server_settings (key, value)`, `admin_sessions (hash, user_id, csrf, expires_at, idle_at)`, `throttle (key, failures, locked_until)`.

Schema migrations run at start, numbered, inside a transaction. Envelopes and wrapped keys are opaque blobs.

### 3.3 Tokens and sessions

- Refresh token: 32 random bytes, base64url, stored as SHA-256. Bound to one device. Used only at `/auth/refresh`, which returns a new access token and **rotates** the refresh token; reuse of a rotated one revokes the device.
- Access token: 32 random bytes, stored hashed, lifetime = the re-check interval (default 1 hour).
- Renewal is refused when the device is revoked, the user is disabled or deleted, or the device has been idle past the idle limit (default 30 days; "Never" allowed).
- Every token response carries `passphrase_every_days` (default off); the app enforces it.

### 3.4 API (`/api/v1`)

All responses carry `Halo-Api: <major>.<minor>`. A client seeing a newer major pauses sync. Errors are `{ code, message }` with stable codes.

| Method and path | Purpose |
|---|---|
| `POST /auth/signin` | `{ username, password, totp, device: { name, platform } }` → `{ device_id, refresh, access, expires_at, settings, has_keypair }` |
| `POST /auth/refresh` | `{ refresh }` → new `{ refresh, access, expires_at, settings }` |
| `POST /auth/signout` | Revokes the calling device |
| `GET /invite/{token}` | `{ username, server }` for the app's invite link (no secret returned) |
| `POST /me/password` | `{ current, new, totp }` |
| `GET /me/keypair` | Public keys and both wrapped private keys, or 404 |
| `PUT /me/keypair` | First upload; refused (409) if one exists |
| `POST /me/keypair/passphrase` | Replace `wrapped_by_passphrase` only (passphrase change) |
| `GET /vaults` | My vaults with my grant `{ role, scope, wrapped_vk }` |
| `POST /vaults` | `{ id, wrapped_vk }`; creates the vault and the owner's self-grant (Manager, All). 409 if the id exists |
| `DELETE /vaults/{v}` | Owner only; tombstones the vault and erases its records |
| `GET /vaults/{v}/changes?cursor=&limit=` | Records with `seq > cursor`, ascending, `limit` ≤ 500; `{ records, next_cursor, more }`. Deleted records come as tombstones |
| `POST /vaults/{v}/records` | ≤ 200 records and ≤ 16 MiB: `{ id, rtype, schema, base_seq, envelope, deleted }` each → per record `ok(seq)` or `conflict(server_record)` |
| `GET /stream` (WebSocket) | After an access token in the first message: server sends `{ "changed": vault_id, "seq": n }`, `{ "vault_gone": id }`, `{ "signed_out": reason }`; ping every 30 s |
| `GET /healthz` | 200 when the database answers |

`seq` is per vault and strictly increasing; the client carries it as the engine's opaque `version`. A write whose `base_seq` differs from the stored record's `seq` is a conflict and goes through the existing `resolve_conflict`. A new record uses `base_seq: 0`.

### 3.5 Abuse limits

- Sign-in, invite and admin sign-in are throttled per client IP and per username: after 3 failures each further attempt waits 2^n seconds (cap 5 min).
- 5 wrong TOTP codes for one username lock it for 15 minutes.
- Request bodies over 16 MiB are refused (413).

## 4. Web admin (`/admin`)

Askama templates and htmx, embedded in the binary.

- **First run:** with no admin, the log prints `<public_url>/admin/setup?token=…` (single use, until an admin exists). Setup creates the first admin: username, password, TOTP confirmed with a code.
- **Sign-in:** password + TOTP. Session cookie `HttpOnly; Secure; SameSite=Strict`, 30 minutes idle, 12 hours absolute. A CSRF token in every form, checked on every POST.
- **Admin is a flag on a user.** The same account can sign in from the app and own vaults.
- **Users:** add (shows the invite link with a copy button), re-issue invite (clears password and TOTP, signs out the user's devices), disable / enable, make / remove admin (never the last admin), sign out all devices, delete. Deleting a user who owns vaults asks: delete their vaults, or keep them (unreachable until slice 3 can transfer ownership).
- **Invite page** (`/invite/{token}`, public): choose a password, scan the TOTP QR, confirm a code; then shows the server URL, username and an "Open in Halo" link `halo://server?url=<public_url>&user=<username>`.
- **Devices:** user, name, platform, created, last seen, last IP; revoke.
- **Vaults:** owner, short id, record count, size, last change; delete (type the short id). The vault name is encrypted and never shown.
- **Server settings → Sessions:** re-check interval (default 1 hour, 5 min – 24 h), device idle limit (default 30 days, or Never), require passphrase every N days (default off).
- **Server settings → Backups:** the last nightly backup and its size; "Back up now".
- **`reset-admin <username>`** prints a fresh setup-style link that resets that admin's password and TOTP.

## 5. App

### 5.1 Signing in and the key pair

1. Add Vault → **Server…**: URL, username, password, TOTP. `halo://server` links prefill the URL and username. The app refuses `http://` URLs except `localhost` and private addresses, where it warns.
2. `POST /auth/signin` registers the device, named after the Mac or iPhone.
3. If `has_keypair` is false: the app generates the key pair, the user sets a Halo passphrase and confirms a Recovery Key (the existing new-vault screens), and `PUT /me/keypair` uploads both wraps. Otherwise the app fetches the key pair and the passphrase unlocks it; "Use Recovery Key instead" is offered.
4. The private keys and the refresh token go into the Keychain behind `.userPresence`, using the shared LAContext from slice 1: one prompt unlocks every vault.
5. The user picks an existing vault from `GET /vaults` or creates one.

### 5.2 Server vaults

- Created like a Local vault (new VK and id), then `POST /vaults` with the VK sealed to the owner's X25519 key (purpose `"vault-key"`, ids `vault_id ‖ user_id`). There is no passphrase header; unlock is: unlock the key pair → open the grant → VK. The CAK is derived from the VK as in slice 1.
- `sync-http` runs per server: one WebSocket, one access-token refresher, and per vault a pull loop (`/changes` from the saved cursor → `apply_remote` / `remote_deleted`) and a push loop (`pending_changes` → `outgoing` → `POST /records` → `push_succeeded` / `resolve_conflict`). The cursor is kept with `save_engine_state`.
- Pokes trigger a pull. If the socket drops, the app polls every 60 seconds and reconnects with backoff (1 s doubling to 5 min). A local edit triggers a push after 1 second of quiet.
- Status per vault: Synced, Syncing, Can't reach `<host>`, Signed out, Update Halo.
- **Server Account** sheet per server: change password, change Halo passphrase, device name, sign out of this device (locks that server's vaults; keeps the local copies, with "Remove local copies" offered).

### 5.3 Errors

| Situation | Behavior |
|---|---|
| Server unreachable | Vault works offline; edits queue; "Can't reach `<host>`" |
| Refresh refused (revoked, disabled, idle) | That server's vaults lock with "Sign in again"; queued edits are kept and sent after sign-in |
| `vault_gone` or 404 on a vault | Notice; export offered; then the local copy is removed |
| Newer API major | Sync pauses: "Update Halo to keep syncing" |
| TOTP lockout | "Too many wrong codes. Try again in 15 minutes." |
| Key pair already exists (409) on first setup | Another device finished first; the app fetches it and asks for the passphrase |

### 5.4 Moving the iCloud vault to a server

1. "Move to Server…" on the iCloud vault (signed in to the server first). The app calls `POST /vaults` with the **same vault id** and the VK sealed to the user, then uploads every record (batches of 200, resumable).
2. When the upload completes, the vault's settings record gets `moved_to = <server url>` and is pushed to iCloud. The registry entry switches from iCloud to Server in place: same folder, tabs and selection.
3. iCloud data is left as a backup.
4. Another device that sees `moved_to` stops syncing that vault with iCloud and shows "This vault moved to `<server>`. Sign in to keep using it." Signing in converts its entry in place; edits it made locally are pushed to the server, merging as usual.
5. "Delete iCloud Copy…" removes the CloudKit zone after a typed confirmation.
6. A 409 on `POST /vaults` (the id exists) when the user owns it means a previous move was interrupted: the upload resumes.

## 6. Proxy guide (Nginx Proxy Manager)

Shipped as `docs/server/nginx-proxy-manager.md`:
- Proxy host: scheme `http`, forward host the container name, port 8080; **Websockets Support** on; Block Common Exploits on.
- SSL: Let's Encrypt certificate, Force SSL, HTTP/2.
- Advanced: `client_max_body_size 16m;` and `proxy_read_timeout 120s;`.
- `config.toml`: `public_url = "https://<host>"`, `trusted_proxies` set to the Nginx Proxy Manager container's network.

## 7. Testing

| Area | Tests |
|---|---|
| `server-auth` | Password hashing, TOTP windows, invite expiry and single use, throttling |
| `server` | API tests against an in-process server on a temp database: sign-in, refresh rotation and reuse, idle and revoke, key pair upload rules, vault create / delete, changes paging, conflicts, batch and body limits, the stream pokes |
| Web admin | HTML snapshot tests of each page; CSRF rejected without a token; TOTP required; last-admin rule |
| `core-vault` | Sealed-box round trip, wrong key and wrong associated data fail, key pair wraps |
| `sync-http` | Two simulated devices and an in-process server: create, sync both ways, conflict, dropped socket, revoked device, idle expiry, the iCloud move with a second device converting |
| App | UI tests against a `test-halo-server` binary (like `test-vncd`): sign in, create a server vault, sync to a second simulator, sign out |
| CI | Server crates in the Linux job; a `docker` job on pushes to `main` builds `linux/amd64` and pushes to the Gitea registry with a `REGISTRY_TOKEN` secret |
| Manual | The Nginx Proxy Manager setup, a real two-device iCloud move, Face ID unlocking a server vault |

## 8. Plans

| Plan | Covers | Needs |
|---|---|---|
| **S1: server core** | `server-api`, `server-auth`, `server` storage, tokens, API, WebSocket hub, CLI, tests | — |
| **S2: web admin and Docker** | Setup, admin pages, invite page, Dockerfile, CI image push, proxy guide | S1 |
| **S3: client crypto and sync** | `core-vault` key pair and sealed boxes, `sync-http`, Server vault kind, `ServerAccount`, Move to Server in Rust, FFI | S1 |
| **S4: app** | Sign-in and invite UI, server vault sections and status, Server Account sheet, Move to Server, UI tests with `test-halo-server` | S3 |

S2 and S3 can run in parallel.

## 9. Manual checklist

Run once before release, on a real server behind Nginx Proxy Manager, a Mac and an iPhone with Face ID:

- **Nginx Proxy Manager:** set up the proxy host as `docs/server/nginx-proxy-manager.md` says (Websockets Support, Let's Encrypt with Force SSL, `client_max_body_size 16m;`, `proxy_read_timeout 120s;`, `trusted_proxies` set to the proxy's network). Open the first-run link, create the admin, add a user and open the invite link on the iPhone: "Open in Halo" opens the Server… sheet with the URL and username filled in. Sign in on the Mac and the iPhone; the web admin's Devices page shows both with their device names and the client IPs (not the proxy's). An edit on one shows on the other within seconds and the status reads "Synced"; leave both idle for 5 minutes and edit again (the socket survives the proxy's timeout). Stop the container: the status reads "Can't reach *host*", edits still work and are sent when it's back. An `http://` address of the public host name is refused.
- **A real two-device iCloud move:** with the iCloud vault on the Mac and the iPhone, add an item on the iPhone while it's offline, then on the Mac choose Move to Server…. The Mac's section turns into a server vault in place (same name, tabs and selection). Bring the iPhone online: it shows "This vault moved to *server*. Sign in to keep using it."; sign in there; the vault converts in place and the offline item reaches the Mac. Until the copy is deleted, Add Vault doesn't offer Join iCloud Vault…. On the Mac, Delete iCloud Copy… (it asks to open Halo on the other devices first) removes the CloudKit zone (CloudKit Console shows it gone), and Join iCloud Vault… is offered again. Quit the Mac app between the upload and the switch once: the next launch finishes the move.
- **Face ID unlocking a server vault:** on the iPhone with a Local or iCloud vault and a server vault, lock and relaunch: one Face ID prompt opens every vault. Leave the app running over an hour (a refresh-token rotation): no prompt appears. Lock the iPhone with Halo in the background for longer than the access-token lifetime (the server's re-check interval, 1 hour by default), unlock it and relaunch Halo: one prompt, the server vault opens and syncs (the rotated refresh token was saved while the phone was locked). Revoke the iPhone in the web admin: the server vault locks and offers Sign In Again…; signing in and the Halo passphrase reopen it with its queued edits sent. Set "Require passphrase every 1 day": the next day Face ID opens the other vaults, and the server vault asks for the Halo passphrase.

## 10. Changes made while planning and building S1–S4

Plan S1 (server core):

- **The sign-in response adds `user_id`,** which the client needs to seal vault keys to `vault_id ‖ user_id`.
- **`settings` is `{ access_ttl_secs, idle_limit_days, passphrase_every_days }`,** so the app can schedule renewals and show the limits.
- **The stream sends `{"ready":true}`** once the token is accepted; sign-out reasons are `revoked`, `disabled`, `deleted` and `invalid_token`.
- **Two extra tables:** `refresh_history` (reuse of any rotated refresh token) and `setup_tokens` (the first-run and `reset-admin` links, since the CLI can run beside the server).
- **Ids are 16-byte UUID blobs;** usernames are unique, case-insensitive, 1–64 characters of `A–Z a–z 0–9 . _ - @`; passwords are at least 8 characters.
- **Pushes:** a record the server doesn't have is accepted whatever its `base_seq`, and a second write to one id in a batch conflicts.
- **`/changes` clamps `limit` to 1–500** instead of rejecting it, returns `head`, and answers a cursor beyond it with 409 `cursor_ahead` so a device resyncs after a restore.
- **Errors:** a wrong TOTP code is `invalid_credentials` until the fifth (`totp_locked`, 429); a disabled account is reported only after both factors pass; throttling is 429 with `retry_after`.
- **Failure counters reset** after 1 hour without failures (backoff) and 15 minutes (TOTP lock).
- **Idle expiry revokes the device;** old access tokens live to their expiry after a refresh but stop at once on revoke or disable.
- **The last enabled admin** can't be disabled, demoted or deleted; a `reset-admin` link lasts 24 hours; the first-run link is replaced at each start until an admin exists.
- **Stream limits:** the first message within 10 s, three silent ping intervals close the socket, a socket more than 256 messages behind is dropped (the client reconnects and pulls).
- **Nightly backups use the container's local time** (UTC unless `TZ` is set); they are one-pass online backups written with mode 0600, and stale partial files are removed.
- **Refresh grace:** the immediately previous refresh token is accepted once within 60 s of its rotation; any other reuse revokes the device; of two racing refreshes only the later pair stays live.
- **`POST /vaults` and existing ids:** the caller's own deleted vault id is re-created (sequence numbers keep increasing); the caller's live vault answers 409 `vault_exists` with its summary (resume a move); anyone else's id answers 409 `vault_id_unavailable`.
- **TOTP codes are single-use:** the last accepted step is stored, and the enrolment code of an invite or setup is used up.
- **Limits:** password hashing runs under a semaphore sized to the CPU count, the connection pool is bounded, and IPv6 clients are throttled per /64.

Plan S2 (web admin and Docker):

- **No htmx:** confirmations are in `admin.js`; a strict CSP, `no-store`, `DENY`, `nosniff` and `no-referrer` on every page, and asset URLs carry a content hash.
- **Actions redirect after posting;** one-time messages (invite links) are held in memory per admin session, so a restart loses an unread one; public forms re-render with a 4xx.
- **Cookies are `__Host-halo_admin` and `__Host-halo_form`;** the prefix and Secure are dropped only for `http://localhost`.
- **Signing in ends the browser's previous admin session;** expired sessions are swept nightly.
- **Setup and reset end on a "done" page** asking to sign in with the next code; setup doesn't sign the admin in; a reset signs out the admin's devices and re-enables the account.
- **Self-protection:** from the web admin an admin can't re-issue their own invite or disable, demote or delete themselves; `reissue_invite` refuses the last enabled admin.
- **Times show in UTC;** a vault's short id is its first 8 hex digits.
- **Image tags are `latest`, `<version>` and `<version>-<sha7>`;** CI builds with `--pull` in a `docker-main` concurrency group, with tag-pinned base images.
- **`halo-server healthcheck`** does the image's health check without curl.
- **`/invite/done?user=` shows the name from the query,** escaped (content spoofing only, accepted).

Plan S3 (client crypto and sync):

- **hyper and the app's own rustls instead of reqwest,** with the system trust store (private CAs installed on the device work); an untrusted certificate is an error, with no "trust anyway".
- **The server gains `PATCH /api/v1/me/device` `{ name }`** for the device name (at most 100 characters; empty becomes "Unnamed device").
- **Refresh:** 15 s per request; an unknown outcome is retried with the same token only within 50 s of its first send; the refresh and its Keychain save run in their own task.
- **Only a Halo JSON error with a `Halo-Api` header is an API answer;** a proxy's bare 404 or 403 never means "vault deleted".
- **Key pair wraps describe themselves** (version, kind, argon2 parameters, salt) and are authenticated with both public keys.
- **Server vaults keep a local key-check header** (never synced), and the sealed grant is cached in the vault's database, so a server vault unlocks offline.
- **Sync reuses the existing engine in a "server mode"** (versions reset, everything queued, pull before push; `cursor_ahead` resets and pulls from 0); a socket silent for 75 s is dropped and connections use TCP keepalive.
- **Statuses are the five plus `Error { message }`** (a rotated token the Keychain refused), and a vault can be reported gone.
- **One account per server URL;** `account_id` is the server's user id; `signOut()` returns whether the server revoked the device and always signs out locally; removing an account revokes the device first.
- **A new device trusts the server's grant on first use:** until slice 3 signs grants, attaching a vault believes the vault key the server hands over; the only check is that it opens at least one of the vault's first records (attaching is refused otherwise). A malicious server could hand a fresh device a key of its own choosing for a vault that's still empty.
- **`vaults.json` is version 2 only while a server entry exists.**
- **Move to Server is two calls:** `moveVaultToServer` (resumable; `vault_exists` resumes only when its grant opens to the local key) and `finishMoveToServer` once iCloud has the `moved_to` change; `pendingMoves()` finishes on launch.
- **`moved_to` is sticky in merges;** other devices stop iCloud sync for the vault and expose `SyncEngine.movedTo()`. An older app whose whole copy wins can still clear it.
- **`test-halo-server` is its own crate** with the real clock; its code port hands out only unused codes, so a sign-in can wait up to 30 s.

Plan S4 (app):

- **`ServerAccount.lockKeyPair()` is added to the FFI** (in S4's Task 1, since S3 was final): it forgets (zeroizes) the unlocked key pair and nothing else. Halo calls it for every account on Lock and auto-lock, so a server vault reopens only through the prompt or the Halo passphrase.
- **Keychain:** a server account keeps `server-refresh.<account>` (the refresh token) and `server-key.<account>` (the key pair's 64 private bytes) behind `.userPresence`; server vaults keep no `vault-key.<id>` item and open from their grants. The "Unlock Halo" prompt reads these with the vault keys, and a server vault opens at Face ID / Touch ID only when its account's key was read in that prompt. Rotated tokens are written with delete + add from the listener, and refused once the account signed out or was removed. Refresh-token items use `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` (still behind `.userPresence` to read), because sync rotates them while the device may be locked; private-key and vault-key items stay `WhenUnlocked`.
- **A server vault's Unlock with Passphrase… and the lock screen take the Halo passphrase,** which opens every vault of that server; it needs the server (the key pair is fetched), so offline only Face ID / Touch ID opens a server vault.
- **Entry points:** Welcome has "Sign in to a server"; Add Vault has Server… and, per signed-in server, "Vault from *host*…". The vault picker lists vaults newest first by short id and creation date, because names are encrypted.
- **Links:** `halo://server?url=&user=` opens the Server… sheet (the app registers the `halo` scheme). An invite link (`https://<server>/invite/<token>`) pasted into the URL field is looked up with "Use Invite Link"; https links don't open the app (no universal links).
- **A vault gone from the server isn't removed by itself:** its section says so and "Export or Remove…" opens Remove from This Device…, which offers Export Backup… and asks for the name.
- **Signed out:** the vault's section and, when every vault is locked, the lock screen offer Sign In Again…; afterwards the vaults reopen with the Halo passphrase (or from the grant when the key pair stayed unlocked). The lock screen also says whether the server revoked the device after a sign-out.
- **Server Account is in the server vault's header menu and in Settings ▸ Servers.** The device name field starts with this device's name (the FFI doesn't report the name on the server). Settings hides Change Passphrase and Regenerate Recovery Key for server vaults.
- **"Require passphrase every N days"** is tracked per account on the device, with the period last seen in a live session (used at launch, before the server answers); when it's due, the prompt doesn't read the account's key item.
- **Move to Server** shows indeterminate progress (one blocking call), then "Uploaded *n* items"; the switch waits for the CloudKit driver's send, retries on the next successful send and at launch or sign-in (`pendingMoves()`).
- **Removing a server vault, or Remove Local Copies,** asks first when changes made here haven't reached the server ("*n* changes … haven't reached *host* yet"), as for iCloud.
- **Move to Server:** one switch at a time per vault; a switch Rust repaired by itself at resume or sign-in replaces the iCloud store in place. Delete iCloud Copy… asks to open Halo on the other devices first, and Join iCloud Vault… isn't offered while a moved vault's iCloud copy remains. A moved vault on a device already signed in to that server asks only for the Halo passphrase.
- **UI tests:** one XCUITest run drives one simulator, so the two devices run one after the other, not side by side: the "second simulator" is a second launch with a fresh data folder signing in to the same account and adding the vault, and the first folder launched again (test builds have no Keychain, so it signs in again) sees the second device's item. The UI test reaches Server Account through Settings (an iPhone section header's context menu doesn't open under XCUITest). Move to Server, the moved prompt and Delete iCloud Copy have no UI test (test builds have no iCloud container); unit tests cover the upload and the refused switch.

Final review:

- **A server vault's backup gets its own passphrase.** Its header has no passphrase or Recovery Key wraps, so Export Backup… asks for a passphrase for the backup (entered twice, as for a new vault) and shows a new Recovery Key once; the exported copy's header wraps the vault key under both (the vault must be unlocked) and opens as a Local vault without the server. The copy also has sync off and no server state (account, engine and header sync state, notice, cached grant and user, Move to Server progress), so Add Backup gives a plain Local vault that doesn't offer to resume syncing. A restore (Replace, Restore, Recover from Backup) keeps the target vault what it is: into a server vault, the restored copy gets that vault's own grant, user and `server:` account and awaits a first fetch, so it still unlocks with the grant; into any other vault (or added as a new one), server-only state an older backup still carries is dropped, and a `server:` account with it, sync off. The live vault is unchanged; a vault with its own passphrase exports as before.
- **Changing the password signs out everyone else.** `POST /me/password` revokes every other device of the user in the same transaction (their streams get `signed_out: revoked`, their refresh is refused with `device_revoked`) and ends the user's web admin sessions; the device that changed it stays signed in. The web admin has no password change of its own (a reset already does this).
- **A restore changes the store epoch.** `server_settings` holds a random `store_epoch` (migration v2) and every `/changes` page returns it; `halo-server restore <backup>` (server stopped) copies the backup over `halo.db` and writes a new one, and the README restores only with it. The client keeps the epoch next to its cursor and, when a page carries a different one, resets and pulls from 0 as for `cursor_ahead`, then pushes; the first epoch it sees is just stored. A device whose cursor isn't above the restored head no longer misses changes or keeps records the server lost. `restore` doesn't migrate (an older image can restore its own backup) and refuses while a server answers on its port. It also refuses, changing nothing, while any other connection has the live `halo.db` open, idle ones included (a server in another container sharing the volume): it opens the live database with `locking_mode=EXCLUSIVE` and no busy wait, which needs the file lock every open WAL connection's shared lock blocks. Holding that lock it checkpoints the WAL (`TRUNCATE`) and leaves WAL mode, so removing the sidecars loses nothing even if the rename fails, swaps the files and only then lets go. A live file that isn't a readable database is replaced without the check. The README still says to stop the server first.
- **`/changes` pages also stop at about 8 MiB of envelopes** (`MAX_CHANGES_BYTES`), always with at least one record, so a page of large records stays readable (clients refuse replies over 64 MiB); `more` and `next_cursor` work as before.
