# Web admin HTML snapshots

Golden files for the web admin pages, one per page state. The tests in
`src/web/snapshots.rs` render each askama template with fixed data (a fixed
TOTP secret, CSRF token, ids and times) and compare the output byte for byte.

After an intended change to a template, regenerate them and review the diff:

```sh
HALO_UPDATE_SNAPSHOTS=1 cargo test -p halo-server --lib web::snapshots
git diff crates/server/tests/snapshots
```
