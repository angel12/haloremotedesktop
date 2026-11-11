# Halo Server LDAP / Active Directory — Design

**Status:** Design approved, 2026-11-10
**Parent spec:** `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. This is slice 4 of its build order (§8): LDAP / AD as an identity source, directory sync, group rules and pending grants fulfilled by a Manager's app.
**Builds on:**
- slice 2 (`2026-11-08-halo-server-core-design.md`, with its §10 change log): local accounts, the throttled reserve → verify → settle sign-in, refresh tokens and the re-check interval, the web admin, `test-halo-server`;
- slice 3 (`2026-11-09-halo-server-shared-vaults-design.md`, with its §12 change log): the membership log (`vault-log`), roles and scopes, key pinning, departed members, rotation, the §6.3 derived-CAK rotation.

## 1. Goal and scope

An admin points the server at an Active Directory or LDAP directory. Directory users sign in to Halo with their directory password; the server never stores it. A periodic sync disables Halo accounts whose directory account is disabled, removed or outside the required group, and keeps an optional admin group in step. A vault Manager adds **group rules** in the app (AD group → role and scope); matching users become members automatically once any Manager's app signs them in, and leave when they leave the group.

### 1.1 Decisions made

| Topic | Decision |
|---|---|
| Sources | One LDAP source per server, configured in the web admin, stored in the database |
| Directory access | Search-then-bind: a read-only service account searches; the user's own bind checks the password |
| Provisioning | An admin setting: **Automatic** on first sign-in, or **Only users an admin added**. An optional required group restricts both |
| Linking | A Halo user is linked to its directory entry by a stable id (AD `objectGUID`, generic `entryUUID`), not by name |
| Name clashes | A local account wins; a directory user with the same username can't sign in |
| TOTP for directory users | An on/off setting on the source. When on, enrolment happens in the app on first sign-in |
| Web admin for directory users | Always needs TOTP; an LDAP admin without one enrols on a web page after the password |
| Key pair | Unchanged. Wrapped by the Halo passphrase and Recovery Key, independent of the directory password; password changes and resets in AD never touch it |
| Admin mapping | Optional admin group; members are admins, leaving removes it. Hand-set admin flags are untouched |
| Deprovisioning | Directory disabled, gone or out of the required group → Halo account disabled at the next check, devices signed out, vault memberships kept. An admin deletes a gone user |
| Group rules | Signed entries in the membership log (`rule_add`, `rule_remove`), created by Managers in the app. Roles Viewer or Editor only |
| Fulfilment | Automatic: any Manager's app with the vault unlocked signs the `add` with `via_rule` |
| TLS | LDAPS or StartTLS; plain LDAP only behind an explicit "Allow unencrypted" switch. Hostname always verified; optional custom CA |
| Test directory | A Rust `ldap-testserver` crate (on `ldap3_proto`), used by cargo tests, CI and `test-halo-server`. No Docker |
| API | Major version 3; slice 3 apps pause with "Update Halo" |

### 1.2 Out of scope

More than one directory, Kerberos / NTLM / SASL binds, password changes through Halo for directory users, directory-driven Manager roles, writing to the directory, OIDC and SAML, recovery and audit (slice 5). Detecting a server that lies about group membership (§5.6).

## 2. Components

| Crate | Change |
|---|---|
| `ldap-testserver` (new) | In-process LDAP server for tests: bind, search, StartTLS and LDAPS with an rcgen test CA, AD and generic profiles, a directory a test can change while running (§9.1) |
| `server-ldap` (new) | Directory client over `ldap3` (`tls-rustls-ring`, no default features): connection with our rustls `ClientConfig`, service bind, user lookup by name and by id, user bind, group membership, group search, the AD and generic presets, filter escaping (RFC 4515) and DN handling, the Test connection steps. No database, no clock |
| `vault-log` | `rule_add` and `rule_remove` kinds; optional `via_rule` on `add` and `change`; replay rules (§5.2) |
| `server-auth` | `IdentitySource` stays the place where a sign-in is judged. `Local` is unchanged; the TOTP part of the check is exposed on its own (`check_totp`) so a directory sign-in reuses it after the bind |
| `server` | Migration v4, the LDAP settings, directory sign-in, TOTP enrolment, refresh re-check, the directory sync task, pending grants, the new API, web admin pages, `test-halo-server` directory users |
| `sync-http`, `ffi` | Two-step sign-in and enrolment, rule entries, the rule editor's calls, background fulfilment |
| App | TOTP field on demand, enrolment screen, Directory groups in Members, rule-managed badges, no Change Password for directory accounts |

## 3. Accounts and sign-in

### 3.1 Storage (migration v4)

- `users` adds `source TEXT NOT NULL DEFAULT 'local'` (`local` | `ldap`), `directory_id TEXT UNIQUE` (lower-case hex of `objectGUID` bytes, or the `entryUUID` string), `directory_dn TEXT`, `disabled_by TEXT` (`admin` | `directory`, null when enabled), `directory_state TEXT` (`active` | `disabled` | `gone`, null for local users), `directory_checked_at INTEGER`, `admin_from_directory INTEGER NOT NULL DEFAULT 0`.
- Existing disabled users get `disabled_by = 'admin'`.
- `ldap_settings`: a single JSON row in `server_settings` under key `ldap` (§6.1). The bind password is stored in it; the web admin never shows it back. The `HALO_LDAP_BIND_PASSWORD` environment variable, when set, overrides it. Backups contain it, so the backup guide says so.
- `ldap_sync` (single row): last run start and end, outcome, counts, error text, and the paused-brake state (§4.4).
- `totp_enrolments (token_hash, user_id, secret, expires_at)`: pending in-app enrolments, 10 minutes, single use.

### 3.2 Sign-in order

`POST /auth/signin` and the web admin sign-in share one path:

1. **Local first.** If a user with that username (case-insensitive) has `source = local`, the sign-in is local, exactly as in slice 2.
2. **Directory.** Otherwise, if the LDAP source is enabled:
   1. An empty password is refused before any network call (an empty simple bind is an anonymous bind and would "succeed").
   2. Service bind; search `user_base` with `(&<user_filter>(<username_attr>=<escaped username>))`, size limit 2. Zero or two results fail as wrong credentials.
   3. Bind as the found DN with the password, on a fresh connection (never the pooled service connection).
   4. Read the entry's id attribute, username attribute, and whether it matches the disabled filter; read its groups (§4.3).
   5. Find the Halo user by `directory_id`. If none: with **Automatic** provisioning and the account passing the required group, create one (`source = ldap`, username from the directory). With **Only users an admin added**, or a username already taken by a local account, fail as wrong credentials and log the reason at `info`.
   6. Update the user's `directory_dn`, username (if the directory renamed it and the new name is free), `directory_checked_at`, admin flag (§4.2), and enable or disable it (§4.1).
   7. TOTP (§3.3).
3. **Throttling** is unchanged: the same `ip:`, `user:` and `totp:` keys and policies, the in-flight reservation, and no database connection held while the directory answers. A wrong directory password counts as a wrong password.
4. A user with `source = ldap` while the LDAP source is disabled can't sign in (`invalid_credentials`), and refresh refuses them with `directory_disabled` (§3.5).

The directory's own lockout policy still applies to binds; Halo's backoff makes it unlikely that Halo alone locks an AD account.

### 3.3 TOTP for directory users

- **Require TOTP off:** the code is ignored for directory users (local users still need theirs).
- **Require TOTP on, user enrolled:** as for local users. An empty code answers 401 `totp_required` (after the password passed), so the app can show the code field. A wrong code is `invalid_credentials` / `totp_locked` as before.
- **Require TOTP on, not enrolled:** a correct password answers 401 `totp_enrolment_required` with `{ enrolment_token, secret_base32, otpauth_uri }`. `POST /auth/signin/enrol { enrolment_token, totp, device }` checks the code against that secret, stores it and returns the normal sign-in response. The token lasts 10 minutes, is single use, and the enrolment code is used up (as slice 2's enrolment codes are).
- **Local users** answer `totp_required` the same way when the code is empty, so the app has one flow.
- `totp_required` and `totp_enrolment_required` tell the caller the password was right; they only come after a throttled check, as any success does.
- **Web admin:** admins always need TOTP. A directory admin without one is taken from the password step to an enrolment page (QR, secret, code) and then signed in.
- **Reset TOTP** (web admin) clears the secret; with Require TOTP on, the next sign-in enrols again.

### 3.4 Things the directory owns

- `POST /me/password` answers 409 `password_managed_by_directory` for directory users.
- The sign-in and refresh responses add `source` (`local` | `ldap`); the app hides Change Password for `ldap`.
- The web admin offers no invite, re-issue invite or password reset for directory users; it offers Reset TOTP.
- The key pair, Halo passphrase and Recovery Key work exactly as for local users. The first sign-in on any device runs the existing key pair setup or unlock.

### 3.5 Refresh re-check

On `POST /auth/refresh` for a directory user whose `directory_checked_at` is older than the re-check interval (slice 2 setting, default 1 hour), the server looks the user up by `directory_id` (service bind) before issuing tokens and applies §4.1 and §4.2. Outcomes:
- still allowed → tokens issued, `directory_checked_at` updated;
- disabled, gone or outside the required group → the account is disabled, the device's refresh is refused with `disabled`, and its streams get `signed_out: disabled`;
- the directory can't be reached → 503 `directory_unavailable` with `retry_after`. The device stays signed in, keeps its refresh token, and retries with its existing backoff; vaults keep working offline. Access tokens already issued run to their expiry;
- the LDAP source is disabled → refused with `directory_disabled` (the device signs out, as for `disabled`).

## 4. Directory sync

### 4.1 Account state

A check of one user (at sign-in, refresh or sync) decides:

| Directory says | Halo does |
|---|---|
| Found, not disabled, in the required group (or none set) | `directory_state = active`. If `disabled_by = directory`, re-enable. An admin's disable stays |
| Found, disabled (AD: `userAccountControl` bit 0x2; generic: the disabled filter matches), or outside the required group | `directory_state = disabled`; if enabled, disable with `disabled_by = directory`, revoke devices, end admin sessions, send `signed_out: disabled` |
| Not found by `directory_id` under `user_base` | `directory_state = gone`, disabled the same way, badge "Gone from directory" |

Vault memberships are never touched by these; deleting a gone user (web admin, slice 3 rules) removes them from vaults and queues rotation.

### 4.2 Admin group

When `admin_group` is set, a directory user in it gets `is_admin = 1, admin_from_directory = 1`; one who leaves it, and has `admin_from_directory = 1`, loses admin. An admin flag set by hand (`admin_from_directory = 0`) is never changed by the directory, and making a directory admin admin by hand in the web admin clears `admin_from_directory`. The last-admin rule holds: the directory never removes or disables the last enabled admin; the sync logs a warning and shows it on the LDAP page instead.

### 4.3 Groups

- **Active Directory preset:** a user's groups are the groups under `group_base` matching `(&(objectClass=group)(member:1.2.840.113556.1.4.1941:=<user DN>))` (nested membership).
- **Generic preset:** `(&(|(objectClass=groupOfNames)(objectClass=groupOfUniqueNames))(|(member=<user DN>)(uniqueMember=<user DN>)))` (direct membership).
- Both are editable templates with `{user_dn}` substituted (escaped). Groups are identified by DN; `group_name_attr` (`cn` by default) is display only.
- Group rules, the required group and the admin group all compare DNs, case-insensitively after normalising spacing.

### 4.4 The sync task

- Runs every **directory sync interval** (new Server settings field, default 1 hour, 5 minutes to 24 hours), at start-up after a minute, and on **Sync now**.
- Pages through every Halo user with `source = ldap` (paged results control, 500 per page), looking each up by `directory_id`, and applies §4.1 and §4.2. It then recomputes pending grants (§5.4) and rule-managed removals (§5.5).
- **All or nothing per run:** any directory error stops the run with nothing applied, and the error shows on the LDAP page.
- **Safety brake:** if a run would mark at least 3 users and more than 10% of directory users `gone`, it applies nothing, stores `paused` with the count, and the LDAP page shows "Sync paused: *n* users would be removed from Halo. Check the user search base." with **Apply anyway** and **Keep paused**. While paused, sign-in and refresh checks still run per user.
- Runs never overlap; a run takes at most 10 minutes before it is abandoned.

## 5. Group rules and pending grants

### 5.1 Log entries

`vault-log` gains:

| Kind | Body |
|---|---|
| `rule_add` | rule id (UUID), group DN, group display name, role (`viewer` or `editor`), scope (`all`, `none`, or the selected credential ids with their CK commitments) |
| `rule_remove` | rule id |

`add` and `change` gain an optional `via_rule` (rule id). Encoding: the existing fixed binary format; `via_rule` is a trailing optional field (presence byte). Entries are still limited to 1 MiB.

### 5.2 Replay rules

In addition to slice 3 §4.3:
1. `rule_add` and `rule_remove` are signed by a Manager in the state before them. `rule_add` names an id not used before in this log; `rule_remove` names a live rule.
2. A rule's role is Viewer or Editor. A Manager rule is refused.
3. An `add` or `change` with `via_rule` names a live rule, and its role and scope equal the rule's (for several rules, §5.3's strongest result for that user).
4. Selected ids in a rule carry CK commitments, as an `add` does.

The replayed state adds the live rules and, per member, whether the membership is **rule-managed** (its latest `add` or `change` has `via_rule`). A Manager's manual `change` makes it manual.

### 5.3 Several rules

A user matching several live rules of one vault gets the strongest result: role Editor over Viewer; scope All over Selected over None, Selected being the union of the matching rules' ids. Rule-managed members are kept equal to that result.

### 5.4 Pending grants

- The server knows group membership (§4.3) and the live rules (it replays the log). A **pending grant** exists for (vault, user, result) when the user is a directory user, enabled, with a key pair, matching a live rule, and either not a member or a rule-managed member whose role or scope differs from the result. Manual members are never touched.
- Stored in `pending_grants (vault_id, user_id, role, scope_json, rule_ids, created_at, PRIMARY KEY (vault_id, user_id))`, recomputed by the sync, at a directory user's sign-in, when a user uploads a key pair, and when a rule entry is appended.
- Members get `{ "pending_grants": v }` on the stream. `GET /vaults/{v}/pending-grants` (Managers only) lists `{ user_id, username, public_x25519, public_ed25519, role, scope, rule_ids }`.
- A user who never set up a key pair has no pending grant yet; it appears when they finish key pair setup.

### 5.5 Leaving a group, or a rule removed

- When a rule-managed member no longer matches any live rule (left the group, or the rule was removed), the server cuts them off at once as a **departed member** (slice 3: `grants.removed_at`, now with `removed_reason` = `admin` | `directory`) and sets `rotation_due`. The next Manager's rotation signs their `remove` and rotates keys.
- When their result narrows (a weaker rule left), the server records a pending narrowing; a Manager's app signs a `change` with `via_rule`, and narrowing rotates as in slice 3. Until then the server enforces the narrower role and scope for reads and writes.
- A disabled directory user stays a member (§4.1); they are cut off only when they no longer match a rule.

### 5.6 Trust

The server is trusted on group membership: it reports who is in a group, and Managers' apps sign `add` entries on its word. A dishonest server operator can therefore make anyone a member of a vault that has a rule, but only as that rule's role and scope, never as Manager, and only while a Manager-signed rule is live. Every such membership is a signed log entry naming the rule. This is stated in the app's Directory groups help text.

### 5.7 API

| Method and path | Purpose |
|---|---|
| `GET /directory/groups?q=` | Callers who are a Manager of at least one vault. Groups whose display name starts with `q` (case-insensitive), at most 50: `{ dn, name }`. 404 `no_directory` when the source is off |
| `POST /vaults/{v}/log` | Accepts `rule_add` and `rule_remove`; accepts `add` and `change` with `via_rule` and the grant, as today |
| `GET /vaults/{v}/pending-grants` | §5.4 |
| `GET /vaults/{v}/rules` | Display data for live rules: `{ rule_id, group_dn, group_name, role, scope, matching_users }` |
| `GET /vaults/{v}/members` | Each member adds `via_rule` (rule id or null) and `removed_reason` |
| `GET /stream` | Adds `{ "pending_grants": v }` |

`Halo-Api` major becomes 3 (rule kinds would fail a slice 3 app's replay).

### 5.8 Web admin

- **Group rules** page: every live rule with vault short id, owner, group name and DN, role, scope ("All", "None", "3 credentials"), matching users, members via the rule. **Delete** (confirmation) marks the rule `admin_removed` server-side: no new pending grants, its rule-managed members are cut off as in §5.5, and a Manager's app signs `rule_remove` (with the needed `remove` / `change` entries) at its next rotation or open.
- The vault page shows each member's "via *group*" and the vault's rules.

## 6. LDAP settings and the web admin

### 6.1 Settings

| Field | Default (AD preset / generic preset) |
|---|---|
| Enabled | off |
| URLs | one or more `ldaps://` or `ldap://` URLs, tried in order |
| Security | `ldaps` → TLS; `ldap` → **StartTLS** (required) unless **Allow unencrypted** is on |
| Custom CA | none; PEM, one or more certificates. **Trust only this CA** off (system roots plus these) |
| Bind DN, bind password | — |
| Preset | Active Directory / Generic LDAP; fills the fields below, which stay editable |
| User base | — |
| User filter | `(&(objectCategory=person)(objectClass=user))` / `(objectClass=inetOrgPerson)` |
| Username attribute | `sAMAccountName` / `uid` |
| Id attribute | `objectGUID` / `entryUUID` |
| Disabled filter | `(userAccountControl:1.2.840.113556.1.4.803:=2)` / empty (never disabled) |
| Group base | — (defaults to the user base) |
| Membership filter | §4.3 |
| Group name attribute | `cn` |
| Required group | none |
| Admin group | none |
| Provisioning | Automatic / Only users an admin added |
| Require TOTP | on |

Directory sync interval sits with the other sessions settings (§4.4).

### 6.2 Connections and TLS

- TLS uses rustls with ring, through a `ClientConfig` `server-ldap` builds: the container's system roots (`ca-certificates`) plus the custom CA, or the custom CA alone. The hostname is always verified; there is no "skip verification".
- Plain `ldap://` without StartTLS needs Allow unencrypted, and the LDAP page then shows a red "Passwords cross the network in clear" banner.
- Connect timeout 5 s, operation timeout 10 s. Up to 4 pooled service connections, dropped on any error; user binds always use their own connection.
- With several URLs, a connection or TLS failure tries the next; a bind or search error does not.

### 6.3 LDAP page (`/admin/ldap`)

- The settings form. The bind password field is empty with "(unchanged)"; saving an empty field keeps the stored one. Saving with **Enabled** on runs Test connection first and refuses to enable a source that fails it.
- **Test connection** with an optional test username. Steps, each with ✓/✗, time and error text:
  1. connect and TLS (certificate subject, issuer, expiry);
  2. service bind;
  3. user base readable;
  4. the test user: found, DN, `directory_id`, disabled or not, groups, would be allowed, would be admin;
  5. group search returns results.
  Nothing is saved. The test user's password is never asked for.
- **Sync** panel: last run, outcome, counts (checked, disabled, re-enabled, gone, pending grants, removals), the paused brake's confirmation, **Sync now**.

### 6.4 Users page

- A **Source** column (Local / LDAP) and badges: "Disabled by directory", "Gone from directory", "Admin from directory".
- **Add directory user** (when provisioning is "Only users an admin added"): search by username prefix through the service account, add creates the Halo user linked by `directory_id`.
- For directory users: Reset TOTP, Sign out all devices, Disable / Enable (an admin's disable sticks), Make / remove admin, Delete. No invite or password actions.

## 7. Client

### 7.1 `sync-http` and `ffi`

- **Sign-in:** `ServerAccount` sign-in returns an outcome: signed in, `TotpRequired`, or `TotpEnrolment { secret, uri, token }`; `enrolTotp(token, code)` finishes. The account stores `source`.
- **Rules:** `VaultMembers` gains `rules()`, `searchGroups(q)`, `addRule(group, role, scope)`, `removeRule(id)`. Adding a Selected rule runs §6.3 of slice 3 first where the CAK is still derived, as a Selected `add` does.
- **Fulfilment:** on `pending_grants`, on unlock, and after each sync of a vault the device manages, the app fetches pending grants and, per user: pins keys (stops on a mismatch, which shows as Key changed), seals the VK and CAK or CKs, signs `add` or `change` with `via_rule`, and posts it. `log_conflict` refetches and retries; another Manager fulfilling first is not an error.
- **Removals** use slice 3's rotation unchanged; the departed member's `removed_reason` is display only.
- **Checks:** before signing a fulfilment, the app checks the pending grant's role and scope against the rules in the verified log and the user's other rule-managed state; a pending grant naming no live rule, a Manager role, or a scope wider than the rules is refused and reported.

### 7.2 App

- **Sign-in sheet:** username and password; the code field appears after `totp_required`. **Set up two-factor** screen on `TotpEnrolment`: QR, the secret with a copy button, a code field.
- **Server Account:** no Change Password for directory accounts; a "Signed in with your directory account" line.
- **Members ▸ Directory groups** (Managers): list of rules (group, role, scope, matching users); **Add Group Rule…**: group search, role (Viewer, Editor), scope (All, None, Selected with the credential checklist); swipe or button to remove. A short help line states §5.6.
- **Member list:** "via *group*" under rule-managed members.
- **Status:** "Adding *n* members from groups…" while fulfilment runs.
- `refresh` answering `directory_unavailable` shows the server's vaults as "Can't reach the directory", not signed out.

## 8. Errors

In addition to the slice 2 and 3 tables:

| Situation | Behavior |
|---|---|
| Directory unreachable at sign-in | 503 `directory_unavailable`: "Can't reach the directory. Try again later." |
| Directory unreachable at refresh | 503 `directory_unavailable`; device stays signed in and retries with backoff |
| LDAP source disabled for a directory user | Sign-in `invalid_credentials`; refresh `directory_disabled` and sign-out |
| Directory user, password change | 409 `password_managed_by_directory` |
| TOTP needed / not enrolled | 401 `totp_required` / `totp_enrolment_required` |
| Enrolment token expired or used | 401 `enrolment_expired`; sign in again |
| Sync error | Nothing applied; error on the LDAP page; next run retries |
| Sync brake | Paused with a count until an admin applies or keeps it paused |
| Pending grant the rules don't support | Not signed; reported in the app's member list as "Group grant refused" |
| Last admin would lose admin or be disabled by the directory | Kept; warning on the LDAP page |
| Group search without a directory | 404 `no_directory` |

## 9. Testing

### 9.1 `ldap-testserver`

- Built on `ldap3_proto` and tokio, like the other `*-testserver` crates. Simple bind, search (equality, presence, substring, and/or/not, the AD in-chain extensible match and the bit-and match on `userAccountControl`), the paged results control, StartTLS and LDAPS with a test CA from rcgen, and `size limit`.
- Profiles: **AD** (`sAMAccountName`, `objectGUID` as 16 bytes, `userAccountControl`, `memberOf`, nested groups, `objectCategory`) and **generic** (`uid`, `entryUUID`, `groupOfNames`).
- A handle lets a test add, disable, rename, delete and move users between groups while the server runs, stop answering (unreachable), and count binds.
- Seed data: `dana`, `eli` and `fay` (password `directory-pass`), groups `halo-users` (all three), `halo-ops` (dana, eli, nested through `ops-inner` for eli), `halo-admins` (fay).

### 9.2 Tests

| Area | Tests |
|---|---|
| `server-ldap` | Filter escaping and DN normalising; each preset against both profiles; LDAPS, StartTLS, plain refused without the switch, wrong CA refused, custom-CA-only; failover across URLs; timeouts; Test connection steps |
| `vault-log` | Rule entries round trip; refused: a non-Manager signs a rule, a Manager rule, `via_rule` naming a removed or unknown rule, `via_rule` with a role or scope that isn't the rules' result, a reused rule id |
| `server` | Sign-in: automatic and admin-added provisioning, required group, name clash with a local user, empty password, rename, TOTP off / required / enrolment / enrolment expiry, throttling of directory failures. Refresh re-check: disable, gone, out of group, `directory_unavailable`, `directory_disabled`. Sync: each §4.1 outcome, re-enable only `directory` disables, admin group and last-admin rule, the brake, all-or-nothing. Rules: append rules, pending grants appear and clear, several rules' strongest result, leaving the group cuts off and sets `rotation_due`, narrowing, admin rule delete. Migration v4 of a slice 3 database |
| Web admin | Snapshots of the LDAP page, Test connection results, Users with sources and badges, Group rules; bind password never rendered; CSRF on every form; enabling refused when the test fails; directory admin TOTP enrolment page |
| `sync-http` end to end | A Manager's app fulfils a pending grant for a directory user who just set up a key pair; a member leaving the group is rotated out and opens nothing new; a weaker rule leaving narrows; two Managers racing to fulfil |
| Malicious server | A pending grant with no live rule, with a Manager role, or with a wider scope is refused; a `rule_remove`d rule served again as live fails replay |
| `test-halo-server` | Starts an embedded `ldap-testserver` (AD profile, StartTLS with its test CA) and enables the source with Require TOTP on, automatic provisioning and required group `halo-users`. The code port serves directory users' codes too |
| App UI tests | `dana` signs in, enrols TOTP in the app, sets up a key pair; `ada` adds a rule for `halo-ops` as Viewer with None to a vault; `dana` sees the vault; Change Password is absent for `dana` |
| Manual | §11 |

## 10. Plans

| Plan | Covers | Needs |
|---|---|---|
| **L1: directory crates and log** | `ldap-testserver`, `server-ldap`, `vault-log` rule kinds and `via_rule` | — |
| **L2: server** | Migration v4, settings, directory sign-in and enrolment, refresh re-check, sync task, pending grants, API, web admin pages, `test-halo-server` directory | L1 |
| **L3: client** | `sync-http` and `ffi`: two-step sign-in and enrolment, rules, fulfilment and its checks, malicious-server tests | L1 (end-to-end tests need L2) |
| **L4: app** | Sign-in code field and enrolment screen, Directory groups, badges, status, UI tests | L3 |

L2 and L3 can run in parallel.

## 11. Manual checklist

Run once before release against a real Active Directory, with the server behind Nginx Proxy Manager:

- **LDAPS with an internal CA:** configure `ldaps://dc.example:636`, paste the internal CA, Test connection with a real username: every step passes and shows the user's groups, including a nested one. Remove the CA: step 1 fails with a certificate error. Switch to `ldap://` with StartTLS: passes.
- **Sign-in:** a directory user signs in on the Mac, enrols TOTP in the app, sets up a key pair. Change their password in AD: the old one stops working, the new one signs in on the iPhone, and the Halo passphrase still unlocks the key pair.
- **Disable in AD:** disable the user; within the re-check interval the Mac's server vaults lock with "Sign in again" and the web admin shows "Disabled by directory". Enable them in AD and Sync now: the account is enabled again.
- **Group rule:** a Manager adds a rule for an AD group; add a user to that group in AD and Sync now; within a minute of the Manager's app being open the user sees the vault. Remove them from the group, Sync now: the vault shows "Access removed" for them and the Manager's app rotates keys.
- **Admin group:** a member of the admin group signs in to the web admin (with TOTP enrolment on first visit); removing them from the group removes admin at the next sync.

## 12. Changes made while planning and building L1–L4

Plan L1 (directory crates and log):

- **`via_rules` is a list of rule ids, not one id.** Replay checks that an `add` or `change` with rules gives exactly the strongest result (§5.3) of the rules it names, so the log checks several rules without knowing anyone's groups.
- **Rules hold credential ids only, no CK commitments;** the `add` or `change` that fulfils a Selected rule carries them. Commitments in a rule would go stale at every rotation.
- **Kinds 6 and 7** are `rule_add` and `rule_remove`; **kinds 8 and 9** carry `add` and `change` with rules, so entries without rules keep their slice 3 bytes.
- **A removed rule leaves its members in the log;** the server cuts them off and a rotation removes them, or a `change` re-grants them.
- **`Selected` with no ids beats `None`** in the strongest result.
- **No paged-results control.** Users are looked up by id in OR filters of at most 50; a directory's own size limit is an error, never a partial answer.
- **An account AD has disabled can't bind,** so it fails as wrong credentials. Any refused bind other than "busy" or "unavailable" counts as wrong credentials.
- **Test connection shows the certificate** for LDAPS and StartTLS, through a verifier that delegates every check to rustls's WebPKI verifier. Group search depends only on the connection and the service bind.

Plan L2 (server):

- **One TOTP flow for everyone:** an empty code answers `totp_required` for local users too and isn't counted as a failure. The web admin asks for the code in a second step.
- **Any directory failure at sign-in** (unreachable, TLS, refused service bind, protocol error) is 503 `directory_unavailable`, logged.
- **Refresh re-check:** `directory_disabled` only when the stored settings are off; enabled but unusable settings give 503 and sign no one out. A `directory_checked_at` in the future counts as stale.
- **The admin group is authoritative:** a group admin can't be demoted in the web admin, which says to remove them from the group; "Make admin by hand" hands the flag to Halo. The directory never removes or disables the last enabled admin, and clearing the admin group changes nobody.
- **The sync brake also counts newly disabled users,** so a wrong required group can't disable everyone. The sync survives panics and discards a run whose settings changed under it.
- **Narrowing a rule-managed member:** a narrower scope departs the member (reason `directory`) and leaves a pending grant for the narrower result; a narrower role alone updates the server's grant at once and leaves a pending `change`.
- **Manual removals stick:** a Manager's `remove`, a member leaving, or an administrator's removal records a rule exclusion (migration v5). The user isn't offered again until they stop matching every rule of the vault, or a Manager adds them by hand.
- **Fulfilment is checked at append:** an `add` or `change` with rules must name exactly the live rules the user matches and carry their result, for an eligible, non-excluded user; otherwise 403 and nothing is written.
- **Pending grants are recomputed** wherever they can change: append, leave, rotation commit, sync, directory sign-in and refresh (when groups or the account changed), key pair upload, the web admin's disable, enable and delete of a user, rule deletion.
- **The LDAP form needs the password re-typed** whenever URLs, bind DN, TLS or CA settings differ from the stored ones, so the stored or environment password never reaches a server the admin just typed. With `HALO_LDAP_BIND_PASSWORD` set, the typed one must equal it.
- **Final review fixes:** `pending_grants` events go to the vault's Managers only. `/directory/groups` answers 403 for non-Managers and 503 `directory_unavailable`. `/vaults/{v}/rules` adds `admin_removed` and serves DNs normalised (lower case). Reset TOTP also revokes the user's devices and admin sessions. A refresh with the source switched off signs the device out (stream reason `revoked`). The web sign-in shows the enrolment page to non-admin directory users and refuses them before storing anything. A sync applies only answers newer than each user's last per-user check (a sign-in or refresh during a long lookup wins). With `HALO_LDAP_BIND_PASSWORD` set, the typed password is needed for any change of target on every save, enabled or not, so a later test or enable with an empty field can't send it to an unconfirmed server. A rotation commit's entries may not carry `via_rules`; `rules::recompute` returns early for vaults with no rule activity; a directory name that isn't a valid Halo username is logged at warn and flagged in Test connection's test-user step.
- **`test-halo-server`'s code port** also answers for a named user (`dana\n`) and her pending enrolment.

Plan L3 (client):

- **The registry remembers each enrolment** (a hash of the token, its server and the username that signed in; the last 8, for 10 minutes); `enrolTotpOnServer` takes no username.
- **New statuses and errors:** `ErrorKind.directoryUnavailable` at sign-in; `ServerStatus.directoryUnavailable` at renewal; a refresh 503 starts a cool-down so callers don't hammer the directory.
- **Rules an administrator removed** are signed out by a Manager's device at unlock on the server's word (bounded to removing rules) and announced with `groupRulesRemovedByAdmin`. Exact duplicate rules are refused; a rule without a name takes its group's first RDN value.
- **Fulfilment** runs in debounced passes on Halo's own thread (pending-grants event, unlock, sync, reconnect, end of a rotation; routine triggers skip an unchanged log). A key is pinned only after every other check. Refusal reasons are fixed client texts, at most five notices per pass. New listener methods: `groupGrantsProgress`, `groupGrantRefused`, `membersLeftGroups`.
- **An enrolment survives wrong codes** (up to 5, migration v6), and the client keeps its memory of the token on a wrong code or a network failure, so the person retypes the code instead of scanning a new QR code.

Plan L4 (app):

- **The code field appears only after the server asks for one,** for every account.
- **Group notices:** "Adding *n* members from groups…" (banner), refused grants, members who left their groups, rules an administrator removed; at most 10 per vault.
- **Editing a rule-managed member by hand** asks first: it makes them a manual member.

Known limits, in addition to §5.6:

- **First enrolment:** whoever holds a directory user's password before that user's first sign-in can set up the user's authenticator. The web admin's Reset TOTP reopens this window. It is the same exposure as an unused invite link for a local account.
- **Throttle keys use the typed username.**
- **A directory-disabled or gone last enabled admin keeps working** (the last-admin rule) until another admin exists.
- **§5.6 in effect lets the server operator read any vault with a live rule** at that rule's scope, by claiming a never-seen user is in the group.
- **Never-seen users** a ruled group admits are pinned on first use; they get exactly that rule's access, never more and never Manager.
