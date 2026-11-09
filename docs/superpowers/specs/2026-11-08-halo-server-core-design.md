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
- CLI: `halo-server serve` (default), `halo-server backup <path>`, `halo-server reset-admin <username>`, `halo-server version`.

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
