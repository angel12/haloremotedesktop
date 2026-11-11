# Running the Halo server

The Halo server keeps server vaults in sync between your devices. It runs as one Docker container
(`linux/amd64`) with its data in a `/data` volume, behind a reverse proxy that terminates HTTPS.
For the proxy, see [nginx-proxy-manager.md](nginx-proxy-manager.md).

## Run it with Docker Compose

1. Copy [`docker-compose.example.yml`](../../docker-compose.example.yml) to `docker-compose.yml` and
   adjust it: the time zone (`TZ`), and the network your reverse proxy is on.
2. Start it:

   ```sh
   docker compose up -d
   ```

   The image is `ghcr.io/angel12/halo-server:latest`; each build is also tagged
   `<version>` (e.g. `0.1.0`) and `<version>-<commit>` (e.g. `0.1.0-1a2b3c4`), if you'd rather pin one.
3. On first start the server writes `/data/config.toml` with defaults. Set `public_url` to the
   address people and apps use, e.g. `public_url = "https://halo.example.com"`, then restart. The
   file is inside the named volume, so edit it through the running container (the image has
   `sed`, and runs as the user that owns the file):

   ```sh
   docker compose exec halo sed -i 's|^public_url = .*|public_url = "https://halo.example.com"|' /data/config.toml
   docker compose exec halo cat /data/config.toml
   docker compose restart halo
   ```

   The `sed` command replaces only the uncommented `public_url = …` line the server wrote; check
   with `cat` that it now reads `public_url = "https://halo.example.com"`. Other settings are
   edited the same way (see [Configuration](#configuration)). Compose names the volume after the
   project, so `docker volume ls` lists it as `<project>_halo-data` (e.g. `halo_halo-data` for a
   `docker-compose.yml` in a folder named `halo`); you only need that name to reach the files
   without the container. With a bind mount instead, edit `config.toml` in that folder on the host.

   Invite and setup links are built from `public_url`, so set it **before** opening the setup link:
   the link logged on the very first start points at `http://localhost:8080`. Each start logs a new
   link and the old one stops working, so use the one from after the restart.

The image runs as uid 10001. A named volume (as in the example) gets the right owner by itself; a
bind mount must be writable by that user (`sudo chown 10001:10001 ./halo-data`).

## First-run setup

Once `public_url` is set and the server restarted (see above), take the setup link from the log.
Until an admin exists, the server logs a new single-use setup link at every start:

```sh
docker compose logs halo | grep "No admin yet"
```

```
No admin yet. Create one at https://halo.example.com/admin/setup?token=…
```

Open it, choose the admin's username and password, scan the QR code with an authenticator app and
type a code to confirm. The link stops working once an admin exists. Each authenticator code
works once, so the first sign-in needs the next code your app shows, not the one used for setup.
The web admin is at
`<public_url>/admin`; every account, admins included, signs in with a password and an
authenticator code.

From the admin you add users (each gets a 7-day invite link to choose a password and set up an
authenticator), manage devices and vaults, and change the session settings.

## Configuration

`/data/config.toml` (restart after editing). It lives in the data volume; change a setting with
`sed` through the container, matching the line the server wrote, for example:

```sh
docker compose exec halo sed -i 's|^trusted_proxies = .*|trusted_proxies = ["172.20.0.0/16"]|' /data/config.toml
docker compose restart halo
```

The commented-out `# tls_cert = …` and `# tls_key = …` lines are examples: to use them, replace
the whole line including the `# ` (e.g. `'s|^# tls_cert = .*|tls_cert = "/data/cert.pem"|'`).

| Setting | Default | Meaning |
|---|---|---|
| `public_url` | `http://localhost:8080` | The address people and apps use; required for invite and setup links |
| `listen` | `0.0.0.0:8080` | Where the server listens inside the container |
| `trusted_proxies` | `["172.16.0.0/12"]` | Proxies whose `X-Forwarded-For` / `X-Real-IP` are believed (for sign-in throttling and the device list). Narrow it to your proxy's network |
| `backup_keep` | `7` | How many nightly backups to keep |
| `backup_hour` | `3` | The hour (0–23) of the nightly backup, in the container's time zone |
| `tls_cert`, `tls_key` | unset | Optional built-in TLS; normally the proxy does TLS |

### Directory (LDAP / Active Directory) sign-in

Set it up on the web admin's **Directory** page (`/admin/ldap`); the settings live in the database,
not in `config.toml`. The service account's bind password is stored in the database unless you set
the environment variable `HALO_LDAP_BIND_PASSWORD` (for example under `environment:` in the compose
file). When it is set, it overrides the stored password, is never written to the database, and the
page asks you to type it again whenever you point the service account at a different server, bind DN
or CA (so it can't be sent somewhere you haven't confirmed). The container trusts the system CA
roots, so a publicly signed LDAPS or StartTLS server works; for a private CA, paste its certificate
on the page. After setting up, walk through the manual checklist in the design spec
(`docs/superpowers/specs/2026-11-10-halo-server-ldap-design.md`, section 11).

## Time zone

The nightly backup runs at `backup_hour` in the container's local time, which is UTC unless you set
`TZ` (e.g. `TZ=Europe/London` in the compose file). The web admin shows times in UTC.

## Backups

- Every night at `backup_hour` the server writes a consistent copy of the database to
  `/data/backups/halo-YYYYMMDD-HHMMSS.db` and keeps the newest `backup_keep`.
- **Server settings → Backups → Back up now** in the web admin makes one at any time.
- From the command line, while the server runs:

  ```sh
  docker compose exec halo halo-server backup /data/backups/manual.db
  ```

Backups include the audit log and the recovery tables (the recovery key, Recovery admins' sealed
copies of the seed, recovery requests, escrow and pending recovers), so a restore brings them back
too.

**Keep backups private.** They contain users' password hashes and authenticator (TOTP) secrets as
well as the encrypted vaults. **They also contain the directory service account's bind password**
unless you supply it with `HALO_LDAP_BIND_PASSWORD`, in which case it is not in the database or its
backups. The server writes them readable by its own user only (mode 0600);
keep any copies you take just as private.

### Restoring a backup

Restore only with `halo-server restore`, with the server stopped:

```sh
docker compose stop halo
docker compose run --rm halo restore /data/backups/halo-20261108-030000.db
docker compose start halo
```

`restore` checks the file, copies it over `/data/halo.db` (first folding the old `halo.db-wal` into
the database, then removing it and `halo.db-shm`) and gives the restored data a new *store epoch*. Every app that syncs with the server
notices the new epoch, pulls everything again and sends back what the backup lacks, so changes made
after the backup aren't lost as long as some device still has them. Don't copy a backup over
`halo.db` by hand: the epoch wouldn't change, and devices that had seen changes past the backup
could miss some of them for good.

`restore` refuses to run while a server answers on this container's port, and while anything else
has `halo.db` open, a server in another container sharing the volume included ("A Halo server is
still using the database. Stop it first (docker compose stop halo), then run restore again."); it
then changes nothing. The second check relies on SQLite's file locks, which work between containers
on one Docker host but not over every network file system. Still, always stop the `halo` service
first, as above: the checks are a safety net, not the procedure. To restore a backup kept outside the volume, mount it into the container for the run, e.g.
`docker compose run --rm -v "$PWD/halo-20261108-030000.db:/restore.db:ro" halo restore /restore.db`;
the file must be readable by uid 10001.

## The audit log

The server records who did what: sign-ins (and failed ones), device sign-outs, admin actions on
users, vaults and settings, membership and role changes, rotations, recovery, directory sync, and
backups. Each event is written in the same database transaction as the change it describes. It
never holds a password, a code, a key or a vault's contents.

- **Audit page** (`/admin/audit`): newest first, with filters for time, event, user and vault; a row
  expands to its details. **Download CSV** and **Download JSON Lines** export the current filters
  (each export is itself an event).
- **Verify chain** on that page, or `halo-server audit verify` on the command line (the server may be
  running or not), recomputes every event's hash. It prints `audit log intact: <n> events` or `audit log empty` and exits 0, or
  `audit log broken at event <seq>` and exits 1:

  ```sh
  docker compose exec halo halo-server audit verify
  ```

- **Retention:** **Server settings → Audit → Keep events for** (365 days by default; 30 days to
  Forever). The nightly job deletes older events and records the cut as `audit.pruned`, so the
  chain still verifies from the remaining events.
- Users see their own recent activity in the app (Account Activity).

### Collecting the audit log outside the database

Every committed event is also written to the server's standard output as one JSON line, whatever
the log level:

```
{"halo_audit":{"seq":1234,"time":1789000000,"event":"signin.ok", ... "hash":"…"}}
```

Collect these lines with Docker's log driver, for example `json-file` with rotation you size
yourself, or `syslog`, `fluentd`, `gelf` or `journald` to ship them off the host. Filter on the
`halo_audit` key. A crash between a commit and its line can lose that line: on start the writer begins at the
newest row (only this boot's migration or restore events are echoed), so a lost line is not
reprinted. The table (Verify chain, `audit verify`, the exports) is the complete record; the stdout
copy is the independent check on it.

### What the audit log can and cannot prove

- The chain is **unkeyed** (SHA-256 only). Someone who can write to the database can alter events
  and recompute the chain, and `audit verify` will pass. The stdout copy, kept somewhere that person
  cannot reach, is the check.
- Cutting off the **newest** rows is invisible to `audit verify` and shows only against the stdout
  copy. Deleting older rows, or changing any row, breaks the chain.
- **A restore leaves a gap.** Restoring a backup removes the events after the backup; the server
  records `server.restored` in the restored database, and the stdout copy still has the lost events.
  Keep the stdout copy at least as long as your backups.
- Event times come from the server's clock.

## Recovery

Recovery lets an organisation get a person's or a vault's data back when keys are lost. It is off
until you set it up, and what an admin can do is limited by design.

- **Recovery admins** are people (admins who have signed in to the app at least once, so they have a
  key pair) who hold the recovery key. Make one with **Users → Make Recovery admin**; you may make
  yourself one. Having at least two is advisable: the app warns when only one is left.
- **Setting up:** the first Recovery admin opens the app, which creates the recovery key and shows
  the **break-glass code** (11 groups of 5 characters). The server stores only the public half. Every
  later Recovery admin is shown as "waiting" until an existing one confirms them in the app, which
  seals the recovery seed to them.
- **The break-glass code** is the whole recovery key. Print it and keep it where a second person
  can reach it if the Recovery admins can't, for example in a safe. Anyone holding it, together with
  a signed-in device, can recover vaults, and using it is recorded as `recovery.break_glass_used`.
  It is never sent to the server.
- **Replacing the key:** after you remove a Recovery admin (or the code may have leaked), a Recovery
  admin chooses **Replace the recovery key** in the app. Vaults that use the old key are moved to
  the new one as their Managers or holders next sign in; remaining holders must confirm again.
  Removing a holder only prompts you to consider replacing: the removed person's old copy of the
  seed still opens whatever was escrowed to the old key.
- **Reset keys** (Users → Reset keys…, type the username): for a stolen device or an account with
  lost keys. It signs the person's devices out, denies their open recovery requests, marks their
  keys replaced, and lets them recover their access with a recovery request from a new device.
  Approval is refused for a signed-out device or a disabled user.
- **What admins can do:** make or remove Recovery admins, reset a user's keys, deny a request, and
  (only while the server has no recovery key) approve one. **What they cannot do:** read a vault,
  open the recovery seed, or recover a vault without a holder or the break-glass code. A holder
  cannot approve their own request. A recovery that no holder signed (approved by an admin) goes to
  the vault's Managers.

## Lost admin access: `reset-admin`

If an admin loses their password or authenticator, run:

```sh
docker compose exec halo halo-server reset-admin <username>
```

It prints a link, valid for 24 hours, that sets a new password and authenticator for that admin,
ends their admin sessions, signs out their devices and enables the account if it was disabled. It
works while the server is running.

## Health

The image's `HEALTHCHECK` runs `halo-server healthcheck`, which asks the running server for
`GET /healthz`; `docker compose ps` shows the result.

## Upgrading

```sh
docker compose pull
docker compose up -d
```

The database is migrated on start. Take a backup first (**Back up now**) so you can go back: copy
`/data/backups` somewhere safe. To downgrade, set the older image's tag in `docker-compose.yml`,
then restore the backup with it (see [Restoring a backup](#restoring-a-backup); `docker compose run`
uses the compose file's image) and start it. An older server refuses to open a database a newer one
has migrated; `restore` leaves the backup's schema as it is.

### Upgrading to the directory sign-in release

- The server API is now version 3. Apps older than this release stop syncing and show "Update
  Halo" until they are updated.
- The migrations to schema v4-v6 are one-way: an older (slice 3) image cannot open the upgraded
  database. To go back, restore a backup taken before the upgrade with `halo-server restore`
  (see above) under the older image.
- After upgrading, see the **Directory** page (`/admin/ldap`) and the manual checklist (design spec,
  section 11) to turn the directory source on.
