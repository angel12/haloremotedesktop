# Halo Vault Server — Design

**Status:** Design approved, 2026-11-07 (overall architecture; each slice gets its own detailed spec)
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This replaces its §5 "Future server" note and lifts "team sharing and roles" and "the self-hosted server" out of the v1 out-of-scope list.
**Builds on:**
- the iCloud sync milestone (`2026-11-01-halo-icloud-sync-design.md`): the passive `core-sync` engine, `RemoteRecord` / `OutgoingRecord` with opaque `version`, field-level HLC merge, the inbox while locked, header verification;
- `core-vault`: the envelope `{ version, key_id, nonce, ciphertext }` with `record_id ‖ record_type ‖ schema_version` as associated data, passphrase and Recovery Key wraps, KDF bounds.

## 1. Goal and scope

Halo gains a **self-hosted vault server** that runs on Linux in Docker, and the app gains **multiple vaults** side by side: iCloud, Local (never synced) and any number of server vaults on any number of servers.

A server hosts many vaults and many users. Vaults are **shared** with other users of that server, with a role and a choice of which credentials they get. The server has a **web admin** for users, identity sources, group rules, vault membership, devices, sessions and audit.

The server is **zero-knowledge**: it stores only envelopes and wrapped keys and can never read hosts or credentials. An **optional per-vault admin recovery key** lets recovery admins re-grant a vault to a user who lost their passphrase.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Trust model | Zero-knowledge, plus an opt-in-per-vault (on by default) server recovery key held by recovery admins and printed once as break-glass |
| Vaults | Many per server; the app holds many vaults across iCloud, Local and several servers |
| Sharing unit | Whole vaults. Roles: **Viewer**, **Editor**, **Manager** |
| Credential scope per member | **All**, **Selected** (chosen credentials) or **None** |
| Credential not shared with me | Prompt for my own sign-in; **"Save for me"** stores it in a personal overlay only I can decrypt, synced to my devices |
| Unlock | Halo passphrase + Recovery Key per user; Face ID / Touch ID after first sign-in on a device. SSO-only device approval comes later |
| Identity sources (first) | Local accounts (argon2id + TOTP) and LDAP / Active Directory. OIDC and SAML later, behind the same trait |
| AD groups | Group → vault rules (role + scope) create **pending grants**; any Manager's app fulfils them automatically |
| Deployment | One container, SQLite on a `/data` volume, TLS from a reverse proxy (built-in TLS optional) |
| Web GUI | Admin console only; never sees vault contents. Vault creation, grant fulfilment and credential selection happen in the app |
| Admin UI tech | Server-rendered askama templates + htmx, embedded in the binary |
| Repo | Same Cargo workspace as the client |
| Build order | Vertical slices (§8) |

### 1.2 Out of scope (for now)

Device approval without a passphrase, OIDC, SAML, Postgres, a web vault or web client, folder- or entry-level sharing, a connection gateway that hides passwords from Viewers, multiple organisations per server, high availability.

### 1.3 Known limit of zero-knowledge sharing

A member who can connect with a credential holds its plaintext on their device. Roles control what Halo allows, not what the crypto can prevent: a Viewer with credentials can in principle extract them. Hiding passwords from users who still connect needs a server-side gateway, which is out of scope. Revocation stops future access; it cannot recall what a removed member already cached (§4.4).

## 2. Architecture

### 2.1 New crates

| Crate | Job | Main dependencies |
|---|---|---|
| `server-api` | Wire types shared by server and client: records, changes, grants, keys, auth. No logic. | serde |
| `server-auth` | `IdentitySource` trait; **Local** (argon2id passwords, TOTP) and **LDAP** (bind sign-in, group sync) implementations | argon2, totp-rs, ldap3 |
| `server` (binary `halo-server`) | Sync API at `/api/v1`, web admin at `/admin`, storage, token issuing, audit | axum, tokio, rusqlite, askama, tower |
| `sync-http` | Client-side HTTP + WebSocket driver for the passive `core-sync` engine, written in Rust (no Swift transport for server vaults) | reqwest (rustls), tokio-tungstenite |

`core-vault` gains user key pairs, grant wrapping and signing (§4). `core-store` and `ffi` gain the vault registry (§3).

### 2.2 Docker

- One image, `halo-server`, built in Gitea Actions on the self-hosted runner.
- `/data` volume holds `halo.db` and `config.toml`. Port 8080, plain HTTP behind the user's reverse proxy by default. Built-in TLS (rustls, certificate and key paths in config) is optional.
- First run with no admin prints a one-time setup URL to the log. The admin sets a password and enrols TOTP there.
- CLI subcommands: `halo-server backup <path>` (consistent SQLite online backup), `halo-server reset-admin`.

### 2.3 Web admin

Server-rendered HTML (askama + htmx), embedded in the binary; no JS build step. Its own session cookie (separate from device tokens), TOTP required for admins, CSRF tokens on every form.

Pages: Users (local and LDAP; disable, reset TOTP, sign out devices), Identity sources (LDAP settings with "Test connection"), Group rules, Vaults (name, members, role, scope shown as "3 of 12 credentials", pending grants, recovery on/off), Devices, Server settings (sessions §5.2, backups), Audit log.

The admin console never decrypts anything. Credential names are encrypted, so choosing "Selected" credentials happens in the app.

### 2.4 Client: multiple vaults

- Today `HaloCore::open(data_dir)` is the single vault. It becomes a **`VaultRegistry`** holding N `Vault`s. Each has its own SQLite store, key, lock state and sync backend: `ICloud`, `Local` or `Server { url, account }`.
- Sessions and tabs reference `(vault_id, node_id)`.
- The sidebar shows one section per vault.
- The existing iCloud vault migrates in place as the first registry entry.
- One Face ID prompt unlocks every vault whose key material is in the Keychain.

## 3. Data model additions

- **Credential records** are encrypted under their own Credential Key (§4), not the Vault Key. Hosts still reference credentials by id; inheritance is unchanged.
- **Personal overlay** records: per user per vault, `host_id → credential`, encrypted under the user's Personal Key. Resolution order when connecting: the host's own or inherited credential if I can decrypt it, else my overlay entry, else prompt (with "Save for me").
- **Grant**: `{ vault_id, user_id, role, scope: All | Selected(ids) | None, wrapped_vk, wrapped_cak?, wrapped_cks[], granted_by, signature }`.

## 4. Key hierarchy

### 4.1 Keys

| Key | Protects | Held by |
|---|---|---|
| **User key pair**: X25519 (wrapping) + Ed25519 (signing) | Everything granted to the user | Private half wrapped by the user's Halo passphrase KEK (argon2id, existing bounds) and by their Recovery Key; stored on the server. Each device caches it in the Keychain behind `.userPresence`. |
| **Vault Key (VK)**, one per vault | Folders, hosts, trust records, vault header | Wrapped to each member's public key in their grant |
| **Credentials-All Key (CAK)**, one per vault | Every Credential Key in the vault | Wrapped to members with scope **All** |
| **Credential Key (CK)**, one per credential | That credential record | Always wrapped under the CAK; also wrapped individually to each **Selected** member it is chosen for; **None** gets nothing |
| **Personal Key**, per user per vault | That user's overlay | Only that user |
| **Server Recovery Key Pair** | VK + CAK of recoverable vaults (wrapped to its public key) | Private half wrapped to each Recovery admin; printed once as break-glass |

Wrapping to a public key is an X25519 sealed box (ephemeral key, HKDF-SHA256, XChaCha20-Poly1305), with the wrapped key's purpose and ids as associated data.

### 4.2 iCloud and Local vaults

Same layout, without user key pairs. The CAK is wrapped under the VK, and the existing passphrase / Recovery Key wrap of the VK is unchanged. On the first unlock after upgrading, each existing credential record gets a CK and is re-encrypted once; the envelope's `key_id` distinguishes old from new. One format and one code path for all vaults.

### 4.3 Server-side filtering

The server withholds credential records from members whose grant does not cover them and rejects writes their role forbids. This is defence in depth; the crypto is the real enforcement.

### 4.4 Removing a member or narrowing scope

1. The server stops serving the member immediately.
2. A Manager's app rotates the affected keys: a new VK and CAK under a new `key_id` on removal, or only the affected CKs when narrowing scope. It re-encrypts in the background (seconds for a few thousand records) and re-wraps for remaining members.
3. The app suggests changing the actual passwords the member could have seen.

### 4.5 A malicious server

- Grants are signed by the granting Manager's Ed25519 key, and members verify the signature.
- Clients pin each user's public key on first sight (TOFU). Adding a member shows their key fingerprint.
- A changed public key for a known user is a hard, blocking warning (like an SSH host-key mismatch). No grants to or from that user until a Manager re-verifies.
- The full chain (who may sign grants for a vault, how the vault creator anchors it) is settled in the slice 3 spec.

### 4.6 Recovery

- Recovery is per vault, **on by default for new server vaults**, and a Manager can turn it off. Members see a "Recoverable by admins" badge.
- A user who lost their passphrase and Recovery Key signs in, generates a fresh key pair and requests recovery. A Recovery admin's app unwraps the VK and CAK through the Server Recovery Key and re-grants each recoverable vault with the user's original role and scope.
- Vaults with recovery off are lost to that user and must be re-granted by a Manager.
- The break-glass printout can be typed into any admin's Halo app if no Recovery admin is available.

## 5. Accounts, devices and sessions

### 5.1 Sign-in

- In the app: server URL, then username and password, verified by the user's identity source (Local or LDAP), then TOTP if enabled on a local account.
- Success registers the device and returns a **refresh token** (bound to the device id, stored in the Keychain, revocable in the web admin) and short-lived **access tokens**. The app renews access tokens silently.
- Then the app fetches the user's wrapped private key, and the Halo passphrase unlocks it. On a user's very first sign-in, the app generates the key pair, the user sets a Halo passphrase, and the Recovery Key is shown and confirmed (as for a new vault today).

### 5.2 Session settings (admin, *Server settings → Sessions*)

| Setting | Default | Meaning |
|---|---|---|
| Directory re-check interval | **1 hour** | How often a token renewal re-checks the account against LDAP (disabled, removed from groups). Also the access token lifetime. |
| Device idle limit | **30 days** | A device unused this long must sign in again. "Never" allowed. |
| Require passphrase every N days | Off | Forces the Halo passphrase periodically even with biometrics |

### 5.3 Biometrics

After the first sign-in on a device, the user's private key and refresh token sit in the Keychain behind Face ID / Touch ID. Opening Halo is one biometric prompt that unlocks every vault: iCloud, Local and all servers. The password and passphrase are typed only on a new device, after a revoke, after the idle limit, or when the passphrase policy asks.

## 6. Server API and storage

### 6.1 Sync API (`/api/v1`)

```
GET  /vaults                             → vaults I'm granted, with my grant (role, scope, wrapped keys)
GET  /vaults/{v}/changes?cursor=&limit=  → RemoteRecord[] + next cursor (only records I may read)
POST /vaults/{v}/records                 → batch of {id, type, schema, expected_version, envelope, deleted}
                                            per record: ok(new_version) | conflict(server copy) | forbidden
GET  /vaults/{v}/stream   (WebSocket)    → "changed" pokes; the client then pulls /changes
```

- `version` is a per-vault monotonic sequence number, carried as the opaque bytes `core-sync` already expects. Conflicts go through the existing `resolve_conflict` path, so merge rules are unchanged.
- Key and grant endpoints (public keys, my wrapped key pair, grants, pending grants, fulfilling a grant, recovery requests) are defined in the slice 3–5 specs.
- Every response carries the server's API schema version; a newer major version pauses sync.

### 6.2 Storage (SQLite)

`users`, `devices`, `identity_sources`, `server_settings`, `vaults`, `grants`, `pending_grants`, `group_rules`, `records (vault_id, id, rtype, schema, seq, envelope, deleted)`, `public_keys`, `recovery`, `audit_log`. Envelopes and wrapped keys are opaque blobs the server never parses.

### 6.3 Moving an iCloud vault to a server

"Move to server…" in the app creates the server vault with the same VK and uploads every record (a one-time copy, as the parent spec planned). The iCloud copy stays until the user deletes it.

## 7. LDAP and group rules

- Admin configures URL, bind DN and password, user search base and filter, the username attribute, group search, and StartTLS/LDAPS with optional CA pin. "Test connection" binds and looks up a named user.
- LDAP users sign in with their directory password. The server never stores it.
- **Group rules** map a directory group to `(vault, role, scope)`. When a matching user signs in or a periodic group sync finds them, the server creates a pending grant. The next time any Manager of that vault has Halo open, their app wraps the keys, signs the grant and posts it.
- Leaving the group revokes access at the next sync and queues the rotation in §4.4 for the next Manager.

## 8. Build order (slices)

Each slice gets its own detailed spec, plan and PRs.

| # | Slice | Done when |
|---|---|---|
| 1 | **Multiple vaults in the app** | A Local vault can be added beside the iCloud vault; both show in the sidebar; sessions open from either; one Face ID unlocks both; credentials use CK/CAK in every vault. |
| 2 | **Server core** | `docker run halo-server` comes up with the setup URL; web admin has local users with TOTP, devices and session settings; the app signs in, creates server vaults, syncs between Mac and iPhone over HTTP and WebSocket, and moves the iCloud vault to the server. |
| 3 | **Shared vaults** | User key pairs and Halo passphrase; grants with roles and All/Selected/None; "Save for me"; member management in the app; vault and member pages in the web admin; rotation on removal; key pinning. |
| 4 | **LDAP / AD** | LDAP setup with test button; AD sign-in; group sync; group rules; pending grants fulfilled by a Manager's app. |
| 5 | **Recovery and audit** | Recovery admins, break-glass key, per-vault recovery, user recovery, audit log in the web admin. |
| later | Device approval, OIDC, SAML, Postgres | — |

## 9. Error handling

In addition to the parent spec's table:

| Situation | Behavior |
|---|---|
| Server unreachable | Vault keeps working offline; edits queue; status shows "Can't reach <host>" |
| Device revoked or idle limit reached | That vault locks and asks to sign in again; queued edits are kept |
| Access to a vault removed | Vault becomes read-only locally with a notice; the user can export their overlay; the local copy is deleted after confirmation |
| Write rejected (`forbidden`) | Record flagged "You no longer have permission to edit this"; local copy reverted to the server copy |
| Pinned public key changed | Hard warning; no grants to or from that user until a Manager re-verifies the fingerprint |
| Server API newer than the app | Sync pauses: "Update Halo to keep syncing" |
| LDAP unreachable at re-check | Existing access tokens run to expiry; renewal fails closed and the device retries with backoff |

## 10. Testing

| Area | Tests |
|---|---|
| Server | Unit tests per crate; API tests against an in-process `halo-server` on a temp SQLite file; LDAP against an OpenLDAP container in CI |
| Client sync | `sync-http` end-to-end: two simulated devices plus an in-process server, covering conflicts, revokes and rotation |
| Crypto | Property tests: a member without a grant cannot decrypt a credential (All vs. Selected vs. None); rotation locks out the removed key; tampered grants fail signature checks |
| Web admin | HTML snapshot tests of the main pages; CSRF and TOTP checks; manual checklist |
| App | Existing UI test pattern against a `test-halo-server` binary, like `test-vncd` and `test-kvmd` |
| CI | Server crates join the Linux job; Docker image build in Gitea Actions |
