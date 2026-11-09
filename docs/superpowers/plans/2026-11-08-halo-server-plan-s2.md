# Halo Server Core — Plan S2: web admin and Docker

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the web admin at `/admin`, the public invite page, the Docker image, the CI job that pushes it to Gitea's registry, and the server guides:
- first-run setup, admin sign-in (password + TOTP), admin sessions and CSRF;
- the Users, Devices, Vaults and Server settings pages, and the reset-admin page;
- the invite page with its TOTP QR code;
- `halo-server serve` with the admin mounted, a `healthcheck` subcommand, the Dockerfile and a compose example;
- the CI `docker` job, `docs/server/README.md` and `docs/server/nginx-proxy-manager.md`.

**Architecture:** a `web` module in the `halo-server` crate.
- askama templates are compiled into the binary.
- Every page is a plain full page load. The only script is a hand-written `admin.js`, which handles the copy button and confirmations on signed-in pages.
- Extractors enforce authentication and CSRF, so a handler can't forget them:
  - `AdminAuth` for signed-in pages;
  - `AdminPost<T>` for signed-in forms;
  - `PublicPost<T>`, a double-submit token, for the sign-in, setup and invite forms.
- Actions redirect after posting. One-time results, such as a new invite link, are held in memory for the admin session and shown once.
- The handlers call S1's `halo_server::admin` services and `check_sign_in`. S1 does no authorisation itself.

**Tech Stack:** askama, qrcode (SVG, no image features), axum 0.8; Docker multi-stage on `rust:1.94.0-slim-bookworm` and `debian:bookworm-slim`.

**Spec:** `docs/superpowers/specs/2026-11-08-halo-server-core-design.md`: §3.1, §4, §6, and the web admin and CI rows of §7.

**Builds on:** the result of Plan S1.

**Provenance:** every diff in this plan was written and run before the plan, in a throwaway checkout of S1's result, one task per commit, with the gate passing after each.
- `cargo test --workspace` totals after each task: 1223, 1237, 1247, 1249 and 1249 (1199 before). Task 5's check is in the policy script.
- An independent review found no critical issues and four important ones. Three came from htmx's boosted navigation:
  - error pages weren't shown;
  - the copy button was dead after sign-in;
  - pages holding TOTP secrets and invite links were copied into browser storage.
  
  The fourth was admins able to lock themselves out. All four, and the eleven minor findings, were fixed inside their tasks and the gate re-run on every commit.
- The image was built and run on arm64: it reports healthy, runs as uid 10001 and logs the setup link. **Not run:** the `linux/amd64` build and the CI `docker` job.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`. The policy script now also checks that the Dockerfile's `FROM rust:` matches it.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (commit `Cargo.lock` with the task that adds dependencies)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (unchanged: nothing here is linked into `halo-ffi`)
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing.
- **Snapshots:** page snapshots live in `crates/server/tests/snapshots/`. They embed the stylesheet's content hash, so a CSS change means running `HALO_UPDATE_SNAPSHOTS=1 cargo test -p halo-server --lib web::snapshots`.
- **Security:**
  - Every `/admin` route needs a signed-in admin, and every POST checks CSRF.
  - Templates auto-escape; the generated QR SVG is the only `|safe`.
  - No tokens, passwords or TOTP secrets are logged or stored unhashed.
- **CI secrets:** the `docker` job reads `REGISTRY_TOKEN`, a Gitea token for `spencer` with package write access, and needs the Docker CLI and socket inside the runner's job container. Both are set up on the Gitea and runner side.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **No htmx.** The spec says "askama templates and htmx". Boosted htmx forms dropped every 4xx page, broke the copy button and cached sensitive pages in browser storage. Once boosting was removed, htmx's only use was confirmations, which `admin.js` now handles.
  - The CSP is `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'`.
  - Pages also send `no-store`, `DENY`, `nosniff` and `no-referrer`.
  - Asset URLs carry a content hash (Tasks 1, 4).
- **Actions redirect after posting.** One-time messages are held in memory per admin session, never in the database, because invite links contain tokens and tokens are stored only as hashes. A restart loses an unread message, and you re-issue the invite. Public forms re-render with a 4xx on rejection (Tasks 1, 2).
- **Cookies are named `__Host-halo_admin` and `__Host-halo_form`** when Secure applies. The prefix and Secure are dropped only for `http://localhost` (Task 1).
- **Signing in ends the session the browser already had.** Expired admin sessions are swept nightly (Task 1).
- **Setup and reset end on a "done" page** saying to sign in with the next code. Setup no longer signs the admin in. A reset says the admin's devices were signed out and the account re-enabled (Task 1).
- **Self-protection:** from the web admin an admin can't re-issue their own invite, or disable, demote or delete themselves. S1's `reissue_invite` refuses the last enabled admin; that change lives in Task 2 because S1 is final (Task 2).
- **Times show in UTC,** and a vault's short id is its first 8 hex digits (Task 3).
- **Image tags are `latest`, `<version>` and `<version>-<sha7>`.** CI builds with `--pull` in a `docker-main` concurrency group. Base images stay tag-pinned so `--pull` brings security updates (Task 5).
- **`halo-server healthcheck`** does a raw `GET /healthz` to the listen address, so the image needs no curl (Task 4).
- **The `/invite/done?user=` page shows whatever name is in the query.** It is escaped, so this allows content spoofing only, which is accepted.

---


### Task 1: Web admin sessions, CSRF, sign-in and first-run setup

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/server/Cargo.toml`
- Modify: `crates/server/src/backup.rs`
- Modify: `crates/server/src/lib.rs`
- Modify: `crates/server/src/store/admin_sessions.rs`
- Modify: `crates/server/src/store/mod.rs`
- Modify: `crates/server/src/testing.rs`
- Create: `crates/server/src/web/mod.rs`
- Create: `crates/server/src/web/qr.rs`
- Create: `crates/server/src/web/session.rs`
- Create: `crates/server/src/web/setup.rs`
- Create: `crates/server/src/web/snapshots.rs`
- Create: `crates/server/static/admin.css`
- Create: `crates/server/templates/message.html`
- Create: `crates/server/templates/public.html`
- Create: `crates/server/templates/setup.html`
- Create: `crates/server/templates/signin.html`
- Create: `crates/server/templates/totp_fields.html`
- Create: `crates/server/tests/common/browser.rs`
- Modify: `crates/server/tests/common/mod.rs`
- Create: `crates/server/tests/snapshots/README.md`
- Create: `crates/server/tests/snapshots/message.html`
- Create: `crates/server/tests/snapshots/setup_done.html`
- Create: `crates/server/tests/snapshots/setup_done_reset.html`
- Create: `crates/server/tests/snapshots/setup_first_admin.html`
- Create: `crates/server/tests/snapshots/setup_reset_admin.html`
- Create: `crates/server/tests/snapshots/signin.html`
- Create: `crates/server/tests/snapshots/signin_error.html`
- Create: `crates/server/tests/web_session.rs`

**Interfaces:**
- Consumes: halo_server::admin::{ensure_setup_link, check_setup_token, complete_setup, reset_admin_link, SetupTarget, AdminError}; halo_server::signin::{check_sign_in (async: `check_sign_in(&AppState, ip, username, password, totp).await -> Result<SignInCheck, StoreError>`, called outside Db::run), check_key, fail_key, invite_ip_key, SignInCheck}; halo_server::store::{create_admin_session, get_admin_session, touch_admin_session, delete_admin_session, get_user, AdminSession, User}; halo_server_auth::{new_token, hash_token, TokenHash, TotpSecret, otpauth_uri, SIGN_IN_BACKOFF}; halo_server::api::extract::ClientIp; halo_server::testing::TestServer. Produces: `pub mod halo_server::web` with `pub fn router() -> axum::Router<AppState>` (routes /admin, /admin/signin GET+POST, /admin/signout POST, /admin/setup GET+POST, /admin/setup/done GET (`?reset=1` for a reset), /admin/static/{file}, HTML 404 for /admin/{*rest}; security headers layer; CSP `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; ...`), `pub fn css_url() -> &'static str` ("/admin/static/admin.css?v=<16-hex FNV-1a of the file, computed at compile time>"), `pub fn qr_svg(text: &str) -> Option<String>`; `pub mod web::session` with `pub const ADMIN_COOKIE = "halo_admin"`, `FORM_COOKIE = "halo_form"` (base names), `HOST_PREFIX = "__Host-"`, `pub fn cookie_name(public_url: &str, base: &str) -> String` (`__Host-<base>` when Secure), `SESSION_IDLE_SECS: i64 = 1800`, `SESSION_MAX_SECS: i64 = 43200`, `SIGN_IN_PATH = "/admin/signin"`, `pub fn cookie<'a>(&'a HeaderMap, &str) -> Option<&'a str>`, `pub fn secure_cookies(public_url: &str) -> bool`, `pub async fn start_session(&AppState, Uuid) -> Result<HeaderValue, StoreError>`, `pub fn clear_session_cookie(&AppState) -> HeaderValue`, `pub async fn end_presented_session(&AppState, &HeaderMap) -> Result<(), StoreError>` (called at sign-in), `pub async fn sweep_expired_sessions(&AppState) -> Result<usize, StoreError>` (called by `backup::nightly`), store `purge_expired_admin_sessions(conn, now) -> Result<usize, StoreError>`, `pub fn form_token(&AppState, &HeaderMap) -> (String, Option<HeaderValue>)`, `pub fn with_cookie(Response, Option<HeaderValue>) -> Response`, `pub struct AdminAuth { pub user: User, pub csrf: String, .. }` (FromRequestParts<AppState>, rejection = 303 to sign-in) with `pub async fn end(&self, &AppState) -> Result<HeaderValue, StoreError>`, `pub struct AdminPost<T> { pub auth: AdminAuth, pub form: T }` and `pub struct PublicPost<T> { pub form: T, pub csrf: String }` (FromRequest<AppState>, 403 on CSRF mismatch), `pub struct NoFields {}`, `pub fn csrf_rejected() -> Response`. Templates public.html, signin.html, setup.html, totp_fields.html, message.html; static admin.css. No htmx: pages are plain full page loads. TestServer now serves `app_with(state, web::router())`. Deps: askama 0.16 (derive, std, urlencode), qrcode 0.14 (svg), serde_urlencoded 0.7, axum feature `form`. Cookies are Path=/ for both.

**Tests:** Integration tests (tests/web_session.rs, with a cookie-keeping test browser in tests/common/browser.rs) prove: the first-run setup link renders a QR code and key, sets the double-submit cookie, rejects mismatched passwords and a wrong TOTP code (re-offering the same key), creates the admin and redirects to a done page that says to sign in with the next code (it doesn't sign in); the setup code is then refused at sign-in and the next code signs in with an HttpOnly SameSite=Strict Path=/ cookie (no Secure on http://localhost, Max-Age 12 h); the link is single use; sign-in refuses a missing or wrong code and a wrong password alike (401), refuses non-admins (403), and is throttled (429 after 4 failures); POSTs without, with a wrong, or with the form (not session) CSRF token are refused with 403 and change nothing, while the right token signs out and kills the old cookie; sessions end after 30 min idle (each request extends) and after 12 h however busy; for an https public_url both cookies are named `__Host-…`, carry Secure, Path=/ and no Domain, and a plain-named cookie is ignored; signing in again ends the old session, and the nightly sweep deletes expired sessions; a reset-admin link resets password and TOTP, redirects to the reset done page (devices signed out, account enabled, next code), ends the admin's other sessions and the old credentials stop working; bad setup links are throttled; the stylesheet URL carries a 16-hex content hash and a year-long immutable cache; public pages have no hx-boost and no script; pages carry no-store, CSP (with img-src 'self'), X-Frame-Options DENY and no-referrer. Unit tests cover cookie parsing, the Secure rule, constant-time secret comparison, QR rendering and key grouping, error sentences, and HTML snapshots of sign-in (plain and with an escaped error), setup (first admin and reset), both setup done pages and the message page against golden files in tests/snapshots/ (HALO_UPDATE_SNAPSHOTS=1 rewrites them). Store unit test: expired and idle sessions are purged, live ones kept; cookie-name unit test for the __Host- rule.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 4353da4..3822692 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1788,6 +1788,7 @@ dependencies = [
 name = "halo-server"
 version = "0.1.0"
 dependencies = [
+ "askama",
  "axum",
  "chrono",
  "futures-util",
@@ -1796,11 +1797,13 @@ dependencies = [
  "halo-server-auth",
  "halo-tls",
  "ipnet",
+ "qrcode",
  "rcgen",
  "reqwest",
  "rusqlite",
  "serde",
  "serde_json",
+ "serde_urlencoded",
  "tempfile",
  "thiserror 2.0.21",
  "tokio",
@@ -3720,6 +3723,12 @@ dependencies = [
  "unarray",
 ]
 
+[[package]]
+name = "qrcode"
+version = "0.14.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "d68782463e408eb1e668cf6152704bd856c78c5b6417adaee3203d8f4c1fc9ec"
+
 [[package]]
 name = "quick-error"
 version = "1.2.3"
diff --git a/Cargo.toml b/Cargo.toml
index cf3e9df..8913aa4 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -85,7 +85,7 @@ des = { version = "0.8", features = ["zeroize"] }
 socket2 = { version = "0.6", features = ["all"] }
 toml = "1"
 ipnet = "2"
-axum = { version = "0.8", default-features = false, features = ["http1", "json", "query", "tokio", "ws"] }
+axum = { version = "0.8", default-features = false, features = ["form", "http1", "json", "query", "tokio", "ws"] }
 tracing = "0.1"
 reqwest = { version = "0.12", default-features = false, features = ["json"] }
 tokio-tungstenite = { version = "0.29", default-features = false, features = ["connect"] }
@@ -94,6 +94,10 @@ chrono = { version = "0.4", default-features = false, features = ["clock", "std"
 tracing-subscriber = { version = "0.3", default-features = false, features = ["fmt", "std"] }
 tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
 rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
+# Web admin: templates compiled into the binary, and TOTP QR codes as SVG.
+askama = { version = "0.16", default-features = false, features = ["derive", "std", "urlencode"] }
+qrcode = { version = "0.14", default-features = false, features = ["svg"] }
+serde_urlencoded = "0.7"
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index 244f846..ec46f79 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -29,6 +29,9 @@ tracing-subscriber.workspace = true
 chrono.workspace = true
 tokio = { workspace = true, features = ["signal"] }
 tokio-rustls.workspace = true
+askama.workspace = true
+qrcode.workspace = true
+serde_urlencoded.workspace = true
 tempfile = { workspace = true, optional = true }
 
 [features]
diff --git a/crates/server/src/backup.rs b/crates/server/src/backup.rs
index db38761..eb28859 100644
--- a/crates/server/src/backup.rs
+++ b/crates/server/src/backup.rs
@@ -184,7 +184,8 @@ fn until_next(hour: u8) -> Duration {
     (at - now).to_std().unwrap_or(Duration::from_secs(60))
 }
 
-/// Runs forever: a backup every night at `backup_hour`, keeping `backup_keep`.
+/// Runs forever: every night at `backup_hour`, removes expired admin
+/// sessions and writes a backup, keeping `backup_keep`.
 pub async fn nightly(state: AppState) {
     let (hour, keep) = (
         state.config().backup_hour,
@@ -192,6 +193,11 @@ pub async fn nightly(state: AppState) {
     );
     loop {
         tokio::time::sleep(until_next(hour)).await;
+        match crate::web::session::sweep_expired_sessions(&state).await {
+            Ok(0) => {}
+            Ok(n) => tracing::info!(sessions = n, "expired admin sessions removed"),
+            Err(e) => tracing::error!("removing expired admin sessions failed: {e}"),
+        }
         let (db, dir, now) = (
             state.db().clone(),
             state.data_dir().backups_dir(),
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index 099b059..af4fcdc 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -1,8 +1,7 @@
 //! The Halo vault server (`halo-server`): `/api/v1`, SQLite storage and
 //! migrations, token issuing, the WebSocket hub, backups and the CLI.
 //!
-//! The web admin (plan S2) builds on the store and service functions here
-//! and mounts its routes with [`app_with`].
+//! The web admin ([`web`]) is mounted next to the API with [`app_with`].
 #![forbid(unsafe_code)]
 
 pub mod admin;
@@ -21,6 +20,7 @@ pub mod store;
 #[cfg(feature = "test-support")]
 pub mod testing;
 pub mod tls;
+pub mod web;
 
 pub use api::{app, app_with};
 pub use clock::{Clock, ManualClock, SystemClock};
diff --git a/crates/server/src/store/admin_sessions.rs b/crates/server/src/store/admin_sessions.rs
index 52c965c..f14e527 100644
--- a/crates/server/src/store/admin_sessions.rs
+++ b/crates/server/src/store/admin_sessions.rs
@@ -84,6 +84,14 @@ pub fn delete_admin_session(conn: &Connection, hash: &TokenHash) -> Result<bool,
     )? == 1)
 }
 
+/// Deletes sessions past their absolute or idle expiry; returns how many.
+pub fn purge_expired_admin_sessions(conn: &Connection, now: i64) -> Result<usize, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM admin_sessions WHERE expires_at <= ?1 OR idle_at <= ?1",
+        [now],
+    )?)
+}
+
 pub fn delete_admin_sessions_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
     Ok(conn.execute("DELETE FROM admin_sessions WHERE user_id = ?1", [user_id])?)
 }
@@ -121,4 +129,23 @@ mod tests {
         assert_eq!(delete_admin_sessions_for(&conn, admin.id).unwrap(), 1);
         assert!(get_admin_session(&conn, &hash).unwrap().is_none());
     }
+
+    #[test]
+    fn expired_sessions_are_purged() {
+        let conn = test_conn();
+        let admin = create_user(&conn, "root", true, 0).unwrap();
+        let session = |expires_at, idle_at| AdminSession {
+            user_id: admin.id,
+            csrf: "c".into(),
+            expires_at,
+            idle_at,
+        };
+        create_admin_session(&conn, &hash_token("live"), &session(200, 150)).unwrap();
+        create_admin_session(&conn, &hash_token("idle"), &session(200, 100)).unwrap();
+        create_admin_session(&conn, &hash_token("old"), &session(100, 90)).unwrap();
+        assert_eq!(purge_expired_admin_sessions(&conn, 100).unwrap(), 2);
+        assert!(get_admin_session(&conn, &hash_token("live"))
+            .unwrap()
+            .is_some());
+    }
 }
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 926cea2..91b316f 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -17,7 +17,7 @@ mod vaults;
 
 pub use admin_sessions::{
     create_admin_session, delete_admin_session, delete_admin_sessions_for, get_admin_session,
-    touch_admin_session, AdminSession,
+    purge_expired_admin_sessions, touch_admin_session, AdminSession,
 };
 pub use devices::{
     access_token_owner, create_access_token, create_device, device_by_refresh,
diff --git a/crates/server/src/testing.rs b/crates/server/src/testing.rs
index b9a6f18..8fd7384 100644
--- a/crates/server/src/testing.rs
+++ b/crates/server/src/testing.rs
@@ -1,6 +1,6 @@
 //! An in-process server for tests (feature `test-support`): a temp data
 //! directory, cheap password hashing, a [`ManualClock`], and a real TCP
-//! listener on `127.0.0.1:0`.
+//! listener on `127.0.0.1:0`, serving the API and the web admin.
 //!
 //! ```ignore
 //! let server = TestServer::start().await;
@@ -20,7 +20,7 @@ use uuid::Uuid;
 
 use crate::api::stream::PING_INTERVAL;
 use crate::state::ServerParts;
-use crate::{api, serve, store, AppState, Config, DataDir, Db, ManualClock, StoreError};
+use crate::{api, serve, store, web, AppState, Config, DataDir, Db, ManualClock, StoreError};
 
 /// Where [`TestServer`]'s clock starts (2023-11-14).
 pub const TEST_EPOCH: i64 = 1_700_000_000;
@@ -75,7 +75,7 @@ impl TestServer {
             .expect("bind");
         let addr = listener.local_addr().expect("addr");
         let (tx, rx) = oneshot::channel();
-        let app = api::app(state.clone());
+        let app = api::app_with(state.clone(), web::router());
         let task = tokio::spawn(serve::serve_on(listener, app, async {
             let _ = rx.await;
         }));
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
new file mode 100644
index 0000000..d51ef1a
--- /dev/null
+++ b/crates/server/src/web/mod.rs
@@ -0,0 +1,238 @@
+//! The web admin (`/admin`) and the public invite page (`/invite/{token}`):
+//! askama templates compiled into the binary and a hand-written stylesheet.
+//! Every page is a plain full page load; no JavaScript build step.
+//!
+//! Every page under `/admin` except sign-in and setup needs an admin session
+//! ([`session::AdminAuth`]); every POST checks a CSRF token
+//! ([`session::AdminPost`] for signed-in forms, [`session::PublicPost`] for
+//! sign-in, setup and invite forms). The admin services in [`crate::admin`]
+//! do no authorisation of their own.
+
+mod qr;
+pub mod session;
+mod setup;
+#[cfg(test)]
+mod snapshots;
+
+use std::sync::LazyLock;
+
+use askama::Template;
+use axum::extract::Path;
+use axum::http::{header, HeaderName, HeaderValue, StatusCode};
+use axum::response::{IntoResponse, Redirect, Response};
+use axum::routing::{get, post};
+use axum::Router;
+
+use crate::admin::AdminError;
+use crate::{AppState, StoreError};
+
+pub use qr::qr_svg;
+pub use session::{
+    AdminAuth, AdminPost, PublicPost, ADMIN_COOKIE, FORM_COOKIE, SESSION_IDLE_SECS,
+    SESSION_MAX_SECS,
+};
+
+const ADMIN_CSS: &[u8] = include_bytes!("../../static/admin.css");
+
+/// FNV-1a, for versioning static file URLs by their contents at compile time.
+const fn fnv1a(bytes: &[u8]) -> u64 {
+    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
+    let mut i = 0;
+    while i < bytes.len() {
+        hash ^= bytes[i] as u64;
+        hash = hash.wrapping_mul(0x0100_0000_01b3);
+        i += 1;
+    }
+    hash
+}
+
+const CSS_HASH: u64 = fnv1a(ADMIN_CSS);
+static CSS_URL: LazyLock<String> =
+    LazyLock::new(|| format!("/admin/static/admin.css?v={CSS_HASH:016x}"));
+
+/// Where pages load the stylesheet from: the query is a hash of the file,
+/// so a changed stylesheet gets a new URL and the old one can be cached for good.
+pub fn css_url() -> &'static str {
+    &CSS_URL
+}
+
+/// Static files: a year, immutable (URLs change when the contents do).
+const STATIC_CACHE: &str = "public, max-age=31536000, immutable";
+
+/// Scripts only from our own static files: no inline scripts, no `eval`.
+const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
+    img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; \
+    base-uri 'none'";
+
+/// The web admin's routes, for [`crate::app_with`].
+pub fn router() -> Router<AppState> {
+    Router::new()
+        .route("/admin", get(home))
+        .route("/admin/signin", get(setup::signin_page).post(setup::signin))
+        .route("/admin/signout", post(setup::signout))
+        .route("/admin/setup", get(setup::setup_page).post(setup::setup))
+        .route("/admin/setup/done", get(setup::setup_done))
+        .route("/admin/static/{file}", get(static_file))
+        .route("/admin/{*rest}", get(not_found).post(not_found))
+        .layer(axum::middleware::map_response(security_headers))
+}
+
+/// `GET /admin`: the Users page.
+async fn home(_auth: AdminAuth) -> Redirect {
+    Redirect::to("/admin/users")
+}
+
+async fn static_file(Path(file): Path<String>) -> Response {
+    let (body, content_type) = match file.as_str() {
+        "admin.css" => (ADMIN_CSS, "text/css; charset=utf-8"),
+        _ => return not_found().await,
+    };
+    (
+        [
+            (header::CONTENT_TYPE, content_type),
+            (header::CACHE_CONTROL, STATIC_CACHE),
+        ],
+        body,
+    )
+        .into_response()
+}
+
+async fn not_found() -> Response {
+    message_page(
+        StatusCode::NOT_FOUND,
+        "Not found",
+        "There is no page here.",
+        Some(("/admin", "Go to the admin")),
+    )
+}
+
+/// Pages are never cached (they carry CSRF tokens and one-time links), never
+/// framed, and never leak their URL (setup and invite tokens) as a referrer.
+async fn security_headers(mut response: Response) -> Response {
+    let headers = response.headers_mut();
+    let set = |headers: &mut axum::http::HeaderMap, name: HeaderName, value: &'static str| {
+        headers
+            .entry(name)
+            .or_insert(HeaderValue::from_static(value));
+    };
+    set(headers, header::CACHE_CONTROL, "no-store");
+    set(headers, header::CONTENT_SECURITY_POLICY, CSP);
+    set(headers, header::X_FRAME_OPTIONS, "DENY");
+    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
+    set(headers, header::REFERRER_POLICY, "no-referrer");
+    response
+}
+
+/// Renders a template as an HTML response.
+pub(crate) fn render(status: StatusCode, template: &impl Template) -> Response {
+    match template.render() {
+        Ok(html) => (
+            status,
+            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
+            html,
+        )
+            .into_response(),
+        Err(err) => {
+            tracing::error!("template error: {err}");
+            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "message.html")]
+pub(crate) struct MessagePage<'a> {
+    pub title: &'a str,
+    pub message: &'a str,
+    pub link: Option<(&'a str, &'a str)>,
+}
+
+/// A page with a title, a sentence and an optional link.
+pub(crate) fn message_page(
+    status: StatusCode,
+    title: &str,
+    message: &str,
+    link: Option<(&str, &str)>,
+) -> Response {
+    render(
+        status,
+        &MessagePage {
+            title,
+            message,
+            link,
+        },
+    )
+}
+
+/// The status for a service error shown on a page.
+pub(crate) fn error_status(err: &AdminError) -> StatusCode {
+    match err {
+        AdminError::NoSuchUser
+        | AdminError::NoSuchDevice
+        | AdminError::NoSuchVault
+        | AdminError::InvalidLink => StatusCode::NOT_FOUND,
+        AdminError::LastAdmin | AdminError::AdminExists => StatusCode::CONFLICT,
+        AdminError::Store(StoreError::UsernameTaken) => StatusCode::CONFLICT,
+        AdminError::NotAdmin(_)
+        | AdminError::WrongCode
+        | AdminError::WeakPassword(_)
+        | AdminError::PasswordTooLong
+        | AdminError::UsernameRequired
+        | AdminError::Store(StoreError::InvalidUsername)
+        | AdminError::Store(StoreError::InvalidSetting(_)) => StatusCode::BAD_REQUEST,
+        AdminError::Store(_) | AdminError::Hash | AdminError::Backup(_) => {
+            StatusCode::INTERNAL_SERVER_ERROR
+        }
+    }
+}
+
+/// The sentence to show for a service error. Internal failures are logged
+/// and shown generically.
+pub(crate) fn error_text(err: &AdminError) -> String {
+    if error_status(err) == StatusCode::INTERNAL_SERVER_ERROR {
+        tracing::error!("admin action failed: {err}");
+        return "Something went wrong on the server; see its log.".to_string();
+    }
+    match err {
+        AdminError::Store(inner) => sentence(&inner.to_string()),
+        other => sentence(&other.to_string()),
+    }
+}
+
+/// Capitalises the first letter and ends with a full stop.
+fn sentence(text: &str) -> String {
+    let mut chars = text.chars();
+    let mut out: String = chars
+        .next()
+        .map(|c| c.to_uppercase().chain(chars).collect())
+        .unwrap_or_default();
+    if !out.ends_with(['.', '!', '?']) {
+        out.push('.');
+    }
+    out
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn errors_read_as_sentences() {
+        assert_eq!(
+            error_text(&AdminError::LastAdmin),
+            "The server must keep at least one admin."
+        );
+        assert_eq!(
+            error_text(&AdminError::Store(StoreError::UsernameTaken)),
+            "That username is taken."
+        );
+        assert_eq!(
+            error_status(&AdminError::Store(StoreError::UsernameTaken)),
+            StatusCode::CONFLICT
+        );
+        assert_eq!(
+            error_text(&AdminError::Backup("disk full".into())),
+            "Something went wrong on the server; see its log."
+        );
+    }
+}
diff --git a/crates/server/src/web/qr.rs b/crates/server/src/web/qr.rs
new file mode 100644
index 0000000..b8fda80
--- /dev/null
+++ b/crates/server/src/web/qr.rs
@@ -0,0 +1,67 @@
+//! TOTP enrolment QR codes, rendered server-side as inline SVG.
+
+use halo_server_auth::{otpauth_uri, TotpSecret};
+use qrcode::render::svg;
+use qrcode::{EcLevel, QrCode};
+
+/// `text` as an inline `<svg>` element (no XML prolog), or `None` if it's
+/// too long for a QR code.
+pub fn qr_svg(text: &str) -> Option<String> {
+    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
+    let image = code
+        .render::<svg::Color<'_>>()
+        .min_dimensions(200, 200)
+        .quiet_zone(true)
+        .build();
+    let start = image.find("<svg")?;
+    Some(image[start..].to_string())
+}
+
+/// What the setup and invite pages show for a new TOTP secret: the QR of its
+/// `otpauth://` URI, the key in groups of four for typing, and the key as
+/// carried in the form's hidden field.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct TotpView {
+    pub qr_svg: String,
+    pub grouped: String,
+    pub secret: String,
+}
+
+impl TotpView {
+    pub fn new(username: &str, secret: &TotpSecret) -> TotpView {
+        let base32 = secret.to_base32();
+        let grouped = base32
+            .as_bytes()
+            .chunks(4)
+            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
+            .collect::<Vec<_>>()
+            .join(" ");
+        TotpView {
+            qr_svg: qr_svg(&otpauth_uri("Halo", username, secret)).unwrap_or_default(),
+            grouped,
+            secret: base32,
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn renders_inline_svg() {
+        let svg = qr_svg("otpauth://totp/Halo:ada?secret=ABC").unwrap();
+        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
+        assert!(svg.ends_with("</svg>"));
+        assert!(qr_svg(&"x".repeat(5000)).is_none());
+    }
+
+    #[test]
+    fn groups_the_key_for_typing() {
+        let secret = TotpSecret::from_bytes(vec![0; 20]).unwrap();
+        let view = TotpView::new("ada", &secret);
+        assert_eq!(view.secret, "A".repeat(32));
+        assert_eq!(view.grouped, ["AAAA"; 8].join(" "));
+        assert!(view.qr_svg.starts_with("<svg"));
+    }
+}
diff --git a/crates/server/src/web/session.rs b/crates/server/src/web/session.rs
new file mode 100644
index 0000000..c21eb8a
--- /dev/null
+++ b/crates/server/src/web/session.rs
@@ -0,0 +1,432 @@
+//! Admin sessions, cookies and CSRF checks.
+//!
+//! - The admin session cookie ([`ADMIN_COOKIE`]) holds a
+//!   random token; only its hash is stored. Sessions end after
+//!   [`SESSION_IDLE_SECS`] without a request or [`SESSION_MAX_SECS`] after
+//!   sign-in, whichever comes first.
+//! - Signed-in forms carry the session's CSRF token ([`AdminPost`]).
+//! - Forms used before signing in (sign-in, setup, invite) use a
+//!   double-submit token: the [`FORM_COOKIE`] cookie and a hidden field must
+//!   match ([`PublicPost`]).
+//!
+//! Cookies are `Path=/; HttpOnly; SameSite=Strict; Secure`, named with the
+//! `__Host-` prefix (so no other host or path can set them). `Secure` and
+//! the prefix are left off only when `public_url` is `http://localhost…`,
+//! for development; [`cookie_name`] gives the name in use.
+
+use axum::body::Bytes;
+use axum::extract::{FromRequest, FromRequestParts, Request};
+use axum::http::request::Parts;
+use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
+use axum::response::{IntoResponse, Response};
+use halo_server_auth::{hash_token, new_token, TokenHash};
+use serde::de::DeserializeOwned;
+use serde::Deserialize;
+use uuid::Uuid;
+
+use super::message_page;
+use crate::store::{self, AdminSession, User};
+use crate::{AppState, StoreError};
+
+/// The admin session cookie (base name; see [`cookie_name`]).
+pub const ADMIN_COOKIE: &str = "halo_admin";
+/// The double-submit cookie for forms used before signing in (base name;
+/// see [`cookie_name`]).
+pub const FORM_COOKIE: &str = "halo_form";
+
+/// The prefix browsers only accept on `Secure`, `Path=/` cookies without a
+/// `Domain`.
+pub const HOST_PREFIX: &str = "__Host-";
+
+/// The cookie name in use for `base` ([`ADMIN_COOKIE`] or [`FORM_COOKIE`]):
+/// `__Host-<base>` when cookies are `Secure`, plain `<base>` on
+/// `http://localhost`.
+pub fn cookie_name(public_url: &str, base: &str) -> String {
+    if secure_cookies(public_url) {
+        format!("{HOST_PREFIX}{base}")
+    } else {
+        base.to_string()
+    }
+}
+/// Sessions end after 30 minutes without a request…
+pub const SESSION_IDLE_SECS: i64 = 30 * 60;
+/// …or 12 hours after sign-in.
+pub const SESSION_MAX_SECS: i64 = 12 * 3600;
+
+/// The value of cookie `name` in the request, if present.
+pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
+    headers
+        .get_all(header::COOKIE)
+        .iter()
+        .filter_map(|v| v.to_str().ok())
+        .flat_map(|v| v.split(';'))
+        .filter_map(|pair| pair.trim().split_once('='))
+        .find(|(key, _)| *key == name)
+        .map(|(_, value)| value.trim())
+}
+
+/// Whether cookies get `Secure`: always, unless `public_url` is a plain-HTTP
+/// localhost address.
+pub fn secure_cookies(public_url: &str) -> bool {
+    let Some(rest) = public_url.strip_prefix("http://localhost") else {
+        return true;
+    };
+    !(rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
+}
+
+/// A `Set-Cookie` value. `max_age` `Some(0)` deletes the cookie.
+fn set_cookie(state: &AppState, base: &str, value: &str, max_age: Option<i64>) -> HeaderValue {
+    let name = cookie_name(state.public_url(), base);
+    let mut text = format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict");
+    if secure_cookies(state.public_url()) {
+        text.push_str("; Secure");
+    }
+    if let Some(secs) = max_age {
+        text.push_str(&format!("; Max-Age={secs}"));
+    }
+    // Tokens are base64url, so the value is always a valid header.
+    HeaderValue::from_str(&text).unwrap_or(HeaderValue::from_static(""))
+}
+
+/// Compares secrets without an early exit.
+fn same_secret(a: &str, b: &str) -> bool {
+    if a.is_empty() || a.len() != b.len() {
+        return false;
+    }
+    a.bytes()
+        .zip(b.bytes())
+        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
+        == 0
+}
+
+/// Whether `text` looks like one of our tokens (32 bytes, base64url).
+fn is_token(text: &str) -> bool {
+    text.len() == 43
+        && text
+            .bytes()
+            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
+}
+
+/// Starts an admin session for `user_id`; returns the `Set-Cookie` value.
+pub async fn start_session(state: &AppState, user_id: Uuid) -> Result<HeaderValue, StoreError> {
+    let token = new_token();
+    let now = state.now();
+    let session = AdminSession {
+        user_id,
+        csrf: new_token().token,
+        expires_at: now + SESSION_MAX_SECS,
+        idle_at: now + SESSION_IDLE_SECS,
+    };
+    let hash = token.hash;
+    state
+        .db()
+        .run(move |conn| store::create_admin_session(conn, &hash, &session))
+        .await?;
+    Ok(set_cookie(
+        state,
+        ADMIN_COOKIE,
+        &token.token,
+        Some(SESSION_MAX_SECS),
+    ))
+}
+
+/// Deletes the admin session the request's cookie names, if any (at sign-in,
+/// so signing in again never leaves the old session alive).
+pub async fn end_presented_session(
+    state: &AppState,
+    headers: &HeaderMap,
+) -> Result<(), StoreError> {
+    let name = cookie_name(state.public_url(), ADMIN_COOKIE);
+    if let Some(token) = cookie(headers, &name) {
+        let hash = hash_token(token);
+        state
+            .db()
+            .run(move |conn| store::delete_admin_session(conn, &hash))
+            .await?;
+    }
+    Ok(())
+}
+
+/// Deletes expired admin sessions (run nightly). Returns how many.
+pub async fn sweep_expired_sessions(state: &AppState) -> Result<usize, StoreError> {
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| store::purge_expired_admin_sessions(conn, now))
+        .await
+}
+
+/// The `Set-Cookie` value that removes the admin session cookie.
+pub fn clear_session_cookie(state: &AppState) -> HeaderValue {
+    set_cookie(state, ADMIN_COOKIE, "", Some(0))
+}
+
+/// The double-submit token for a public form: the request's [`FORM_COOKIE`]
+/// if it has one, else a new one with the `Set-Cookie` value to send.
+pub fn form_token(state: &AppState, headers: &HeaderMap) -> (String, Option<HeaderValue>) {
+    let name = cookie_name(state.public_url(), FORM_COOKIE);
+    match cookie(headers, &name).filter(|v| is_token(v)) {
+        Some(token) => (token.to_string(), None),
+        None => {
+            let token = new_token().token;
+            let header = set_cookie(state, FORM_COOKIE, &token, None);
+            (token, Some(header))
+        }
+    }
+}
+
+/// Adds a `Set-Cookie` header, if any, to a response.
+pub fn with_cookie(mut response: Response, cookie: Option<HeaderValue>) -> Response {
+    if let Some(value) = cookie {
+        response.headers_mut().append(header::SET_COOKIE, value);
+    }
+    response
+}
+
+/// A signed-in admin: a live session for an enabled admin. Extracting it
+/// pushes the idle expiry forward. Without one, the request is redirected to
+/// the sign-in page.
+#[derive(Clone)]
+pub struct AdminAuth {
+    pub user: User,
+    /// The session's CSRF token, for the forms on the page.
+    pub csrf: String,
+    hash: TokenHash,
+}
+
+impl std::fmt::Debug for AdminAuth {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("AdminAuth")
+            .field("user", &self.user.username)
+            .finish_non_exhaustive()
+    }
+}
+
+impl AdminAuth {
+    /// Ends this session; returns the `Set-Cookie` value that clears the cookie.
+    pub async fn end(&self, state: &AppState) -> Result<HeaderValue, StoreError> {
+        let hash = self.hash;
+        state
+            .db()
+            .run(move |conn| store::delete_admin_session(conn, &hash))
+            .await?;
+        Ok(clear_session_cookie(state))
+    }
+}
+
+/// Where requests without a session go.
+pub const SIGN_IN_PATH: &str = "/admin/signin";
+
+fn to_sign_in(state: &AppState, had_cookie: bool) -> Response {
+    let mut response = (
+        StatusCode::SEE_OTHER,
+        [(header::LOCATION, HeaderValue::from_static(SIGN_IN_PATH))],
+    )
+        .into_response();
+    if had_cookie {
+        response
+            .headers_mut()
+            .append(header::SET_COOKIE, clear_session_cookie(state));
+    }
+    response
+}
+
+/// Looks up and refreshes a session; `None` if it's missing, expired, or not
+/// an enabled admin's (expired and orphaned sessions are deleted).
+async fn live_session(
+    state: &AppState,
+    hash: TokenHash,
+) -> Result<Option<(User, String)>, StoreError> {
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| {
+            let Some(session) = store::get_admin_session(conn, &hash)? else {
+                return Ok(None);
+            };
+            let user = store::get_user(conn, session.user_id)?;
+            let live = now < session.expires_at && now < session.idle_at;
+            match user {
+                Some(user) if live && user.is_admin && !user.disabled => {
+                    let idle_at = (now + SESSION_IDLE_SECS).min(session.expires_at);
+                    store::touch_admin_session(conn, &hash, idle_at)?;
+                    Ok(Some((user, session.csrf)))
+                }
+                _ => {
+                    store::delete_admin_session(conn, &hash)?;
+                    Ok(None)
+                }
+            }
+        })
+        .await
+}
+
+impl FromRequestParts<AppState> for AdminAuth {
+    type Rejection = Response;
+
+    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
+        let name = cookie_name(state.public_url(), ADMIN_COOKIE);
+        let Some(token) = cookie(&parts.headers, &name) else {
+            return Err(to_sign_in(state, false));
+        };
+        let hash = hash_token(token);
+        match live_session(state, hash).await {
+            Ok(Some((user, csrf))) => Ok(AdminAuth { user, csrf, hash }),
+            Ok(None) => Err(to_sign_in(state, true)),
+            Err(err) => {
+                tracing::error!("admin session lookup failed: {err}");
+                Err(server_error())
+            }
+        }
+    }
+}
+
+#[derive(Deserialize, Default)]
+struct CsrfField {
+    #[serde(default)]
+    csrf: String,
+}
+
+fn server_error() -> Response {
+    message_page(
+        StatusCode::INTERNAL_SERVER_ERROR,
+        "Server error",
+        "Something went wrong on the server; see its log.",
+        None,
+    )
+}
+
+/// The page for a POST whose CSRF token is missing or wrong.
+pub fn csrf_rejected() -> Response {
+    message_page(
+        StatusCode::FORBIDDEN,
+        "Form expired",
+        "This form is out of date or didn't come from this server. Go back, reload the page and try again.",
+        None,
+    )
+}
+
+fn bad_form(err: &serde_urlencoded::de::Error) -> Response {
+    message_page(
+        StatusCode::BAD_REQUEST,
+        "Bad request",
+        &format!("The form was incomplete: {err}."),
+        None,
+    )
+}
+
+/// Reads the body and parses it as a form twice: its `csrf` field and `T`.
+/// The error is the page to send, as extractor rejections are.
+#[allow(clippy::result_large_err)]
+async fn read_form<T: DeserializeOwned>(
+    req: Request,
+    state: &AppState,
+) -> Result<(String, T), Response> {
+    let bytes = Bytes::from_request(req, state)
+        .await
+        .map_err(IntoResponse::into_response)?;
+    let CsrfField { csrf } = serde_urlencoded::from_bytes(&bytes).unwrap_or_default();
+    let form = serde_urlencoded::from_bytes(&bytes).map_err(|e| bad_form(&e))?;
+    Ok((csrf, form))
+}
+
+/// A signed-in admin's form POST: the session is checked first, then the
+/// form's `csrf` field against the session's token (403 if it differs).
+pub struct AdminPost<T> {
+    pub auth: AdminAuth,
+    pub form: T,
+}
+
+impl<T: DeserializeOwned> FromRequest<AppState> for AdminPost<T> {
+    type Rejection = Response;
+
+    async fn from_request(req: Request, state: &AppState) -> Result<Self, Response> {
+        let (mut parts, body) = req.into_parts();
+        let auth = AdminAuth::from_request_parts(&mut parts, state).await?;
+        let (csrf, form) = read_form(Request::from_parts(parts, body), state).await?;
+        if !same_secret(&csrf, &auth.csrf) {
+            return Err(csrf_rejected());
+        }
+        Ok(AdminPost { auth, form })
+    }
+}
+
+/// A form POST made before signing in: the `csrf` field must match the
+/// [`FORM_COOKIE`] cookie (403 otherwise).
+pub struct PublicPost<T> {
+    pub form: T,
+    /// The token, for re-rendering the form after an error.
+    pub csrf: String,
+}
+
+impl<T: DeserializeOwned> FromRequest<AppState> for PublicPost<T> {
+    type Rejection = Response;
+
+    async fn from_request(req: Request, state: &AppState) -> Result<Self, Response> {
+        let name = cookie_name(state.public_url(), FORM_COOKIE);
+        let expected = cookie(req.headers(), &name).unwrap_or_default().to_string();
+        let (csrf, form) = read_form(req, state).await?;
+        if !is_token(&expected) || !same_secret(&csrf, &expected) {
+            return Err(csrf_rejected());
+        }
+        Ok(PublicPost { form, csrf })
+    }
+}
+
+/// An empty form (just the CSRF field).
+#[derive(Debug, Deserialize)]
+pub struct NoFields {}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn cookies_are_found_among_others() {
+        let mut headers = HeaderMap::new();
+        headers.append(
+            header::COOKIE,
+            HeaderValue::from_static("a=1; halo_admin=xyz"),
+        );
+        headers.append(header::COOKIE, HeaderValue::from_static("halo_form=f"));
+        assert_eq!(cookie(&headers, ADMIN_COOKIE), Some("xyz"));
+        assert_eq!(cookie(&headers, FORM_COOKIE), Some("f"));
+        assert_eq!(cookie(&headers, "b"), None);
+    }
+
+    #[test]
+    fn host_prefix_only_with_secure() {
+        assert_eq!(
+            cookie_name("https://halo.example.com", ADMIN_COOKIE),
+            "__Host-halo_admin"
+        );
+        assert_eq!(
+            cookie_name("https://halo.example.com", FORM_COOKIE),
+            "__Host-halo_form"
+        );
+        assert_eq!(
+            cookie_name("http://localhost:8080", ADMIN_COOKIE),
+            "halo_admin"
+        );
+    }
+
+    #[test]
+    fn secure_unless_plain_http_localhost() {
+        assert!(!secure_cookies("http://localhost"));
+        assert!(!secure_cookies("http://localhost:8080"));
+        assert!(secure_cookies("http://localhost.example.com"));
+        assert!(secure_cookies("http://halo.home.arpa"));
+        assert!(secure_cookies("https://localhost"));
+        assert!(secure_cookies("https://halo.example.com"));
+    }
+
+    #[test]
+    fn secrets_compare_exactly() {
+        assert!(same_secret("abc", "abc"));
+        assert!(!same_secret("abc", "abd"));
+        assert!(!same_secret("abc", "abcd"));
+        assert!(!same_secret("", ""));
+        assert!(is_token(&new_token().token));
+        assert!(!is_token("short"));
+    }
+}
diff --git a/crates/server/src/web/setup.rs b/crates/server/src/web/setup.rs
new file mode 100644
index 0000000..884be76
--- /dev/null
+++ b/crates/server/src/web/setup.rs
@@ -0,0 +1,342 @@
+//! Sign-in, sign-out, and the setup page (first admin and `reset-admin` links).
+
+use askama::Template;
+use axum::extract::{Query, State};
+use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
+use axum::response::{IntoResponse, Response};
+use halo_server_auth::{TotpSecret, SIGN_IN_BACKOFF};
+use serde::Deserialize;
+use uuid::Uuid;
+
+use super::qr::TotpView;
+use super::session::{self, AdminPost, NoFields, PublicPost};
+use super::{error_status, error_text, message_page, render};
+use crate::admin::{self, AdminError, SetupTarget};
+use crate::api::extract::ClientIp;
+use crate::signin::{self, SignInCheck};
+use crate::{AppState, StoreError};
+
+/// A 303 to `to`, with an optional `Set-Cookie`.
+pub(crate) fn see_other(to: &str, cookie: Option<HeaderValue>) -> Response {
+    let response = (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_string())]).into_response();
+    session::with_cookie(response, cookie)
+}
+
+fn server_error(err: &StoreError) -> Response {
+    tracing::error!("web admin: {err}");
+    message_page(
+        StatusCode::INTERNAL_SERVER_ERROR,
+        "Server error",
+        "Something went wrong on the server; see its log.",
+        None,
+    )
+}
+
+fn too_many(retry_after: u64) -> Response {
+    message_page(
+        StatusCode::TOO_MANY_REQUESTS,
+        "Too many attempts",
+        &format!("Wait {retry_after} seconds, then try again."),
+        None,
+    )
+}
+
+/// Signs `user_id` in and goes to the admin home.
+async fn signed_in(state: &AppState, user_id: Uuid) -> Response {
+    match session::start_session(state, user_id).await {
+        Ok(cookie) => see_other("/admin", Some(cookie)),
+        Err(err) => server_error(&err),
+    }
+}
+
+// ---- Sign-in ----
+
+#[derive(Template)]
+#[template(path = "signin.html")]
+pub(crate) struct SignInPage {
+    pub csrf: String,
+    pub username: String,
+    pub error: Option<String>,
+}
+
+/// `GET /admin/signin`.
+pub async fn signin_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
+    let (csrf, cookie) = session::form_token(&state, &headers);
+    let page = SignInPage {
+        csrf,
+        username: String::new(),
+        error: None,
+    };
+    session::with_cookie(render(StatusCode::OK, &page), cookie)
+}
+
+#[derive(Deserialize)]
+pub struct SignInForm {
+    #[serde(default)]
+    username: String,
+    #[serde(default)]
+    password: String,
+    #[serde(default)]
+    code: String,
+}
+
+/// `POST /admin/signin`: password and TOTP through the app's throttled
+/// sign-in check (`signin::check_sign_in`); the account must be an enabled
+/// admin. A session the browser already had is ended first.
+pub async fn signin(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    headers: HeaderMap,
+    PublicPost { form, csrf }: PublicPost<SignInForm>,
+) -> Response {
+    let SignInForm {
+        username,
+        password,
+        code,
+    } = form;
+    let check = signin::check_sign_in(&state, ip, &username, &password, code.trim()).await;
+    let error = |status: StatusCode, text: &str| {
+        let page = SignInPage {
+            csrf: csrf.clone(),
+            username: username.clone(),
+            error: Some(text.to_string()),
+        };
+        render(status, &page)
+    };
+    match check {
+        Ok(SignInCheck::Ok(secrets)) if secrets.user.is_admin => {
+            tracing::info!(user = %secrets.user.username, "admin signed in");
+            if let Err(err) = session::end_presented_session(&state, &headers).await {
+                return server_error(&err);
+            }
+            signed_in(&state, secrets.user.id).await
+        }
+        Ok(SignInCheck::Ok(_)) => error(StatusCode::FORBIDDEN, "This account is not an admin."),
+        Ok(SignInCheck::Disabled) => error(StatusCode::FORBIDDEN, "This account is disabled."),
+        Ok(SignInCheck::WrongCredentials) => error(
+            StatusCode::UNAUTHORIZED,
+            "Wrong username, password or code.",
+        ),
+        Ok(SignInCheck::Throttled { retry_after } | SignInCheck::TotpLocked { retry_after }) => {
+            error(
+                StatusCode::TOO_MANY_REQUESTS,
+                &format!("Too many attempts. Wait {retry_after} seconds, then try again."),
+            )
+        }
+        Err(err) => server_error(&err),
+    }
+}
+
+/// `POST /admin/signout`.
+pub async fn signout(
+    State(state): State<AppState>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    match auth.end(&state).await {
+        Ok(cookie) => see_other(session::SIGN_IN_PATH, Some(cookie)),
+        Err(err) => server_error(&err),
+    }
+}
+
+// ---- Setup (first admin, reset-admin) ----
+
+#[derive(Template)]
+#[template(path = "setup.html")]
+pub(crate) struct SetupPage {
+    pub first_admin: bool,
+    /// The admin being reset, or what was typed for the first admin.
+    pub username: String,
+    pub token: String,
+    pub csrf: String,
+    pub totp: TotpView,
+    pub error: Option<String>,
+}
+
+#[derive(Deserialize)]
+pub struct SetupQuery {
+    #[serde(default)]
+    token: String,
+}
+
+/// Throttles link lookups per client IP, like the API's invite lookups.
+/// `Some` is the page to return instead.
+pub(crate) async fn check_link_throttle(
+    state: &AppState,
+    ip: std::net::IpAddr,
+) -> Option<Response> {
+    let (key, now) = (signin::invite_ip_key(ip), state.now());
+    match state
+        .db()
+        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
+        .await
+    {
+        Ok(Ok(())) => None,
+        Ok(Err(retry_after)) => Some(too_many(retry_after)),
+        Err(err) => Some(server_error(&err)),
+    }
+}
+
+/// Counts a bad link against the client IP and returns the "invalid link" page.
+pub(crate) async fn invalid_link(state: &AppState, ip: std::net::IpAddr) -> Response {
+    let (key, now) = (signin::invite_ip_key(ip), state.now());
+    if let Err(err) = state
+        .db()
+        .run(move |conn| signin::fail_key(conn, &key, SIGN_IN_BACKOFF, now))
+        .await
+    {
+        return server_error(&err);
+    }
+    message_page(
+        StatusCode::NOT_FOUND,
+        "Link not valid",
+        "This link is invalid, used or expired. Ask an admin for a new one.",
+        None,
+    )
+}
+
+/// `GET /admin/setup?token=…`: the first-run page, or a `reset-admin` link.
+pub async fn setup_page(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    headers: HeaderMap,
+    Query(SetupQuery { token }): Query<SetupQuery>,
+) -> Response {
+    if let Some(page) = check_link_throttle(&state, ip).await {
+        return page;
+    }
+    let target = match admin::check_setup_token(&state, &token).await {
+        Ok(target) => target,
+        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
+        Err(err) => return render_error(&err),
+    };
+    let (csrf, cookie) = session::form_token(&state, &headers);
+    let (first_admin, username) = match target {
+        SetupTarget::FirstAdmin => (true, String::new()),
+        SetupTarget::ResetAdmin { username, .. } => (false, username),
+    };
+    let totp = TotpView::new(
+        if first_admin { "admin" } else { &username },
+        &TotpSecret::generate(),
+    );
+    let page = SetupPage {
+        first_admin,
+        username,
+        token,
+        csrf,
+        totp,
+        error: None,
+    };
+    session::with_cookie(render(StatusCode::OK, &page), cookie)
+}
+
+fn render_error(err: &AdminError) -> Response {
+    message_page(error_status(err), "Error", &error_text(err), None)
+}
+
+#[derive(Deserialize)]
+pub struct SetupForm {
+    #[serde(default)]
+    token: String,
+    #[serde(default)]
+    username: Option<String>,
+    #[serde(default)]
+    password: String,
+    #[serde(default)]
+    confirm: String,
+    #[serde(default)]
+    secret: String,
+    #[serde(default)]
+    code: String,
+}
+
+/// `POST /admin/setup`: creates the first admin or resets one, then
+/// redirects to the done page (sign-in needs the authenticator's next code).
+pub async fn setup(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    PublicPost { form, csrf }: PublicPost<SetupForm>,
+) -> Response {
+    if let Some(page) = check_link_throttle(&state, ip).await {
+        return page;
+    }
+    let target = match admin::check_setup_token(&state, &form.token).await {
+        Ok(target) => target,
+        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
+        Err(err) => return render_error(&err),
+    };
+    let Ok(secret) = TotpSecret::from_base32(&form.secret) else {
+        return message_page(
+            StatusCode::BAD_REQUEST,
+            "Bad request",
+            "The form was incomplete. Open the link again.",
+            None,
+        );
+    };
+    let (first_admin, username) = match &target {
+        SetupTarget::FirstAdmin => (true, form.username.clone().unwrap_or_default()),
+        SetupTarget::ResetAdmin { username, .. } => (false, username.clone()),
+    };
+    let again = |status: StatusCode, error: String| {
+        let page = SetupPage {
+            first_admin,
+            username: username.clone(),
+            token: form.token.clone(),
+            csrf: csrf.clone(),
+            totp: TotpView::new(if first_admin { "admin" } else { &username }, &secret),
+            error: Some(error),
+        };
+        render(status, &page)
+    };
+    if form.password != form.confirm {
+        return again(
+            StatusCode::BAD_REQUEST,
+            "The passwords don't match.".to_string(),
+        );
+    }
+    let name = first_admin.then_some(username.trim());
+    match admin::complete_setup(
+        &state,
+        &form.token,
+        name,
+        &form.password,
+        &secret,
+        form.code.trim(),
+    )
+    .await
+    {
+        Ok(_) if first_admin => see_other("/admin/setup/done", None),
+        Ok(_) => see_other("/admin/setup/done?reset=1", None),
+        Err(AdminError::InvalidLink) => invalid_link(&state, ip).await,
+        Err(err) if error_status(&err) == StatusCode::INTERNAL_SERVER_ERROR => render_error(&err),
+        Err(err) => again(error_status(&err), error_text(&err)),
+    }
+}
+
+#[derive(Deserialize)]
+pub struct DoneQuery {
+    #[serde(default)]
+    reset: Option<String>,
+}
+
+/// What the setup done page says. The code entered during setup is used up,
+/// so signing in needs the authenticator's next one.
+pub(crate) const SETUP_DONE: &str = "The admin account is ready. Sign in with your password and \
+    the next code your authenticator shows: the code you just entered can't be used again.";
+pub(crate) const RESET_DONE: &str = "The password and authenticator are reset, the account is \
+    enabled and its devices are signed out. Sign in with the new password and the next code your \
+    authenticator shows: the code you just entered can't be used again.";
+
+/// `GET /admin/setup/done`: after setup or a reset.
+pub async fn setup_done(Query(DoneQuery { reset }): Query<DoneQuery>) -> Response {
+    let (title, message) = if reset.is_some() {
+        ("Admin reset", RESET_DONE)
+    } else {
+        ("Admin created", SETUP_DONE)
+    };
+    message_page(
+        StatusCode::OK,
+        title,
+        message,
+        Some((session::SIGN_IN_PATH, "Sign in")),
+    )
+}
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
new file mode 100644
index 0000000..f12ece9
--- /dev/null
+++ b/crates/server/src/web/snapshots.rs
@@ -0,0 +1,144 @@
+//! HTML snapshot tests: every page template rendered with fixed data and
+//! compared with its golden file in `tests/snapshots/<name>.html`.
+//!
+//! After an intended change to a page, regenerate the files with
+//! `HALO_UPDATE_SNAPSHOTS=1 cargo test -p halo-server --lib web::snapshots`
+//! and review the diff.
+
+use std::path::PathBuf;
+
+use askama::Template;
+use halo_server_auth::TotpSecret;
+
+use super::qr::TotpView;
+use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
+use super::MessagePage;
+
+/// Set to `1` to rewrite the golden files instead of comparing.
+const UPDATE_ENV: &str = "HALO_UPDATE_SNAPSHOTS";
+
+fn snapshot_path(name: &str) -> PathBuf {
+    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
+        .join("tests/snapshots")
+        .join(format!("{name}.html"))
+}
+
+/// Renders `template` and compares it with `tests/snapshots/<name>.html`.
+pub(crate) fn assert_snapshot(name: &str, template: &impl Template) {
+    let html = template.render().expect("template renders");
+    let path = snapshot_path(name);
+    if std::env::var(UPDATE_ENV).is_ok_and(|v| v == "1") {
+        std::fs::write(&path, &html).expect("write snapshot");
+        return;
+    }
+    let golden = std::fs::read_to_string(&path).unwrap_or_else(|_| {
+        panic!(
+            "no snapshot {}; run with {UPDATE_ENV}=1 to create it",
+            path.display()
+        )
+    });
+    if golden != html {
+        let line = golden
+            .lines()
+            .zip(html.lines())
+            .position(|(a, b)| a != b)
+            .unwrap_or_else(|| golden.lines().count().min(html.lines().count()));
+        panic!(
+            "{name}.html differs from the rendered page at line {}:\n  golden: {:?}\n  now:    {:?}\n\
+             If the change is intended, rerun with {UPDATE_ENV}=1 and review the diff.",
+            line + 1,
+            golden.lines().nth(line).unwrap_or(""),
+            html.lines().nth(line).unwrap_or(""),
+        );
+    }
+}
+
+/// A fixed TOTP secret, so the QR code and key are stable.
+pub(crate) fn fixed_totp(username: &str) -> TotpView {
+    let secret = TotpSecret::from_bytes((1..=20).collect()).expect("valid secret");
+    TotpView::new(username, &secret)
+}
+
+pub(crate) const CSRF: &str = "csrf-token-for-snapshots";
+
+#[test]
+fn signin() {
+    assert_snapshot(
+        "signin",
+        &SignInPage {
+            csrf: CSRF.into(),
+            username: String::new(),
+            error: None,
+        },
+    );
+    assert_snapshot(
+        "signin_error",
+        &SignInPage {
+            csrf: CSRF.into(),
+            username: "root<script>".into(),
+            error: Some("Wrong username, password or code.".into()),
+        },
+    );
+}
+
+#[test]
+fn setup_first_admin() {
+    assert_snapshot(
+        "setup_first_admin",
+        &SetupPage {
+            first_admin: true,
+            username: String::new(),
+            token: "setup-token".into(),
+            csrf: CSRF.into(),
+            totp: fixed_totp("admin"),
+            error: None,
+        },
+    );
+}
+
+#[test]
+fn setup_reset_admin() {
+    assert_snapshot(
+        "setup_reset_admin",
+        &SetupPage {
+            first_admin: false,
+            username: "root".into(),
+            token: "reset-token".into(),
+            csrf: CSRF.into(),
+            totp: fixed_totp("root"),
+            error: Some("That code is wrong; check the time on your phone.".into()),
+        },
+    );
+}
+
+#[test]
+fn setup_done() {
+    assert_snapshot(
+        "setup_done",
+        &MessagePage {
+            title: "Admin created",
+            message: SETUP_DONE,
+            link: Some(("/admin/signin", "Sign in")),
+        },
+    );
+    assert_snapshot(
+        "setup_done_reset",
+        &MessagePage {
+            title: "Admin reset",
+            message: RESET_DONE,
+            link: Some(("/admin/signin", "Sign in")),
+        },
+    );
+}
+
+#[test]
+fn message() {
+    assert_snapshot(
+        "message",
+        &MessagePage {
+            title: "Link not valid",
+            message: "This link is invalid, used or expired. Ask an admin for a new one.",
+            link: Some(("/admin", "Go to the admin")),
+        },
+    );
+}
diff --git a/crates/server/static/admin.css b/crates/server/static/admin.css
new file mode 100644
index 0000000..798612e
--- /dev/null
+++ b/crates/server/static/admin.css
@@ -0,0 +1,112 @@
+/* Halo server web admin. Hand-written; no build step. */
+:root {
+  --bg: #f6f7f9;
+  --fg: #1d2330;
+  --muted: #5f6b7a;
+  --line: #d9dde3;
+  --card: #fff;
+  --accent: #3a5bd9;
+  --danger: #b42318;
+  --ok: #1a7f37;
+  color-scheme: light dark;
+}
+@media (prefers-color-scheme: dark) {
+  :root {
+    --bg: #15181e;
+    --fg: #e6e9ef;
+    --muted: #9aa4b2;
+    --line: #2c323c;
+    --card: #1d2129;
+    --accent: #7d97ff;
+    --danger: #ff7b72;
+    --ok: #56d364;
+  }
+}
+* { box-sizing: border-box; }
+body {
+  margin: 0;
+  font: 15px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
+  background: var(--bg);
+  color: var(--fg);
+}
+a { color: var(--accent); }
+header {
+  display: flex;
+  flex-wrap: wrap;
+  align-items: center;
+  gap: 0.25rem 1.25rem;
+  padding: 0.75rem 1.5rem;
+  background: var(--card);
+  border-bottom: 1px solid var(--line);
+}
+header .brand { font-weight: 700; margin-right: 1rem; }
+header nav { display: flex; gap: 1rem; flex: 1; }
+header nav a { text-decoration: none; color: var(--muted); }
+header nav a.active { color: var(--fg); font-weight: 600; }
+header form { margin: 0; }
+main { max-width: 72rem; margin: 1.5rem auto; padding: 0 1.5rem; }
+main.narrow { max-width: 30rem; }
+h1 { font-size: 1.5rem; margin: 0 0 1rem; }
+h2 { font-size: 1.15rem; margin: 1.5rem 0 0.75rem; }
+section, .card {
+  background: var(--card);
+  border: 1px solid var(--line);
+  border-radius: 8px;
+  padding: 1rem 1.25rem;
+  margin-bottom: 1.25rem;
+}
+table { width: 100%; border-collapse: collapse; }
+th, td { text-align: left; padding: 0.5rem 0.5rem; border-bottom: 1px solid var(--line); vertical-align: top; }
+th { font-size: 0.85rem; color: var(--muted); font-weight: 600; }
+td.actions { white-space: nowrap; }
+td.actions form { display: inline; }
+label { display: block; margin: 0.75rem 0 0.25rem; font-weight: 600; }
+label.inline { display: inline-flex; gap: 0.4rem; font-weight: 400; }
+input[type=text], input[type=password], input[type=number] {
+  width: 100%;
+  padding: 0.5rem 0.6rem;
+  border: 1px solid var(--line);
+  border-radius: 6px;
+  background: var(--bg);
+  color: var(--fg);
+  font: inherit;
+}
+input.short { width: 8rem; }
+button, .button {
+  display: inline-block;
+  margin-top: 0.75rem;
+  padding: 0.45rem 0.9rem;
+  border: 1px solid var(--accent);
+  border-radius: 6px;
+  background: var(--accent);
+  color: #fff;
+  font: inherit;
+  cursor: pointer;
+  text-decoration: none;
+}
+button.secondary { background: transparent; color: var(--accent); }
+button.danger { background: var(--danger); border-color: var(--danger); }
+button.small { margin: 0 0.25rem 0 0; padding: 0.2rem 0.55rem; font-size: 0.85rem; }
+header button { margin: 0; }
+.notice, .error {
+  padding: 0.75rem 1rem;
+  border-radius: 6px;
+  margin-bottom: 1rem;
+  border: 1px solid;
+}
+.notice { border-color: var(--ok); }
+.error { border-color: var(--danger); color: var(--danger); }
+.muted { color: var(--muted); }
+.badge {
+  display: inline-block;
+  padding: 0 0.4rem;
+  border-radius: 4px;
+  border: 1px solid var(--line);
+  font-size: 0.8rem;
+  color: var(--muted);
+}
+code, .mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.9em; overflow-wrap: anywhere; }
+.qr svg { width: 220px; height: 220px; background: #fff; padding: 8px; border-radius: 6px; }
+.copy { display: flex; gap: 0.5rem; align-items: center; }
+.copy input { flex: 1; }
+.copy button { margin: 0; }
diff --git a/crates/server/templates/message.html b/crates/server/templates/message.html
new file mode 100644
index 0000000..8912f7d
--- /dev/null
+++ b/crates/server/templates/message.html
@@ -0,0 +1,7 @@
+{% extends "public.html" %}
+{% block title %}{{ title }}{% endblock %}
+{% block content %}
+<h1>{{ title }}</h1>
+<p>{{ message }}</p>
+{% if let Some((href, label)) = link %}<p><a href="{{ href }}">{{ label }}</a></p>{% endif %}
+{% endblock %}
diff --git a/crates/server/templates/public.html b/crates/server/templates/public.html
new file mode 100644
index 0000000..c7d74fc
--- /dev/null
+++ b/crates/server/templates/public.html
@@ -0,0 +1,16 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>{% block title %}{% endblock %} · Halo</title>
+<link rel="stylesheet" href="{{ crate::web::css_url() }}">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+{% block content %}{% endblock %}
+</main>
+</body>
+</html>
diff --git a/crates/server/templates/setup.html b/crates/server/templates/setup.html
new file mode 100644
index 0000000..0e95371
--- /dev/null
+++ b/crates/server/templates/setup.html
@@ -0,0 +1,26 @@
+{% extends "public.html" %}
+{% block title %}{% if first_admin %}Set up Halo{% else %}Reset admin{% endif %}{% endblock %}
+{% block content %}
+{% if first_admin %}
+<h1>Set up Halo</h1>
+<p>Create the first admin account. Admins can also sign in from the Halo app.</p>
+{% else %}
+<h1>Reset {{ username }}</h1>
+<p>Choose a new password and authenticator for this admin. Their admin sessions end, their devices are signed out, and the account is enabled again.</p>
+{% endif %}
+{% if let Some(error) = error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+<form method="post" action="/admin/setup" class="card">
+<input type="hidden" name="csrf" value="{{ csrf }}">
+<input type="hidden" name="token" value="{{ token }}">
+{% if first_admin %}
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="{{ username }}" autocomplete="username" autocapitalize="none" required>
+{% endif %}
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="new-password" minlength="8" required>
+<label for="confirm">Password again</label>
+<input id="confirm" name="confirm" type="password" autocomplete="new-password" minlength="8" required>
+{% include "totp_fields.html" %}
+<button type="submit">{% if first_admin %}Create admin{% else %}Reset{% endif %}</button>
+</form>
+{% endblock %}
diff --git a/crates/server/templates/signin.html b/crates/server/templates/signin.html
new file mode 100644
index 0000000..20a72e9
--- /dev/null
+++ b/crates/server/templates/signin.html
@@ -0,0 +1,16 @@
+{% extends "public.html" %}
+{% block title %}Sign in{% endblock %}
+{% block content %}
+<h1>Sign in</h1>
+{% if let Some(error) = error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+<form method="post" action="/admin/signin" class="card">
+<input type="hidden" name="csrf" value="{{ csrf }}">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="{{ username }}" autocomplete="username" autocapitalize="none" required autofocus>
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="current-password" required>
+<label for="code">Authenticator code</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Sign in</button>
+</form>
+{% endblock %}
diff --git a/crates/server/templates/totp_fields.html b/crates/server/templates/totp_fields.html
new file mode 100644
index 0000000..cf259e8
--- /dev/null
+++ b/crates/server/templates/totp_fields.html
@@ -0,0 +1,7 @@
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr">{{ totp.qr_svg|safe }}</div>
+<p>Key: <code>{{ totp.grouped }}</code></p>
+<input type="hidden" name="secret" value="{{ totp.secret }}">
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
diff --git a/crates/server/tests/common/browser.rs b/crates/server/tests/common/browser.rs
new file mode 100644
index 0000000..2059c7c
--- /dev/null
+++ b/crates/server/tests/common/browser.rs
@@ -0,0 +1,168 @@
+//! A minimal browser for the web admin tests: keeps cookies, doesn't follow
+//! redirects, and reads hidden form fields out of pages.
+
+use std::collections::HashMap;
+
+use halo_server::testing::{TestServer, TestUser};
+use reqwest::header::{HeaderMap, COOKIE, LOCATION, SET_COOKIE};
+use reqwest::{redirect, Client, StatusCode};
+
+pub struct Page {
+    pub status: StatusCode,
+    pub headers: HeaderMap,
+    pub body: String,
+}
+
+impl Page {
+    /// The `Location` of a redirect.
+    pub fn location(&self) -> &str {
+        self.headers
+            .get(LOCATION)
+            .and_then(|v| v.to_str().ok())
+            .unwrap_or("")
+    }
+
+    /// The `value` of the form field `name` (`name="…" value="…"`).
+    pub fn field(&self, name: &str) -> String {
+        field(&self.body, name).unwrap_or_else(|| panic!("no field {name} in:\n{}", self.body))
+    }
+
+    /// The raw `Set-Cookie` headers.
+    pub fn set_cookies(&self) -> Vec<String> {
+        self.headers
+            .get_all(SET_COOKIE)
+            .iter()
+            .map(|v| v.to_str().unwrap().to_string())
+            .collect()
+    }
+
+    pub fn assert_status(&self, status: u16) -> &Self {
+        assert_eq!(self.status.as_u16(), status, "{}", self.body);
+        self
+    }
+
+    pub fn assert_contains(&self, text: &str) -> &Self {
+        assert!(
+            self.body.contains(text),
+            "missing {text:?} in:\n{}",
+            self.body
+        );
+        self
+    }
+}
+
+/// The `value` of the first input named `name` in `html`.
+pub fn field(html: &str, name: &str) -> Option<String> {
+    let at = html.find(&format!("name=\"{name}\""))?;
+    let tag_end = at + html[at..].find('>')?;
+    let tag = &html[at..tag_end];
+    let start = tag.find("value=\"")? + "value=\"".len();
+    let end = tag[start..].find('"')?;
+    Some(tag[start..start + end].to_string())
+}
+
+pub struct Browser {
+    client: Client,
+    base: String,
+    pub cookies: HashMap<String, String>,
+}
+
+impl Browser {
+    pub fn new(server: &TestServer) -> Browser {
+        Browser {
+            client: Client::builder()
+                .redirect(redirect::Policy::none())
+                .build()
+                .unwrap(),
+            base: server.url(),
+            cookies: HashMap::new(),
+        }
+    }
+
+    fn cookie_header(&self) -> String {
+        self.cookies
+            .iter()
+            .map(|(k, v)| format!("{k}={v}"))
+            .collect::<Vec<_>>()
+            .join("; ")
+    }
+
+    async fn finish(&mut self, resp: reqwest::Response) -> Page {
+        let status = resp.status();
+        let headers = resp.headers().clone();
+        for value in headers.get_all(SET_COOKIE) {
+            let text = value.to_str().unwrap();
+            let pair = text.split(';').next().unwrap();
+            let (name, value) = pair.split_once('=').unwrap();
+            if value.is_empty() || text.contains("Max-Age=0") {
+                self.cookies.remove(name);
+            } else {
+                self.cookies.insert(name.to_string(), value.to_string());
+            }
+        }
+        let body = resp.text().await.unwrap();
+        Page {
+            status,
+            headers,
+            body,
+        }
+    }
+
+    pub async fn get(&mut self, path: &str) -> Page {
+        let resp = self
+            .client
+            .get(format!("{}{path}", self.base))
+            .header(COOKIE, self.cookie_header())
+            .send()
+            .await
+            .unwrap();
+        self.finish(resp).await
+    }
+
+    /// POSTs a form (`application/x-www-form-urlencoded`).
+    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Page {
+        let body = serde_urlencoded::to_string(fields).unwrap();
+        let resp = self
+            .client
+            .post(format!("{}{path}", self.base))
+            .header(COOKIE, self.cookie_header())
+            .header("content-type", "application/x-www-form-urlencoded")
+            .body(body)
+            .send()
+            .await
+            .unwrap();
+        self.finish(resp).await
+    }
+
+    /// [`Browser::post`] with owned values.
+    pub async fn post_owned(&mut self, path: &str, fields: &[(&str, String)]) -> Page {
+        let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
+        self.post(path, &refs).await
+    }
+
+    /// Signs in through the sign-in page; panics unless it works.
+    pub async fn sign_in(&mut self, server: &TestServer, user: &TestUser) -> Page {
+        let page = self.get("/admin/signin").await;
+        let csrf = page.field("csrf");
+        let code = server.totp(user);
+        let page = self
+            .post(
+                "/admin/signin",
+                &[
+                    ("csrf", &csrf),
+                    ("username", &user.username),
+                    ("password", &user.password),
+                    ("code", &code),
+                ],
+            )
+            .await;
+        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
+        assert_eq!(page.location(), "/admin");
+        page
+    }
+
+    /// The session's CSRF token, read from a signed-in page.
+    pub async fn csrf(&mut self, path: &str) -> String {
+        self.get(path).await.field("csrf")
+    }
+}
diff --git a/crates/server/tests/common/mod.rs b/crates/server/tests/common/mod.rs
index f81b2e1..3438b4c 100644
--- a/crates/server/tests/common/mod.rs
+++ b/crates/server/tests/common/mod.rs
@@ -1,6 +1,8 @@
 //! Helpers shared by the API tests.
 #![allow(dead_code)]
 
+pub mod browser;
+
 use halo_server::testing::{TestServer, TestUser};
 use halo_server_api::{ApiError, DeviceInfo, ErrorCode, SignInRequest, SignInResponse};
 use reqwest::{Client, Response, StatusCode};
diff --git a/crates/server/tests/snapshots/README.md b/crates/server/tests/snapshots/README.md
new file mode 100644
index 0000000..a1451c1
--- /dev/null
+++ b/crates/server/tests/snapshots/README.md
@@ -0,0 +1,12 @@
+# Web admin HTML snapshots
+
+Golden files for the web admin pages, one per page state. The tests in
+`src/web/snapshots.rs` render each askama template with fixed data (a fixed
+TOTP secret, CSRF token, ids and times) and compare the output byte for byte.
+
+After an intended change to a template, regenerate them and review the diff:
+
+```sh
+HALO_UPDATE_SNAPSHOTS=1 cargo test -p halo-server --lib web::snapshots
+git diff crates/server/tests/snapshots
+```
diff --git a/crates/server/tests/snapshots/message.html b/crates/server/tests/snapshots/message.html
new file mode 100644
index 0000000..6cb9e3d
--- /dev/null
+++ b/crates/server/tests/snapshots/message.html
@@ -0,0 +1,20 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Link not valid · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Link not valid</h1>
+<p>This link is invalid, used or expired. Ask an admin for a new one.</p>
+<p><a href="/admin">Go to the admin</a></p>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/setup_done.html b/crates/server/tests/snapshots/setup_done.html
new file mode 100644
index 0000000..b36cae9
--- /dev/null
+++ b/crates/server/tests/snapshots/setup_done.html
@@ -0,0 +1,20 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Admin created · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Admin created</h1>
+<p>The admin account is ready. Sign in with your password and the next code your authenticator shows: the code you just entered can&#39;t be used again.</p>
+<p><a href="/admin/signin">Sign in</a></p>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/setup_done_reset.html b/crates/server/tests/snapshots/setup_done_reset.html
new file mode 100644
index 0000000..4274480
--- /dev/null
+++ b/crates/server/tests/snapshots/setup_done_reset.html
@@ -0,0 +1,20 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Admin reset · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Admin reset</h1>
+<p>The password and authenticator are reset, the account is enabled and its devices are signed out. Sign in with the new password and the next code your authenticator shows: the code you just entered can&#39;t be used again.</p>
+<p><a href="/admin/signin">Sign in</a></p>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/setup_first_admin.html b/crates/server/tests/snapshots/setup_first_admin.html
new file mode 100644
index 0000000..b4170d3
--- /dev/null
+++ b/crates/server/tests/snapshots/setup_first_admin.html
@@ -0,0 +1,42 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Set up Halo · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+
+<h1>Set up Halo</h1>
+<p>Create the first admin account. Admins can also sign in from the Halo app.</p>
+
+
+<form method="post" action="/admin/setup" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input type="hidden" name="token" value="setup-token">
+
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocomplete="username" autocapitalize="none" required>
+
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="new-password" minlength="8" required>
+<label for="confirm">Password again</label>
+<input id="confirm" name="confirm" type="password" autocomplete="new-password" minlength="8" required>
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr"><svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="245" height="245" viewBox="0 0 245 245" shape-rendering="crispEdges"><rect x="0" y="0" width="245" height="245" fill="#fff"/><path fill="#000" d="M20 20h5v5H20V20M25 20h5v5H25V20M30 20h5v5H30V20M35 20h5v5H35V20M40 20h5v5H40V20M45 20h5v5H45V20M50 20h5v5H50V20M65 20h5v5H65V20M70 20h5v5H70V20M75 20h5v5H75V20M80 20h5v5H80V20M85 20h5v5H85V20M90 20h5v5H90V20M100 20h5v5H100V20M105 20h5v5H105V20M115 20h5v5H115V20M125 20h5v5H125V20M130 20h5v5H130V20M135 20h5v5H135V20M140 20h5v5H140V20M145 20h5v5H145V20M150 20h5v5H150V20M175 20h5v5H175V20M190 20h5v5H190V20M195 20h5v5H195V20M200 20h5v5H200V20M205 20h5v5H205V20M210 20h5v5H210V20M215 20h5v5H215V20M220 20h5v5H220V20M20 25h5v5H20V25M50 25h5v5H50V25M65 25h5v5H65V25M70 25h5v5H70V25M75 25h5v5H75V25M80 25h5v5H80V25M85 25h5v5H85V25M95 25h5v5H95V25M100 25h5v5H100V25M110 25h5v5H110V25M115 25h5v5H115V25M125 25h5v5H125V25M130 25h5v5H130V25M135 25h5v5H135V25M140 25h5v5H140V25M145 25h5v5H145V25M155 25h5v5H155V25M165 25h5v5H165V25M170 25h5v5H170V25M175 25h5v5H175V25M180 25h5v5H180V25M190 25h5v5H190V25M220 25h5v5H220V25M20 30h5v5H20V30M30 30h5v5H30V30M35 30h5v5H35V30M40 30h5v5H40V30M50 30h5v5H50V30M60 30h5v5H60V30M80 30h5v5H80V30M85 30h5v5H85V30M100 30h5v5H100V30M110 30h5v5H110V30M120 30h5v5H120V30M140 30h5v5H140V30M150 30h5v5H150V30M155 30h5v5H155V30M160 30h5v5H160V30M165 30h5v5H165V30M190 30h5v5H190V30M200 30h5v5H200V30M205 30h5v5H205V30M210 30h5v5H210V30M220 30h5v5H220V30M20 35h5v5H20V35M30 35h5v5H30V35M35 35h5v5H35V35M40 35h5v5H40V35M50 35h5v5H50V35M60 35h5v5H60V35M70 35h5v5H70V35M75 35h5v5H75V35M80 35h5v5H80V35M90 35h5v5H90V35M110 35h5v5H110V35M120 35h5v5H120V35M155 35h5v5H155V35M160 35h5v5H160V35M165 35h5v5H165V35M170 35h5v5H170V35M175 35h5v5H175V35M180 35h5v5H180V35M190 35h5v5H190V35M200 35h5v5H200V35M205 35h5v5H205V35M210 35h5v5H210V35M220 35h5v5H220V35M20 40h5v5H20V40M30 40h5v5H30V40M35 40h5v5H35V40M40 40h5v5H40V40M50 40h5v5H50V40M60 40h5v5H60V40M65 40h5v5H65V40M75 40h5v5H75V40M80 40h5v5H80V40M90 40h5v5H90V40M105 40h5v5H105V40M110 40h5v5H110V40M120 40h5v5H120V40M130 40h5v5H130V40M135 40h5v5H135V40M150 40h5v5H150V40M155 40h5v5H155V40M165 40h5v5H165V40M180 40h5v5H180V40M190 40h5v5H190V40M200 40h5v5H200V40M205 40h5v5H205V40M210 40h5v5H210V40M220 40h5v5H220V40M20 45h5v5H20V45M50 45h5v5H50V45M60 45h5v5H60V45M70 45h5v5H70V45M75 45h5v5H75V45M85 45h5v5H85V45M90 45h5v5H90V45M110 45h5v5H110V45M130 45h5v5H130V45M135 45h5v5H135V45M165 45h5v5H165V45M175 45h5v5H175V45M180 45h5v5H180V45M190 45h5v5H190V45M220 45h5v5H220V45M20 50h5v5H20V50M25 50h5v5H25V50M30 50h5v5H30V50M35 50h5v5H35V50M40 50h5v5H40V50M45 50h5v5H45V50M50 50h5v5H50V50M60 50h5v5H60V50M70 50h5v5H70V50M80 50h5v5H80V50M90 50h5v5H90V50M100 50h5v5H100V50M110 50h5v5H110V50M120 50h5v5H120V50M130 50h5v5H130V50M140 50h5v5H140V50M150 50h5v5H150V50M160 50h5v5H160V50M170 50h5v5H170V50M180 50h5v5H180V50M190 50h5v5H190V50M195 50h5v5H195V50M200 50h5v5H200V50M205 50h5v5H205V50M210 50h5v5H210V50M215 50h5v5H215V50M220 50h5v5H220V50M60 55h5v5H60V55M70 55h5v5H70V55M85 55h5v5H85V55M95 55h5v5H95V55M100 55h5v5H100V55M115 55h5v5H115V55M120 55h5v5H120V55M125 55h5v5H125V55M130 55h5v5H130V55M140 55h5v5H140V55M155 55h5v5H155V55M20 60h5v5H20V60M30 60h5v5H30V60M35 60h5v5H35V60M40 60h5v5H40V60M45 60h5v5H45V60M50 60h5v5H50V60M70 60h5v5H70V60M75 60h5v5H75V60M85 60h5v5H85V60M90 60h5v5H90V60M95 60h5v5H95V60M105 60h5v5H105V60M115 60h5v5H115V60M135 60h5v5H135V60M140 60h5v5H140V60M145 60h5v5H145V60M160 60h5v5H160V60M165 60h5v5H165V60M170 60h5v5H170V60M190 60h5v5H190V60M195 60h5v5H195V60M200 60h5v5H200V60M205 60h5v5H205V60M210 60h5v5H210V60M30 65h5v5H30V65M40 65h5v5H40V65M45 65h5v5H45V65M55 65h5v5H55V65M60 65h5v5H60V65M80 65h5v5H80V65M85 65h5v5H85V65M90 65h5v5H90V65M110 65h5v5H110V65M115 65h5v5H115V65M120 65h5v5H120V65M125 65h5v5H125V65M130 65h5v5H130V65M135 65h5v5H135V65M145 65h5v5H145V65M160 65h5v5H160V65M170 65h5v5H170V65M175 65h5v5H175V65M200 65h5v5H200V65M205 65h5v5H205V65M210 65h5v5H210V65M215 65h5v5H215V65M220 65h5v5H220V65M20 70h5v5H20V70M45 70h5v5H45V70M50 70h5v5H50V70M55 70h5v5H55V70M65 70h5v5H65V70M85 70h5v5H85V70M95 70h5v5H95V70M100 70h5v5H100V70M120 70h5v5H120V70M140 70h5v5H140V70M145 70h5v5H145V70M150 70h5v5H150V70M155 70h5v5H155V70M170 70h5v5H170V70M185 70h5v5H185V70M190 70h5v5H190V70M195 70h5v5H195V70M205 70h5v5H205V70M210 70h5v5H210V70M215 70h5v5H215V70M220 70h5v5H220V70M20 75h5v5H20V75M25 75h5v5H25V75M35 75h5v5H35V75M40 75h5v5H40V75M55 75h5v5H55V75M65 75h5v5H65V75M80 75h5v5H80V75M105 75h5v5H105V75M120 75h5v5H120V75M125 75h5v5H125V75M155 75h5v5H155V75M160 75h5v5H160V75M170 75h5v5H170V75M175 75h5v5H175V75M185 75h5v5H185V75M195 75h5v5H195V75M200 75h5v5H200V75M205 75h5v5H205V75M215 75h5v5H215V75M220 75h5v5H220V75M35 80h5v5H35V80M50 80h5v5H50V80M85 80h5v5H85V80M100 80h5v5H100V80M105 80h5v5H105V80M110 80h5v5H110V80M115 80h5v5H115V80M120 80h5v5H120V80M125 80h5v5H125V80M135 80h5v5H135V80M150 80h5v5H150V80M155 80h5v5H155V80M160 80h5v5H160V80M165 80h5v5H165V80M170 80h5v5H170V80M175 80h5v5H175V80M180 80h5v5H180V80M185 80h5v5H185V80M190 80h5v5H190V80M195 80h5v5H195V80M205 80h5v5H205V80M210 80h5v5H210V80M220 80h5v5H220V80M20 85h5v5H20V85M25 85h5v5H25V85M35 85h5v5H35V85M45 85h5v5H45V85M65 85h5v5H65V85M70 85h5v5H70V85M75 85h5v5H75V85M80 85h5v5H80V85M90 85h5v5H90V85M95 85h5v5H95V85M100 85h5v5H100V85M105 85h5v5H105V85M110 85h5v5H110V85M125 85h5v5H125V85M135 85h5v5H135V85M140 85h5v5H140V85M155 85h5v5H155V85M165 85h5v5H165V85M175 85h5v5H175V85M195 85h5v5H195V85M200 85h5v5H200V85M205 85h5v5H205V85M215 85h5v5H215V85M220 85h5v5H220V85M20 90h5v5H20V90M30 90h5v5H30V90M35 90h5v5H35V90M40 90h5v5H40V90M45 90h5v5H45V90M50 90h5v5H50V90M60 90h5v5H60V90M70 90h5v5H70V90M105 90h5v5H105V90M110 90h5v5H110V90M115 90h5v5H115V90M120 90h5v5H120V90M130 90h5v5H130V90M165 90h5v5H165V90M170 90h5v5H170V90M175 90h5v5H175V90M195 90h5v5H195V90M200 90h5v5H200V90M205 90h5v5H205V90M215 90h5v5H215V90M220 90h5v5H220V90M35 95h5v5H35V95M40 95h5v5H40V95M60 95h5v5H60V95M80 95h5v5H80V95M85 95h5v5H85V95M100 95h5v5H100V95M110 95h5v5H110V95M125 95h5v5H125V95M140 95h5v5H140V95M145 95h5v5H145V95M160 95h5v5H160V95M165 95h5v5H165V95M170 95h5v5H170V95M180 95h5v5H180V95M195 95h5v5H195V95M200 95h5v5H200V95M205 95h5v5H205V95M215 95h5v5H215V95M220 95h5v5H220V95M25 100h5v5H25V100M30 100h5v5H30V100M35 100h5v5H35V100M40 100h5v5H40V100M45 100h5v5H45V100M50 100h5v5H50V100M55 100h5v5H55V100M60 100h5v5H60V100M70 100h5v5H70V100M75 100h5v5H75V100M85 100h5v5H85V100M105 100h5v5H105V100M110 100h5v5H110V100M115 100h5v5H115V100M120 100h5v5H120V100M135 100h5v5H135V100M145 100h5v5H145V100M165 100h5v5H165V100M170 100h5v5H170V100M180 100h5v5H180V100M195 100h5v5H195V100M210 100h5v5H210V100M215 100h5v5H215V100M220 100h5v5H220V100M25 105h5v5H25V105M30 105h5v5H30V105M45 105h5v5H45V105M60 105h5v5H60V105M85 105h5v5H85V105M90 105h5v5H90V105M115 105h5v5H115V105M125 105h5v5H125V105M130 105h5v5H130V105M135 105h5v5H135V105M140 105h5v5H140V105M150 105h5v5H150V105M175 105h5v5H175V105M190 105h5v5H190V105M195 105h5v5H195V105M200 105h5v5H200V105M215 105h5v5H215V105M220 105h5v5H220V105M25 110h5v5H25V110M30 110h5v5H30V110M35 110h5v5H35V110M45 110h5v5H45V110M50 110h5v5H50V110M55 110h5v5H55V110M60 110h5v5H60V110M65 110h5v5H65V110M70 110h5v5H70V110M80 110h5v5H80V110M85 110h5v5H85V110M110 110h5v5H110V110M120 110h5v5H120V110M130 110h5v5H130V110M145 110h5v5H145V110M175 110h5v5H175V110M180 110h5v5H180V110M195 110h5v5H195V110M200 110h5v5H200V110M205 110h5v5H205V110M25 115h5v5H25V115M35 115h5v5H35V115M40 115h5v5H40V115M65 115h5v5H65V115M75 115h5v5H75V115M80 115h5v5H80V115M85 115h5v5H85V115M110 115h5v5H110V115M130 115h5v5H130V115M135 115h5v5H135V115M140 115h5v5H140V115M150 115h5v5H150V115M160 115h5v5H160V115M165 115h5v5H165V115M170 115h5v5H170V115M185 115h5v5H185V115M200 115h5v5H200V115M220 115h5v5H220V115M20 120h5v5H20V120M30 120h5v5H30V120M50 120h5v5H50V120M55 120h5v5H55V120M65 120h5v5H65V120M70 120h5v5H70V120M95 120h5v5H95V120M110 120h5v5H110V120M115 120h5v5H115V120M120 120h5v5H120V120M145 120h5v5H145V120M165 120h5v5H165V120M170 120h5v5H170V120M175 120h5v5H175V120M185 120h5v5H185V120M195 120h5v5H195V120M200 120h5v5H200V120M205 120h5v5H205V120M210 120h5v5H210V120M215 120h5v5H215V120M20 125h5v5H20V125M25 125h5v5H25V125M40 125h5v5H40V125M55 125h5v5H55V125M70 125h5v5H70V125M75 125h5v5H75V125M95 125h5v5H95V125M100 125h5v5H100V125M105 125h5v5H105V125M110 125h5v5H110V125M130 125h5v5H130V125M140 125h5v5H140V125M145 125h5v5H145V125M150 125h5v5H150V125M160 125h5v5H160V125M165 125h5v5H165V125M190 125h5v5H190V125M210 125h5v5H210V125M215 125h5v5H215V125M220 125h5v5H220V125M25 130h5v5H25V130M30 130h5v5H30V130M45 130h5v5H45V130M50 130h5v5H50V130M55 130h5v5H55V130M60 130h5v5H60V130M65 130h5v5H65V130M70 130h5v5H70V130M80 130h5v5H80V130M85 130h5v5H85V130M90 130h5v5H90V130M105 130h5v5H105V130M115 130h5v5H115V130M120 130h5v5H120V130M135 130h5v5H135V130M145 130h5v5H145V130M150 130h5v5H150V130M165 130h5v5H165V130M180 130h5v5H180V130M185 130h5v5H185V130M200 130h5v5H200V130M205 130h5v5H205V130M20 135h5v5H20V135M25 135h5v5H25V135M40 135h5v5H40V135M70 135h5v5H70V135M90 135h5v5H90V135M100 135h5v5H100V135M110 135h5v5H110V135M125 135h5v5H125V135M135 135h5v5H135V135M150 135h5v5H150V135M155 135h5v5H155V135M160 135h5v5H160V135M190 135h5v5H190V135M200 135h5v5H200V135M210 135h5v5H210V135M25 140h5v5H25V140M35 140h5v5H35V140M50 140h5v5H50V140M55 140h5v5H55V140M60 140h5v5H60V140M70 140h5v5H70V140M85 140h5v5H85V140M95 140h5v5H95V140M105 140h5v5H105V140M110 140h5v5H110V140M130 140h5v5H130V140M140 140h5v5H140V140M150 140h5v5H150V140M160 140h5v5H160V140M165 140h5v5H165V140M180 140h5v5H180V140M185 140h5v5H185V140M195 140h5v5H195V140M200 140h5v5H200V140M210 140h5v5H210V140M215 140h5v5H215V140M55 145h5v5H55V145M60 145h5v5H60V145M90 145h5v5H90V145M115 145h5v5H115V145M120 145h5v5H120V145M125 145h5v5H125V145M135 145h5v5H135V145M160 145h5v5H160V145M165 145h5v5H165V145M175 145h5v5H175V145M190 145h5v5H190V145M200 145h5v5H200V145M205 145h5v5H205V145M20 150h5v5H20V150M25 150h5v5H25V150M30 150h5v5H30V150M45 150h5v5H45V150M50 150h5v5H50V150M70 150h5v5H70V150M75 150h5v5H75V150M95 150h5v5H95V150M105 150h5v5H105V150M110 150h5v5H110V150M125 150h5v5H125V150M130 150h5v5H130V150M150 150h5v5H150V150M155 150h5v5H155V150M160 150h5v5H160V150M165 150h5v5H165V150M185 150h5v5H185V150M215 150h5v5H215V150M220 150h5v5H220V150M20 155h5v5H20V155M40 155h5v5H40V155M45 155h5v5H45V155M65 155h5v5H65V155M95 155h5v5H95V155M110 155h5v5H110V155M120 155h5v5H120V155M125 155h5v5H125V155M130 155h5v5H130V155M140 155h5v5H140V155M145 155h5v5H145V155M160 155h5v5H160V155M190 155h5v5H190V155M200 155h5v5H200V155M205 155h5v5H205V155M215 155h5v5H215V155M220 155h5v5H220V155M25 160h5v5H25V160M35 160h5v5H35V160M40 160h5v5H40V160M50 160h5v5H50V160M55 160h5v5H55V160M65 160h5v5H65V160M75 160h5v5H75V160M80 160h5v5H80V160M105 160h5v5H105V160M120 160h5v5H120V160M125 160h5v5H125V160M130 160h5v5H130V160M150 160h5v5H150V160M160 160h5v5H160V160M165 160h5v5H165V160M170 160h5v5H170V160M175 160h5v5H175V160M180 160h5v5H180V160M185 160h5v5H185V160M205 160h5v5H205V160M210 160h5v5H210V160M20 165h5v5H20V165M55 165h5v5H55V165M60 165h5v5H60V165M85 165h5v5H85V165M95 165h5v5H95V165M100 165h5v5H100V165M110 165h5v5H110V165M125 165h5v5H125V165M130 165h5v5H130V165M135 165h5v5H135V165M140 165h5v5H140V165M155 165h5v5H155V165M170 165h5v5H170V165M175 165h5v5H175V165M190 165h5v5H190V165M195 165h5v5H195V165M200 165h5v5H200V165M215 165h5v5H215V165M20 170h5v5H20V170M35 170h5v5H35V170M50 170h5v5H50V170M60 170h5v5H60V170M75 170h5v5H75V170M95 170h5v5H95V170M100 170h5v5H100V170M115 170h5v5H115V170M135 170h5v5H135V170M140 170h5v5H140V170M145 170h5v5H145V170M150 170h5v5H150V170M160 170h5v5H160V170M165 170h5v5H165V170M170 170h5v5H170V170M205 170h5v5H205V170M210 170h5v5H210V170M215 170h5v5H215V170M220 170h5v5H220V170M20 175h5v5H20V175M30 175h5v5H30V175M35 175h5v5H35V175M90 175h5v5H90V175M95 175h5v5H95V175M100 175h5v5H100V175M110 175h5v5H110V175M115 175h5v5H115V175M120 175h5v5H120V175M130 175h5v5H130V175M135 175h5v5H135V175M140 175h5v5H140V175M155 175h5v5H155V175M165 175h5v5H165V175M170 175h5v5H170V175M175 175h5v5H175V175M185 175h5v5H185V175M200 175h5v5H200V175M205 175h5v5H205V175M215 175h5v5H215V175M220 175h5v5H220V175M20 180h5v5H20V180M30 180h5v5H30V180M40 180h5v5H40V180M50 180h5v5H50V180M65 180h5v5H65V180M75 180h5v5H75V180M85 180h5v5H85V180M95 180h5v5H95V180M105 180h5v5H105V180M110 180h5v5H110V180M115 180h5v5H115V180M120 180h5v5H120V180M145 180h5v5H145V180M160 180h5v5H160V180M165 180h5v5H165V180M170 180h5v5H170V180M180 180h5v5H180V180M185 180h5v5H185V180M190 180h5v5H190V180M195 180h5v5H195V180M200 180h5v5H200V180M205 180h5v5H205V180M210 180h5v5H210V180M60 185h5v5H60V185M65 185h5v5H65V185M70 185h5v5H70V185M85 185h5v5H85V185M90 185h5v5H90V185M105 185h5v5H105V185M115 185h5v5H115V185M125 185h5v5H125V185M130 185h5v5H130V185M140 185h5v5H140V185M145 185h5v5H145V185M150 185h5v5H150V185M155 185h5v5H155V185M165 185h5v5H165V185M175 185h5v5H175V185M180 185h5v5H180V185M200 185h5v5H200V185M220 185h5v5H220V185M20 190h5v5H20V190M25 190h5v5H25V190M30 190h5v5H30V190M35 190h5v5H35V190M40 190h5v5H40V190M45 190h5v5H45V190M50 190h5v5H50V190M90 190h5v5H90V190M100 190h5v5H100V190M105 190h5v5H105V190M115 190h5v5H115V190M120 190h5v5H120V190M135 190h5v5H135V190M155 190h5v5H155V190M160 190h5v5H160V190M165 190h5v5H165V190M170 190h5v5H170V190M175 190h5v5H175V190M180 190h5v5H180V190M190 190h5v5H190V190M200 190h5v5H200V190M20 195h5v5H20V195M50 195h5v5H50V195M60 195h5v5H60V195M75 195h5v5H75V195M100 195h5v5H100V195M105 195h5v5H105V195M110 195h5v5H110V195M115 195h5v5H115V195M120 195h5v5H120V195M125 195h5v5H125V195M135 195h5v5H135V195M155 195h5v5H155V195M170 195h5v5H170V195M180 195h5v5H180V195M200 195h5v5H200V195M205 195h5v5H205V195M210 195h5v5H210V195M220 195h5v5H220V195M20 200h5v5H20V200M30 200h5v5H30V200M35 200h5v5H35V200M40 200h5v5H40V200M50 200h5v5H50V200M60 200h5v5H60V200M65 200h5v5H65V200M75 200h5v5H75V200M80 200h5v5H80V200M85 200h5v5H85V200M90 200h5v5H90V200M125 200h5v5H125V200M140 200h5v5H140V200M145 200h5v5H145V200M165 200h5v5H165V200M170 200h5v5H170V200M175 200h5v5H175V200M180 200h5v5H180V200M185 200h5v5H185V200M190 200h5v5H190V200M195 200h5v5H195V200M200 200h5v5H200V200M220 200h5v5H220V200M20 205h5v5H20V205M30 205h5v5H30V205M35 205h5v5H35V205M40 205h5v5H40V205M50 205h5v5H50V205M60 205h5v5H60V205M70 205h5v5H70V205M80 205h5v5H80V205M90 205h5v5H90V205M95 205h5v5H95V205M105 205h5v5H105V205M110 205h5v5H110V205M120 205h5v5H120V205M125 205h5v5H125V205M130 205h5v5H130V205M135 205h5v5H135V205M140 205h5v5H140V205M145 205h5v5H145V205M150 205h5v5H150V205M160 205h5v5H160V205M205 205h5v5H205V205M215 205h5v5H215V205M220 205h5v5H220V205M20 210h5v5H20V210M30 210h5v5H30V210M35 210h5v5H35V210M40 210h5v5H40V210M50 210h5v5H50V210M60 210h5v5H60V210M75 210h5v5H75V210M85 210h5v5H85V210M110 210h5v5H110V210M120 210h5v5H120V210M125 210h5v5H125V210M155 210h5v5H155V210M160 210h5v5H160V210M175 210h5v5H175V210M185 210h5v5H185V210M190 210h5v5H190V210M195 210h5v5H195V210M200 210h5v5H200V210M215 210h5v5H215V210M20 215h5v5H20V215M50 215h5v5H50V215M65 215h5v5H65V215M90 215h5v5H90V215M95 215h5v5H95V215M100 215h5v5H100V215M115 215h5v5H115V215M125 215h5v5H125V215M130 215h5v5H130V215M135 215h5v5H135V215M170 215h5v5H170V215M180 215h5v5H180V215M190 215h5v5H190V215M200 215h5v5H200V215M215 215h5v5H215V215M20 220h5v5H20V220M25 220h5v5H25V220M30 220h5v5H30V220M35 220h5v5H35V220M40 220h5v5H40V220M45 220h5v5H45V220M50 220h5v5H50V220M60 220h5v5H60V220M70 220h5v5H70V220M75 220h5v5H75V220M80 220h5v5H80V220M105 220h5v5H105V220M115 220h5v5H115V220M130 220h5v5H130V220M140 220h5v5H140V220M145 220h5v5H145V220M150 220h5v5H150V220M165 220h5v5H165V220M200 220h5v5H200V220M210 220h5v5H210V220"/></svg></div>
+<p>Key: <code>AEBA GBAF AYDQ QCIK BMGA 2DQP CAIR EEYU</code></p>
+<input type="hidden" name="secret" value="AEBAGBAFAYDQQCIKBMGA2DQPCAIREEYU">
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Create admin</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/setup_reset_admin.html b/crates/server/tests/snapshots/setup_reset_admin.html
new file mode 100644
index 0000000..89d0579
--- /dev/null
+++ b/crates/server/tests/snapshots/setup_reset_admin.html
@@ -0,0 +1,39 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Reset admin · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+
+<h1>Reset root</h1>
+<p>Choose a new password and authenticator for this admin. Their admin sessions end, their devices are signed out, and the account is enabled again.</p>
+
+<div class="error" role="alert">That code is wrong; check the time on your phone.</div>
+<form method="post" action="/admin/setup" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input type="hidden" name="token" value="reset-token">
+
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="new-password" minlength="8" required>
+<label for="confirm">Password again</label>
+<input id="confirm" name="confirm" type="password" autocomplete="new-password" minlength="8" required>
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr"><svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="245" height="245" viewBox="0 0 245 245" shape-rendering="crispEdges"><rect x="0" y="0" width="245" height="245" fill="#fff"/><path fill="#000" d="M20 20h5v5H20V20M25 20h5v5H25V20M30 20h5v5H30V20M35 20h5v5H35V20M40 20h5v5H40V20M45 20h5v5H45V20M50 20h5v5H50V20M60 20h5v5H60V20M70 20h5v5H70V20M80 20h5v5H80V20M85 20h5v5H85V20M90 20h5v5H90V20M95 20h5v5H95V20M105 20h5v5H105V20M120 20h5v5H120V20M125 20h5v5H125V20M140 20h5v5H140V20M145 20h5v5H145V20M160 20h5v5H160V20M165 20h5v5H165V20M180 20h5v5H180V20M190 20h5v5H190V20M195 20h5v5H195V20M200 20h5v5H200V20M205 20h5v5H205V20M210 20h5v5H210V20M215 20h5v5H215V20M220 20h5v5H220V20M20 25h5v5H20V25M50 25h5v5H50V25M60 25h5v5H60V25M90 25h5v5H90V25M95 25h5v5H95V25M110 25h5v5H110V25M115 25h5v5H115V25M120 25h5v5H120V25M125 25h5v5H125V25M130 25h5v5H130V25M140 25h5v5H140V25M150 25h5v5H150V25M155 25h5v5H155V25M180 25h5v5H180V25M190 25h5v5H190V25M220 25h5v5H220V25M20 30h5v5H20V30M30 30h5v5H30V30M35 30h5v5H35V30M40 30h5v5H40V30M50 30h5v5H50V30M60 30h5v5H60V30M70 30h5v5H70V30M80 30h5v5H80V30M85 30h5v5H85V30M110 30h5v5H110V30M135 30h5v5H135V30M145 30h5v5H145V30M150 30h5v5H150V30M155 30h5v5H155V30M160 30h5v5H160V30M165 30h5v5H165V30M170 30h5v5H170V30M190 30h5v5H190V30M200 30h5v5H200V30M205 30h5v5H205V30M210 30h5v5H210V30M220 30h5v5H220V30M20 35h5v5H20V35M30 35h5v5H30V35M35 35h5v5H35V35M40 35h5v5H40V35M50 35h5v5H50V35M65 35h5v5H65V35M75 35h5v5H75V35M95 35h5v5H95V35M100 35h5v5H100V35M110 35h5v5H110V35M115 35h5v5H115V35M120 35h5v5H120V35M125 35h5v5H125V35M130 35h5v5H130V35M140 35h5v5H140V35M145 35h5v5H145V35M150 35h5v5H150V35M160 35h5v5H160V35M165 35h5v5H165V35M170 35h5v5H170V35M175 35h5v5H175V35M190 35h5v5H190V35M200 35h5v5H200V35M205 35h5v5H205V35M210 35h5v5H210V35M220 35h5v5H220V35M20 40h5v5H20V40M30 40h5v5H30V40M35 40h5v5H35V40M40 40h5v5H40V40M50 40h5v5H50V40M60 40h5v5H60V40M65 40h5v5H65V40M75 40h5v5H75V40M90 40h5v5H90V40M100 40h5v5H100V40M105 40h5v5H105V40M110 40h5v5H110V40M115 40h5v5H115V40M120 40h5v5H120V40M130 40h5v5H130V40M135 40h5v5H135V40M140 40h5v5H140V40M155 40h5v5H155V40M160 40h5v5H160V40M175 40h5v5H175V40M180 40h5v5H180V40M190 40h5v5H190V40M200 40h5v5H200V40M205 40h5v5H205V40M210 40h5v5H210V40M220 40h5v5H220V40M20 45h5v5H20V45M50 45h5v5H50V45M65 45h5v5H65V45M90 45h5v5H90V45M105 45h5v5H105V45M115 45h5v5H115V45M120 45h5v5H120V45M125 45h5v5H125V45M135 45h5v5H135V45M140 45h5v5H140V45M160 45h5v5H160V45M190 45h5v5H190V45M220 45h5v5H220V45M20 50h5v5H20V50M25 50h5v5H25V50M30 50h5v5H30V50M35 50h5v5H35V50M40 50h5v5H40V50M45 50h5v5H45V50M50 50h5v5H50V50M60 50h5v5H60V50M70 50h5v5H70V50M80 50h5v5H80V50M90 50h5v5H90V50M100 50h5v5H100V50M110 50h5v5H110V50M120 50h5v5H120V50M130 50h5v5H130V50M140 50h5v5H140V50M150 50h5v5H150V50M160 50h5v5H160V50M170 50h5v5H170V50M180 50h5v5H180V50M190 50h5v5H190V50M195 50h5v5H195V50M200 50h5v5H200V50M205 50h5v5H205V50M210 50h5v5H210V50M215 50h5v5H215V50M220 50h5v5H220V50M75 55h5v5H75V55M85 55h5v5H85V55M90 55h5v5H90V55M110 55h5v5H110V55M115 55h5v5H115V55M130 55h5v5H130V55M135 55h5v5H135V55M140 55h5v5H140V55M145 55h5v5H145V55M150 55h5v5H150V55M155 55h5v5H155V55M160 55h5v5H160V55M175 55h5v5H175V55M180 55h5v5H180V55M20 60h5v5H20V60M35 60h5v5H35V60M40 60h5v5H40V60M45 60h5v5H45V60M50 60h5v5H50V60M55 60h5v5H55V60M60 60h5v5H60V60M70 60h5v5H70V60M75 60h5v5H75V60M85 60h5v5H85V60M90 60h5v5H90V60M105 60h5v5H105V60M110 60h5v5H110V60M115 60h5v5H115V60M120 60h5v5H120V60M130 60h5v5H130V60M140 60h5v5H140V60M165 60h5v5H165V60M170 60h5v5H170V60M175 60h5v5H175V60M185 60h5v5H185V60M200 60h5v5H200V60M210 60h5v5H210V60M215 60h5v5H215V60M220 60h5v5H220V60M20 65h5v5H20V65M25 65h5v5H25V65M55 65h5v5H55V65M90 65h5v5H90V65M100 65h5v5H100V65M115 65h5v5H115V65M135 65h5v5H135V65M150 65h5v5H150V65M155 65h5v5H155V65M165 65h5v5H165V65M170 65h5v5H170V65M175 65h5v5H175V65M180 65h5v5H180V65M185 65h5v5H185V65M200 65h5v5H200V65M205 65h5v5H205V65M25 70h5v5H25V70M35 70h5v5H35V70M45 70h5v5H45V70M50 70h5v5H50V70M60 70h5v5H60V70M70 70h5v5H70V70M85 70h5v5H85V70M90 70h5v5H90V70M110 70h5v5H110V70M125 70h5v5H125V70M130 70h5v5H130V70M135 70h5v5H135V70M140 70h5v5H140V70M155 70h5v5H155V70M180 70h5v5H180V70M185 70h5v5H185V70M205 70h5v5H205V70M215 70h5v5H215V70M220 70h5v5H220V70M30 75h5v5H30V75M45 75h5v5H45V75M55 75h5v5H55V75M75 75h5v5H75V75M80 75h5v5H80V75M85 75h5v5H85V75M100 75h5v5H100V75M105 75h5v5H105V75M110 75h5v5H110V75M115 75h5v5H115V75M120 75h5v5H120V75M135 75h5v5H135V75M145 75h5v5H145V75M165 75h5v5H165V75M175 75h5v5H175V75M185 75h5v5H185V75M195 75h5v5H195V75M200 75h5v5H200V75M205 75h5v5H205V75M215 75h5v5H215V75M220 75h5v5H220V75M20 80h5v5H20V80M30 80h5v5H30V80M35 80h5v5H35V80M40 80h5v5H40V80M45 80h5v5H45V80M50 80h5v5H50V80M55 80h5v5H55V80M60 80h5v5H60V80M65 80h5v5H65V80M75 80h5v5H75V80M80 80h5v5H80V80M90 80h5v5H90V80M100 80h5v5H100V80M120 80h5v5H120V80M125 80h5v5H125V80M145 80h5v5H145V80M155 80h5v5H155V80M170 80h5v5H170V80M185 80h5v5H185V80M190 80h5v5H190V80M215 80h5v5H215V80M20 85h5v5H20V85M40 85h5v5H40V85M45 85h5v5H45V85M55 85h5v5H55V85M60 85h5v5H60V85M80 85h5v5H80V85M85 85h5v5H85V85M90 85h5v5H90V85M95 85h5v5H95V85M100 85h5v5H100V85M110 85h5v5H110V85M115 85h5v5H115V85M120 85h5v5H120V85M130 85h5v5H130V85M135 85h5v5H135V85M140 85h5v5H140V85M145 85h5v5H145V85M150 85h5v5H150V85M170 85h5v5H170V85M180 85h5v5H180V85M185 85h5v5H185V85M190 85h5v5H190V85M200 85h5v5H200V85M205 85h5v5H205V85M210 85h5v5H210V85M215 85h5v5H215V85M220 85h5v5H220V85M25 90h5v5H25V90M40 90h5v5H40V90M45 90h5v5H45V90M50 90h5v5H50V90M75 90h5v5H75V90M85 90h5v5H85V90M115 90h5v5H115V90M130 90h5v5H130V90M135 90h5v5H135V90M140 90h5v5H140V90M150 90h5v5H150V90M155 90h5v5H155V90M165 90h5v5H165V90M170 90h5v5H170V90M180 90h5v5H180V90M190 90h5v5H190V90M200 90h5v5H200V90M210 90h5v5H210V90M215 90h5v5H215V90M220 90h5v5H220V90M20 95h5v5H20V95M60 95h5v5H60V95M65 95h5v5H65V95M90 95h5v5H90V95M95 95h5v5H95V95M100 95h5v5H100V95M110 95h5v5H110V95M120 95h5v5H120V95M125 95h5v5H125V95M150 95h5v5H150V95M155 95h5v5H155V95M160 95h5v5H160V95M165 95h5v5H165V95M170 95h5v5H170V95M175 95h5v5H175V95M180 95h5v5H180V95M185 95h5v5H185V95M190 95h5v5H190V95M195 95h5v5H195V95M200 95h5v5H200V95M205 95h5v5H205V95M210 95h5v5H210V95M215 95h5v5H215V95M220 95h5v5H220V95M30 100h5v5H30V100M50 100h5v5H50V100M65 100h5v5H65V100M75 100h5v5H75V100M85 100h5v5H85V100M90 100h5v5H90V100M95 100h5v5H95V100M100 100h5v5H100V100M110 100h5v5H110V100M115 100h5v5H115V100M135 100h5v5H135V100M145 100h5v5H145V100M150 100h5v5H150V100M160 100h5v5H160V100M170 100h5v5H170V100M205 100h5v5H205V100M215 100h5v5H215V100M30 105h5v5H30V105M35 105h5v5H35V105M40 105h5v5H40V105M55 105h5v5H55V105M60 105h5v5H60V105M65 105h5v5H65V105M80 105h5v5H80V105M90 105h5v5H90V105M100 105h5v5H100V105M115 105h5v5H115V105M140 105h5v5H140V105M145 105h5v5H145V105M150 105h5v5H150V105M155 105h5v5H155V105M160 105h5v5H160V105M175 105h5v5H175V105M185 105h5v5H185V105M200 105h5v5H200V105M25 110h5v5H25V110M40 110h5v5H40V110M50 110h5v5H50V110M65 110h5v5H65V110M70 110h5v5H70V110M80 110h5v5H80V110M90 110h5v5H90V110M95 110h5v5H95V110M120 110h5v5H120V110M130 110h5v5H130V110M140 110h5v5H140V110M145 110h5v5H145V110M150 110h5v5H150V110M155 110h5v5H155V110M160 110h5v5H160V110M170 110h5v5H170V110M200 110h5v5H200V110M205 110h5v5H205V110M210 110h5v5H210V110M220 110h5v5H220V110M35 115h5v5H35V115M40 115h5v5H40V115M45 115h5v5H45V115M55 115h5v5H55V115M70 115h5v5H70V115M75 115h5v5H75V115M90 115h5v5H90V115M105 115h5v5H105V115M110 115h5v5H110V115M115 115h5v5H115V115M140 115h5v5H140V115M145 115h5v5H145V115M150 115h5v5H150V115M160 115h5v5H160V115M170 115h5v5H170V115M175 115h5v5H175V115M180 115h5v5H180V115M185 115h5v5H185V115M200 115h5v5H200V115M215 115h5v5H215V115M25 120h5v5H25V120M35 120h5v5H35V120M40 120h5v5H40V120M45 120h5v5H45V120M50 120h5v5H50V120M55 120h5v5H55V120M60 120h5v5H60V120M65 120h5v5H65V120M70 120h5v5H70V120M80 120h5v5H80V120M85 120h5v5H85V120M115 120h5v5H115V120M120 120h5v5H120V120M125 120h5v5H125V120M130 120h5v5H130V120M155 120h5v5H155V120M165 120h5v5H165V120M170 120h5v5H170V120M180 120h5v5H180V120M185 120h5v5H185V120M190 120h5v5H190V120M195 120h5v5H195V120M200 120h5v5H200V120M205 120h5v5H205V120M220 120h5v5H220V120M25 125h5v5H25V125M30 125h5v5H30V125M35 125h5v5H35V125M45 125h5v5H45V125M65 125h5v5H65V125M70 125h5v5H70V125M75 125h5v5H75V125M80 125h5v5H80V125M85 125h5v5H85V125M90 125h5v5H90V125M95 125h5v5H95V125M105 125h5v5H105V125M110 125h5v5H110V125M125 125h5v5H125V125M135 125h5v5H135V125M145 125h5v5H145V125M160 125h5v5H160V125M165 125h5v5H165V125M205 125h5v5H205V125M210 125h5v5H210V125M25 130h5v5H25V130M30 130h5v5H30V130M40 130h5v5H40V130M45 130h5v5H45V130M50 130h5v5H50V130M75 130h5v5H75V130M90 130h5v5H90V130M95 130h5v5H95V130M100 130h5v5H100V130M120 130h5v5H120V130M145 130h5v5H145V130M175 130h5v5H175V130M195 130h5v5H195V130M200 130h5v5H200V130M210 130h5v5H210V130M20 135h5v5H20V135M30 135h5v5H30V135M40 135h5v5H40V135M45 135h5v5H45V135M60 135h5v5H60V135M70 135h5v5H70V135M85 135h5v5H85V135M90 135h5v5H90V135M105 135h5v5H105V135M115 135h5v5H115V135M120 135h5v5H120V135M130 135h5v5H130V135M135 135h5v5H135V135M140 135h5v5H140V135M150 135h5v5H150V135M160 135h5v5H160V135M165 135h5v5H165V135M190 135h5v5H190V135M195 135h5v5H195V135M220 135h5v5H220V135M20 140h5v5H20V140M25 140h5v5H25V140M35 140h5v5H35V140M45 140h5v5H45V140M50 140h5v5H50V140M55 140h5v5H55V140M65 140h5v5H65V140M95 140h5v5H95V140M100 140h5v5H100V140M120 140h5v5H120V140M140 140h5v5H140V140M145 140h5v5H145V140M175 140h5v5H175V140M185 140h5v5H185V140M200 140h5v5H200V140M205 140h5v5H205V140M215 140h5v5H215V140M220 140h5v5H220V140M20 145h5v5H20V145M35 145h5v5H35V145M40 145h5v5H40V145M45 145h5v5H45V145M60 145h5v5H60V145M75 145h5v5H75V145M85 145h5v5H85V145M125 145h5v5H125V145M130 145h5v5H130V145M135 145h5v5H135V145M145 145h5v5H145V145M150 145h5v5H150V145M155 145h5v5H155V145M160 145h5v5H160V145M165 145h5v5H165V145M180 145h5v5H180V145M185 145h5v5H185V145M190 145h5v5H190V145M200 145h5v5H200V145M210 145h5v5H210V145M220 145h5v5H220V145M30 150h5v5H30V150M35 150h5v5H35V150M40 150h5v5H40V150M45 150h5v5H45V150M50 150h5v5H50V150M55 150h5v5H55V150M60 150h5v5H60V150M65 150h5v5H65V150M70 150h5v5H70V150M75 150h5v5H75V150M90 150h5v5H90V150M100 150h5v5H100V150M105 150h5v5H105V150M115 150h5v5H115V150M120 150h5v5H120V150M130 150h5v5H130V150M150 150h5v5H150V150M155 150h5v5H155V150M165 150h5v5H165V150M170 150h5v5H170V150M175 150h5v5H175V150M185 150h5v5H185V150M190 150h5v5H190V150M195 150h5v5H195V150M205 150h5v5H205V150M215 150h5v5H215V150M20 155h5v5H20V155M25 155h5v5H25V155M30 155h5v5H30V155M40 155h5v5H40V155M60 155h5v5H60V155M75 155h5v5H75V155M80 155h5v5H80V155M85 155h5v5H85V155M90 155h5v5H90V155M95 155h5v5H95V155M105 155h5v5H105V155M110 155h5v5H110V155M115 155h5v5H115V155M140 155h5v5H140V155M155 155h5v5H155V155M180 155h5v5H180V155M195 155h5v5H195V155M200 155h5v5H200V155M205 155h5v5H205V155M210 155h5v5H210V155M20 160h5v5H20V160M25 160h5v5H25V160M30 160h5v5H30V160M35 160h5v5H35V160M50 160h5v5H50V160M70 160h5v5H70V160M75 160h5v5H75V160M85 160h5v5H85V160M100 160h5v5H100V160M105 160h5v5H105V160M110 160h5v5H110V160M115 160h5v5H115V160M125 160h5v5H125V160M130 160h5v5H130V160M135 160h5v5H135V160M145 160h5v5H145V160M150 160h5v5H150V160M160 160h5v5H160V160M175 160h5v5H175V160M185 160h5v5H185V160M205 160h5v5H205V160M220 160h5v5H220V160M20 165h5v5H20V165M25 165h5v5H25V165M40 165h5v5H40V165M45 165h5v5H45V165M55 165h5v5H55V165M60 165h5v5H60V165M70 165h5v5H70V165M75 165h5v5H75V165M80 165h5v5H80V165M95 165h5v5H95V165M100 165h5v5H100V165M105 165h5v5H105V165M110 165h5v5H110V165M130 165h5v5H130V165M140 165h5v5H140V165M160 165h5v5H160V165M170 165h5v5H170V165M175 165h5v5H175V165M185 165h5v5H185V165M200 165h5v5H200V165M20 170h5v5H20V170M25 170h5v5H25V170M35 170h5v5H35V170M40 170h5v5H40V170M45 170h5v5H45V170M50 170h5v5H50V170M65 170h5v5H65V170M80 170h5v5H80V170M90 170h5v5H90V170M95 170h5v5H95V170M135 170h5v5H135V170M160 170h5v5H160V170M165 170h5v5H165V170M170 170h5v5H170V170M180 170h5v5H180V170M190 170h5v5H190V170M200 170h5v5H200V170M205 170h5v5H205V170M215 170h5v5H215V170M20 175h5v5H20V175M25 175h5v5H25V175M35 175h5v5H35V175M55 175h5v5H55V175M60 175h5v5H60V175M70 175h5v5H70V175M75 175h5v5H75V175M80 175h5v5H80V175M85 175h5v5H85V175M90 175h5v5H90V175M105 175h5v5H105V175M110 175h5v5H110V175M115 175h5v5H115V175M120 175h5v5H120V175M125 175h5v5H125V175M130 175h5v5H130V175M140 175h5v5H140V175M155 175h5v5H155V175M160 175h5v5H160V175M175 175h5v5H175V175M195 175h5v5H195V175M200 175h5v5H200V175M210 175h5v5H210V175M220 175h5v5H220V175M20 180h5v5H20V180M25 180h5v5H25V180M30 180h5v5H30V180M35 180h5v5H35V180M40 180h5v5H40V180M45 180h5v5H45V180M50 180h5v5H50V180M60 180h5v5H60V180M65 180h5v5H65V180M70 180h5v5H70V180M85 180h5v5H85V180M90 180h5v5H90V180M100 180h5v5H100V180M110 180h5v5H110V180M120 180h5v5H120V180M130 180h5v5H130V180M135 180h5v5H135V180M145 180h5v5H145V180M160 180h5v5H160V180M170 180h5v5H170V180M175 180h5v5H175V180M180 180h5v5H180V180M185 180h5v5H185V180M190 180h5v5H190V180M195 180h5v5H195V180M200 180h5v5H200V180M205 180h5v5H205V180M210 180h5v5H210V180M215 180h5v5H215V180M60 185h5v5H60V185M80 185h5v5H80V185M85 185h5v5H85V185M90 185h5v5H90V185M95 185h5v5H95V185M115 185h5v5H115V185M120 185h5v5H120V185M125 185h5v5H125V185M135 185h5v5H135V185M140 185h5v5H140V185M155 185h5v5H155V185M160 185h5v5H160V185M165 185h5v5H165V185M175 185h5v5H175V185M180 185h5v5H180V185M200 185h5v5H200V185M210 185h5v5H210V185M20 190h5v5H20V190M25 190h5v5H25V190M30 190h5v5H30V190M35 190h5v5H35V190M40 190h5v5H40V190M45 190h5v5H45V190M50 190h5v5H50V190M60 190h5v5H60V190M75 190h5v5H75V190M85 190h5v5H85V190M90 190h5v5H90V190M95 190h5v5H95V190M100 190h5v5H100V190M105 190h5v5H105V190M110 190h5v5H110V190M130 190h5v5H130V190M135 190h5v5H135V190M145 190h5v5H145V190M150 190h5v5H150V190M165 190h5v5H165V190M170 190h5v5H170V190M175 190h5v5H175V190M180 190h5v5H180V190M190 190h5v5H190V190M200 190h5v5H200V190M20 195h5v5H20V195M50 195h5v5H50V195M60 195h5v5H60V195M65 195h5v5H65V195M70 195h5v5H70V195M85 195h5v5H85V195M90 195h5v5H90V195M105 195h5v5H105V195M125 195h5v5H125V195M130 195h5v5H130V195M140 195h5v5H140V195M145 195h5v5H145V195M155 195h5v5H155V195M180 195h5v5H180V195M200 195h5v5H200V195M215 195h5v5H215V195M20 200h5v5H20V200M30 200h5v5H30V200M35 200h5v5H35V200M40 200h5v5H40V200M50 200h5v5H50V200M60 200h5v5H60V200M70 200h5v5H70V200M80 200h5v5H80V200M95 200h5v5H95V200M100 200h5v5H100V200M105 200h5v5H105V200M110 200h5v5H110V200M125 200h5v5H125V200M130 200h5v5H130V200M135 200h5v5H135V200M150 200h5v5H150V200M160 200h5v5H160V200M165 200h5v5H165V200M170 200h5v5H170V200M180 200h5v5H180V200M185 200h5v5H185V200M190 200h5v5H190V200M195 200h5v5H195V200M200 200h5v5H200V200M210 200h5v5H210V200M215 200h5v5H215V200M220 200h5v5H220V200M20 205h5v5H20V205M30 205h5v5H30V205M35 205h5v5H35V205M40 205h5v5H40V205M50 205h5v5H50V205M60 205h5v5H60V205M75 205h5v5H75V205M85 205h5v5H85V205M95 205h5v5H95V205M105 205h5v5H105V205M115 205h5v5H115V205M120 205h5v5H120V205M130 205h5v5H130V205M140 205h5v5H140V205M155 205h5v5H155V205M160 205h5v5H160V205M180 205h5v5H180V205M185 205h5v5H185V205M205 205h5v5H205V205M210 205h5v5H210V205M220 205h5v5H220V205M20 210h5v5H20V210M30 210h5v5H30V210M35 210h5v5H35V210M40 210h5v5H40V210M50 210h5v5H50V210M65 210h5v5H65V210M70 210h5v5H70V210M75 210h5v5H75V210M80 210h5v5H80V210M90 210h5v5H90V210M95 210h5v5H95V210M100 210h5v5H100V210M105 210h5v5H105V210M110 210h5v5H110V210M120 210h5v5H120V210M130 210h5v5H130V210M135 210h5v5H135V210M145 210h5v5H145V210M160 210h5v5H160V210M175 210h5v5H175V210M180 210h5v5H180V210M185 210h5v5H185V210M195 210h5v5H195V210M200 210h5v5H200V210M205 210h5v5H205V210M215 210h5v5H215V210M220 210h5v5H220V210M20 215h5v5H20V215M50 215h5v5H50V215M65 215h5v5H65V215M75 215h5v5H75V215M85 215h5v5H85V215M100 215h5v5H100V215M120 215h5v5H120V215M130 215h5v5H130V215M135 215h5v5H135V215M150 215h5v5H150V215M170 215h5v5H170V215M180 215h5v5H180V215M190 215h5v5H190V215M200 215h5v5H200V215M220 215h5v5H220V215M20 220h5v5H20V220M25 220h5v5H25V220M30 220h5v5H30V220M35 220h5v5H35V220M40 220h5v5H40V220M45 220h5v5H45V220M50 220h5v5H50V220M60 220h5v5H60V220M65 220h5v5H65V220M70 220h5v5H70V220M90 220h5v5H90V220M95 220h5v5H95V220M100 220h5v5H100V220M105 220h5v5H105V220M110 220h5v5H110V220M120 220h5v5H120V220M130 220h5v5H130V220M135 220h5v5H135V220M140 220h5v5H140V220M145 220h5v5H145V220M180 220h5v5H180V220M195 220h5v5H195V220M200 220h5v5H200V220M205 220h5v5H205V220M210 220h5v5H210V220"/></svg></div>
+<p>Key: <code>AEBA GBAF AYDQ QCIK BMGA 2DQP CAIR EEYU</code></p>
+<input type="hidden" name="secret" value="AEBAGBAFAYDQQCIKBMGA2DQPCAIREEYU">
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Reset</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/signin.html b/crates/server/tests/snapshots/signin.html
new file mode 100644
index 0000000..8355228
--- /dev/null
+++ b/crates/server/tests/snapshots/signin.html
@@ -0,0 +1,29 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Sign in · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Sign in</h1>
+
+<form method="post" action="/admin/signin" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocomplete="username" autocapitalize="none" required autofocus>
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="current-password" required>
+<label for="code">Authenticator code</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Sign in</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/signin_error.html b/crates/server/tests/snapshots/signin_error.html
new file mode 100644
index 0000000..0b7a663
--- /dev/null
+++ b/crates/server/tests/snapshots/signin_error.html
@@ -0,0 +1,29 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Sign in · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Sign in</h1>
+<div class="error" role="alert">Wrong username, password or code.</div>
+<form method="post" action="/admin/signin" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="root&#60;script&#62;" autocomplete="username" autocapitalize="none" required autofocus>
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="current-password" required>
+<label for="code">Authenticator code</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Sign in</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/web_session.rs b/crates/server/tests/web_session.rs
new file mode 100644
index 0000000..2d4a308
--- /dev/null
+++ b/crates/server/tests/web_session.rs
@@ -0,0 +1,557 @@
+//! Web admin: first-run setup, sign-in with TOTP, sessions, CSRF and the
+//! static assets, against the in-process server.
+
+mod common;
+
+use common::browser::{field, Browser};
+use halo_server::admin;
+use halo_server::store;
+use halo_server::testing::{TestServer, TestUser};
+use halo_server::web::{SESSION_IDLE_SECS, SESSION_MAX_SECS};
+use halo_server::StoreError;
+use halo_server_auth::{hash_token, totp_at, TotpSecret};
+
+fn code_for(server: &TestServer, secret: &str) -> String {
+    let secret = TotpSecret::from_base32(secret).unwrap();
+    format!(
+        "{:06}",
+        totp_at(secret.as_bytes(), server.state.now() as u64)
+    )
+}
+
+fn wrong(code: &str) -> String {
+    format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000)
+}
+
+fn path_of(url: &str) -> String {
+    url.split_once("://")
+        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
+        .unwrap()
+}
+
+/// The CSRF token of the browser's admin session, straight from the store.
+async fn session_csrf(server: &TestServer, browser: &Browser) -> String {
+    let hash = hash_token(&browser.cookies["halo_admin"]);
+    server
+        .state
+        .db()
+        .run(move |conn| -> Result<String, StoreError> {
+            Ok(store::get_admin_session(conn, &hash)?.unwrap().csrf)
+        })
+        .await
+        .unwrap()
+}
+
+async fn is_signed_in(browser: &mut Browser) -> bool {
+    let page = browser.get("/admin").await;
+    assert_eq!(page.status, 303);
+    match page.location() {
+        "/admin/users" => true,
+        "/admin/signin" => false,
+        other => panic!("unexpected redirect to {other}"),
+    }
+}
+
+#[tokio::test]
+async fn first_run_setup_creates_the_admin_and_signs_in() {
+    let server = TestServer::start().await;
+    let link = admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .unwrap();
+    let path = path_of(&link.url);
+    let mut browser = Browser::new(&server);
+    assert!(!is_signed_in(&mut browser).await);
+
+    let page = browser.get(&path).await;
+    page.assert_status(200)
+        .assert_contains("<h1>Set up Halo</h1>")
+        .assert_contains("<svg xmlns=\"http://www.w3.org/2000/svg\"");
+    assert!(page
+        .set_cookies()
+        .iter()
+        .any(|c| c.starts_with("halo_form=") && c.contains("HttpOnly; SameSite=Strict")));
+    let (csrf, token, secret) = (
+        page.field("csrf"),
+        page.field("token"),
+        page.field("secret"),
+    );
+    assert_eq!(csrf, browser.cookies["halo_form"]);
+    assert!(page.body.contains(&secret[..4]), "key shown as text");
+
+    let form = |password2: &str, code: String| {
+        vec![
+            ("csrf", csrf.clone()),
+            ("token", token.clone()),
+            ("username", "root".to_string()),
+            ("password", "password-1".to_string()),
+            ("confirm", password2.to_string()),
+            ("secret", secret.clone()),
+            ("code", code),
+        ]
+    };
+    browser
+        .post_owned(
+            "/admin/setup",
+            &form("password-2", code_for(&server, &secret)),
+        )
+        .await
+        .assert_status(400)
+        .assert_contains("The passwords don&#39;t match.");
+    let bad_code = form("password-1", wrong(&code_for(&server, &secret)));
+    let page = browser.post_owned("/admin/setup", &bad_code).await;
+    page.assert_status(400)
+        .assert_contains("That code is wrong; check the time on your phone.");
+    assert_eq!(
+        page.field("secret"),
+        secret,
+        "the same key is offered again"
+    );
+
+    let good = form("password-1", code_for(&server, &secret));
+    let used_code = good[6].1.clone();
+    let page = browser.post_owned("/admin/setup", &good).await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/admin/setup/done");
+    browser
+        .get("/admin/setup/done")
+        .await
+        .assert_status(200)
+        .assert_contains("<h1>Admin created</h1>")
+        .assert_contains("the next code your authenticator shows")
+        .assert_contains("href=\"/admin/signin\"");
+    assert!(!is_signed_in(&mut browser).await, "setup doesn't sign in");
+
+    // The code used for setup is spent; the next one signs in.
+    let csrf = browser.get("/admin/signin").await.field("csrf");
+    browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "root"),
+                ("password", "password-1"),
+                ("code", &used_code),
+            ],
+        )
+        .await
+        .assert_status(401);
+    let admin_user = TestUser {
+        id: admin::list_users(&server.state).await.unwrap()[0].user.id,
+        username: "root".into(),
+        password: "password-1".into(),
+        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
+    };
+    let page = browser.sign_in(&server, &admin_user).await;
+    let cookie = page
+        .set_cookies()
+        .into_iter()
+        .find(|c| c.starts_with("halo_admin="))
+        .unwrap();
+    assert!(cookie.contains("; Path=/; HttpOnly; SameSite=Strict"));
+    assert!(!cookie.contains("Secure"), "plain-HTTP localhost: {cookie}");
+    assert!(cookie.contains(&format!("Max-Age={SESSION_MAX_SECS}")));
+    assert!(is_signed_in(&mut browser).await);
+
+    let root = admin::list_users(&server.state).await.unwrap();
+    assert_eq!(root.len(), 1);
+    assert!(root[0].user.is_admin && root[0].user.has_totp);
+
+    // Single use: the link is gone, and a second admin can't be made with it.
+    browser
+        .get(&path)
+        .await
+        .assert_status(404)
+        .assert_contains("This link is invalid, used or expired.");
+    assert!(admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .is_none());
+}
+
+#[tokio::test]
+async fn sign_in_needs_password_and_totp_and_an_admin() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let ada = server.add_user("ada", "password-2").await;
+    let mut browser = Browser::new(&server);
+    let csrf = browser.get("/admin/signin").await.field("csrf");
+    let attempt = |user: &TestUser, password: &str, code: String| {
+        let (csrf, name, password) = (csrf.clone(), user.username.clone(), password.to_string());
+        vec![
+            ("csrf", csrf),
+            ("username", name),
+            ("password", password),
+            ("code", code),
+        ]
+    };
+    async fn post(browser: &mut Browser, fields: Vec<(&str, String)>) -> common::browser::Page {
+        browser.post_owned("/admin/signin", &fields).await
+    }
+
+    // No code, a wrong code, a wrong password: all refused the same way.
+    for fields in [
+        attempt(&root, "password-1", String::new()),
+        attempt(&root, "password-1", wrong(&server.totp(&root))),
+        attempt(&root, "password-x", server.totp(&root)),
+    ] {
+        let page = post(&mut browser, fields).await;
+        page.assert_status(401)
+            .assert_contains("Wrong username, password or code.");
+        assert_eq!(page.field("username"), "root", "username kept");
+        assert!(!browser.cookies.contains_key("halo_admin"));
+    }
+    // A user who isn't an admin can't sign in here.
+    post(&mut browser, attempt(&ada, "password-2", server.totp(&ada)))
+        .await
+        .assert_status(403)
+        .assert_contains("This account is not an admin.");
+    assert!(!browser.cookies.contains_key("halo_admin"));
+
+    let page = post(
+        &mut browser,
+        attempt(&root, "password-1", server.totp(&root)),
+    )
+    .await;
+    page.assert_status(303);
+    assert!(is_signed_in(&mut browser).await);
+}
+
+#[tokio::test]
+async fn admin_sign_in_is_throttled() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    let csrf = browser.get("/admin/signin").await.field("csrf");
+    for _ in 0..4 {
+        browser
+            .post(
+                "/admin/signin",
+                &[
+                    ("csrf", &csrf),
+                    ("username", "root"),
+                    ("password", "nope"),
+                    ("code", "000000"),
+                ],
+            )
+            .await
+            .assert_status(401);
+    }
+    let code = server.totp(&root);
+    browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "root"),
+                ("password", "password-1"),
+                ("code", &code),
+            ],
+        )
+        .await
+        .assert_status(429)
+        .assert_contains("Too many attempts. Wait 2 seconds");
+}
+
+#[tokio::test]
+async fn posts_without_the_right_csrf_token_are_refused() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+
+    // Sign-in: no token, a wrong token, and no cookie at all.
+    browser.get("/admin/signin").await;
+    let code = server.totp(&root);
+    let creds = [
+        ("username", "root"),
+        ("password", "password-1"),
+        ("code", code.as_str()),
+    ];
+    browser
+        .post("/admin/signin", &creds)
+        .await
+        .assert_status(403)
+        .assert_contains("Form expired");
+    let mut with_wrong = creds.to_vec();
+    let other = halo_server_auth::new_token().token;
+    with_wrong.push(("csrf", &other));
+    browser
+        .post("/admin/signin", &with_wrong)
+        .await
+        .assert_status(403);
+    let mut stranger = Browser::new(&server);
+    stranger
+        .post("/admin/signin", &with_wrong)
+        .await
+        .assert_status(403);
+    assert!(!browser.cookies.contains_key("halo_admin"));
+
+    // Sign-out with no token or a wrong one leaves the session alone.
+    browser.sign_in(&server, &root).await;
+    browser.post("/admin/signout", &[]).await.assert_status(403);
+    browser
+        .post("/admin/signout", &[("csrf", &other)])
+        .await
+        .assert_status(403);
+    let form_token = browser.cookies["halo_form"].clone();
+    browser
+        .post("/admin/signout", &[("csrf", &form_token)])
+        .await
+        .assert_status(403);
+    assert!(is_signed_in(&mut browser).await);
+
+    let csrf = session_csrf(&server, &browser).await;
+    let cookie = browser.cookies["halo_admin"].clone();
+    let page = browser.post("/admin/signout", &[("csrf", &csrf)]).await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/admin/signin");
+    assert!(page
+        .set_cookies()
+        .iter()
+        .any(|c| c.starts_with("halo_admin=;") && c.contains("Max-Age=0")));
+    assert!(!is_signed_in(&mut browser).await);
+    // The old cookie no longer works either.
+    browser.cookies.insert("halo_admin".into(), cookie);
+    assert!(!is_signed_in(&mut browser).await);
+}
+
+#[tokio::test]
+async fn sessions_expire_when_idle() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    // Each request pushes the idle expiry forward.
+    for _ in 0..3 {
+        server.clock.advance(SESSION_IDLE_SECS - 60);
+        assert!(is_signed_in(&mut browser).await);
+    }
+    server.clock.advance(SESSION_IDLE_SECS);
+    assert!(!is_signed_in(&mut browser).await);
+    assert!(
+        !browser.cookies.contains_key("halo_admin"),
+        "cookie cleared"
+    );
+}
+
+#[tokio::test]
+async fn sessions_end_after_twelve_hours_however_busy() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    let step = SESSION_IDLE_SECS - 60;
+    let mut elapsed = 0;
+    while elapsed + step < SESSION_MAX_SECS {
+        server.clock.advance(step);
+        elapsed += step;
+        assert!(is_signed_in(&mut browser).await, "at {elapsed}s");
+    }
+    server.clock.advance(SESSION_MAX_SECS - elapsed);
+    assert!(!is_signed_in(&mut browser).await);
+}
+
+#[tokio::test]
+async fn cookies_are_secure_unless_public_url_is_http_localhost() {
+    let server = TestServer::start_with_config("public_url = \"https://halo.example.com\"").await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    let page = browser.get("/admin/signin").await;
+    let form_cookie = page.set_cookies().into_iter().next().unwrap();
+    assert!(
+        form_cookie.starts_with("__Host-halo_form="),
+        "{form_cookie}"
+    );
+    assert!(form_cookie.ends_with("; Path=/; HttpOnly; SameSite=Strict; Secure"));
+    let page = browser.sign_in(&server, &root).await;
+    let cookie = page.set_cookies().into_iter().next().unwrap();
+    assert!(cookie.starts_with("__Host-halo_admin="), "{cookie}");
+    assert!(
+        cookie.contains("; Path=/; HttpOnly; SameSite=Strict; Secure"),
+        "{cookie}"
+    );
+    assert!(!cookie.contains("Domain"));
+    // The prefixed cookie is the one read back.
+    let page = browser.get("/admin").await;
+    assert_eq!(page.location(), "/admin/users");
+    // A plain-named cookie is ignored under https.
+    let token = browser.cookies.remove("__Host-halo_admin").unwrap();
+    browser.cookies.insert("halo_admin".into(), token);
+    assert_eq!(browser.get("/admin").await.location(), "/admin/signin");
+}
+
+#[tokio::test]
+async fn signing_in_again_ends_the_old_session_and_expired_ones_are_swept() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    let old = browser.cookies["halo_admin"].clone();
+    browser.sign_in(&server, &root).await;
+    assert_ne!(browser.cookies["halo_admin"], old);
+    assert!(is_signed_in(&mut browser).await);
+    let mut stale = Browser::new(&server);
+    stale.cookies.insert("halo_admin".into(), old);
+    assert!(!is_signed_in(&mut stale).await, "the old session is gone");
+
+    // The nightly sweep removes sessions past their expiry.
+    let count = || async {
+        server
+            .state
+            .db()
+            .run(|conn| -> Result<i64, StoreError> {
+                Ok(conn.query_row("SELECT COUNT(*) FROM admin_sessions", [], |r| r.get(0))?)
+            })
+            .await
+            .unwrap()
+    };
+    assert_eq!(count().await, 1);
+    assert_eq!(
+        halo_server::web::session::sweep_expired_sessions(&server.state)
+            .await
+            .unwrap(),
+        0
+    );
+    server.clock.advance(SESSION_IDLE_SECS);
+    assert_eq!(
+        halo_server::web::session::sweep_expired_sessions(&server.state)
+            .await
+            .unwrap(),
+        1
+    );
+    assert_eq!(count().await, 0);
+}
+
+#[tokio::test]
+async fn reset_admin_link_replaces_password_and_totp() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut old_session = Browser::new(&server);
+    old_session.sign_in(&server, &root).await;
+
+    let link = admin::reset_admin_link(&server.state, "root")
+        .await
+        .unwrap();
+    let mut browser = Browser::new(&server);
+    let page = browser.get(&path_of(&link.url)).await;
+    page.assert_status(200)
+        .assert_contains("<h1>Reset root</h1>");
+    assert!(
+        !page.body.contains("name=\"username\""),
+        "no username field"
+    );
+    let (csrf, token, secret) = (
+        page.field("csrf"),
+        page.field("token"),
+        page.field("secret"),
+    );
+    let code = code_for(&server, &secret);
+    let page = browser
+        .post(
+            "/admin/setup",
+            &[
+                ("csrf", &csrf),
+                ("token", &token),
+                ("password", "password-9"),
+                ("confirm", "password-9"),
+                ("secret", &secret),
+                ("code", &code),
+            ],
+        )
+        .await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/admin/setup/done?reset=1");
+    browser
+        .get(page.location())
+        .await
+        .assert_status(200)
+        .assert_contains("<h1>Admin reset</h1>")
+        .assert_contains("its devices are signed out");
+    assert!(!is_signed_in(&mut old_session).await, "old sessions end");
+
+    // The new password and key work (with the next code); the old ones don't.
+    let renewed = TestUser {
+        password: "password-9".into(),
+        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
+        ..root.clone()
+    };
+    Browser::new(&server).sign_in(&server, &renewed).await;
+    let mut stale = Browser::new(&server);
+    let csrf = stale.get("/admin/signin").await.field("csrf");
+    let code = server.totp(&root);
+    stale
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "root"),
+                ("password", "password-1"),
+                ("code", &code),
+            ],
+        )
+        .await
+        .assert_status(401);
+    browser.get(&path_of(&link.url)).await.assert_status(404);
+}
+
+#[tokio::test]
+async fn bad_setup_links_are_throttled() {
+    let server = TestServer::start().await;
+    let mut browser = Browser::new(&server);
+    for _ in 0..4 {
+        browser
+            .get("/admin/setup?token=nonsense")
+            .await
+            .assert_status(404);
+    }
+    browser
+        .get("/admin/setup?token=nonsense")
+        .await
+        .assert_status(429);
+}
+
+#[tokio::test]
+async fn static_assets_and_page_headers() {
+    let server = TestServer::start().await;
+    let mut browser = Browser::new(&server);
+    let css_url = halo_server::web::css_url();
+    let hash = css_url.strip_prefix("/admin/static/admin.css?v=").unwrap();
+    assert_eq!(hash.len(), 16, "a content hash, not the version");
+    let css = browser.get(css_url).await;
+    css.assert_status(200);
+    assert_eq!(css.headers["content-type"], "text/css; charset=utf-8");
+    assert_eq!(
+        css.headers["cache-control"],
+        "public, max-age=31536000, immutable"
+    );
+    browser
+        .get("/admin/static/nothing.js")
+        .await
+        .assert_status(404);
+
+    let page = browser.get("/admin/signin").await;
+    page.assert_status(200)
+        .assert_contains(&format!("<link rel=\"stylesheet\" href=\"{css_url}\">"));
+    // Plain full-page forms: no htmx boosting, and no script at all on public pages.
+    assert!(!page.body.contains("hx-boost"));
+    assert!(!page.body.contains("<script"));
+    assert_eq!(page.headers["cache-control"], "no-store");
+    assert_eq!(page.headers["x-frame-options"], "DENY");
+    assert_eq!(page.headers["referrer-policy"], "no-referrer");
+    assert!(page.headers["content-security-policy"]
+        .to_str()
+        .unwrap()
+        .contains("frame-ancestors 'none'"));
+    assert!(page.headers["content-security-policy"]
+        .to_str()
+        .unwrap()
+        .contains("img-src 'self';"));
+    assert_eq!(page.headers["halo-api"], "1.0");
+    assert!(field(&page.body, "csrf").is_some());
+
+    browser
+        .get("/admin/no-such-page")
+        .await
+        .assert_status(404)
+        .assert_contains("There is no page here.");
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server/Cargo.toml crates/server/src/backup.rs crates/server/src/lib.rs crates/server/src/store/admin_sessions.rs crates/server/src/store/mod.rs crates/server/src/testing.rs crates/server/src/web/mod.rs crates/server/src/web/qr.rs crates/server/src/web/session.rs crates/server/src/web/setup.rs crates/server/src/web/snapshots.rs crates/server/static/admin.css crates/server/templates/message.html crates/server/templates/public.html crates/server/templates/setup.html crates/server/templates/signin.html crates/server/templates/totp_fields.html crates/server/tests/common/browser.rs crates/server/tests/common/mod.rs crates/server/tests/snapshots/README.md crates/server/tests/snapshots/message.html crates/server/tests/snapshots/setup_done.html crates/server/tests/snapshots/setup_done_reset.html crates/server/tests/snapshots/setup_first_admin.html crates/server/tests/snapshots/setup_reset_admin.html crates/server/tests/snapshots/signin.html crates/server/tests/snapshots/signin_error.html crates/server/tests/web_session.rs
git commit -m "$(cat <<'MSG'
feat(server): add web admin sessions, sign-in and first-run setup

The web admin's foundation: askama templates rendered as plain full
pages (no htmx, no script on public pages), a hand-written stylesheet
served from /admin/static/ under a content-hash URL with a year-long
cache, admin sessions in an HttpOnly SameSite=Strict Path=/ cookie
(30 min idle, 12 h absolute; Secure and the __Host- prefix unless
public_url is http://localhost), CSRF checks on every POST, the throttled
password + TOTP sign-in (which ends any session the browser already had),
sign-out, the nightly sweep of expired admin sessions, and the setup page
for the first admin and reset-admin links, ending on a page that says to
sign in with the next code. TestServer now serves the web admin too.
Pages have HTML snapshot tests.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 2: Users page and the invite page

**Files:**
- Modify: `crates/server/src/admin.rs`
- Create: `crates/server/src/web/flash.rs`
- Create: `crates/server/src/web/format.rs`
- Create: `crates/server/src/web/invite.rs`
- Modify: `crates/server/src/web/mod.rs`
- Modify: `crates/server/src/web/session.rs`
- Modify: `crates/server/src/web/setup.rs`
- Modify: `crates/server/src/web/snapshots.rs`
- Create: `crates/server/src/web/users.rs`
- Create: `crates/server/static/admin.js`
- Create: `crates/server/templates/admin.html`
- Create: `crates/server/templates/invite.html`
- Create: `crates/server/templates/invite_done.html`
- Create: `crates/server/templates/link_box.html`
- Create: `crates/server/templates/user_delete.html`
- Create: `crates/server/templates/users.html`
- Modify: `crates/server/tests/common/browser.rs`
- Create: `crates/server/tests/snapshots/invite.html`
- Create: `crates/server/tests/snapshots/invite_done.html`
- Create: `crates/server/tests/snapshots/user_delete.html`
- Create: `crates/server/tests/snapshots/user_delete_no_vaults.html`
- Create: `crates/server/tests/snapshots/users.html`
- Create: `crates/server/tests/snapshots/users_error.html`
- Create: `crates/server/tests/snapshots/users_invite_link.html`
- Create: `crates/server/tests/web_users.rs`

**Interfaces:**
- Consumes: web::session::{AdminAuth, AdminPost, PublicPost, NoFields, form_token, with_cookie}; web::setup::{check_link_throttle, invalid_link, see_other}; web::qr::TotpView; halo_server::admin::{list_users, create_user, reissue_invite, set_disabled, set_admin, sign_out_all, delete_user, invite_target, complete_invite, UserSummary, VaultDisposition, Link}. Produces: `pub struct web::Flashes` (Clone + Default; in-memory one-time flashes keyed by admin-session token hash, added to the router as an `Extension`), `pub const web::FLASH_TTL_SECS: i64 = 300`, `pub fn web::js_url() -> &'static str` ("/admin/static/admin.js?v=<content hash>"); crate-private `web::flash::Flash { notice, error, link: Option<LinkView>, form: Vec<(String, String)> }` with `notice()/error()/field()`, `Flashes::{put, take, forget}`, `web::redirect_with(&AppState, &Flashes, &AdminAuth, to, Flash) -> Response` (post/redirect/get), `Nav { active, username, csrf, notice, error }` + `Nav::new` + `Nav::with_flash(&AppState, &Flashes, &AdminAuth, active) -> (Nav, Flash)`, `AdminAuth::session_key() -> TokenHash`, `web::service_error_page`, `web::format::when` (UTC). Routes (every POST answers 303 with a flash): GET/POST /admin/users, POST /admin/users/{id}/{invite,disable,enable,make-admin,remove-admin,sign-out}, GET/POST /admin/users/{id}/delete (field `vaults` = delete|keep, required only when the user owns vaults; missing -> back to the confirmation with an error), GET/POST /invite/{token} (public; errors re-render with 4xx, success 303 to GET /invite/done?user=<name>). Static admin.js: copy buttons (`button[data-copy]`) and confirmations (`form[data-confirm]`, used on re-issue, disable, make/remove admin, sign out all devices); no htmx. Self-protection: re-issue, disable, remove-admin and delete (GET and POST) of your own account are refused with a flashed error and hidden on your row (`UserRow.is_self`). S1's `admin::reissue_invite` now returns `AdminError::LastAdmin` for the last enabled admin. Templates admin.html (signed-in layout, loads admin.js; no hx-boost), users.html, link_box.html, user_delete.html, invite.html, invite_done.html (halo://server?url=<urlencoded public_url>&user=<urlencoded username>, plus 'sign in with the next code').

**Tests:** Integration tests (tests/web_users.rs; the test browser gains `submit` = POST, expect 303, follow) prove: adding a user redirects and the Users page then shows the invite link once with a data-copy button (admin.js served as JavaScript with copy and confirm handlers, no htmx or hx-boost, make-admin asks first, CSP without unsafe-eval), and a reload neither shows it again nor adds anyone; the invite page end to end (mismatched passwords and wrong code keep the same key, CSRF enforced, success redirects to a done page with server URL, username, the encoded halo:// link and the next-code note, link then used up) produces an account that signs in through the API; bad usernames (with the typed name refilled), taken names and unknown/garbled ids show as flashed errors; every user action without a session redirects to sign-in and without/with a wrong CSRF token is 403 and changes nothing; an admin's own row offers no re-issue/disable/remove-admin/delete buttons and those actions (and the delete confirmation page) are refused with a flashed error, while signing yourself out of your devices works; re-issuing the last enabled admin's invite is refused at the service (a disabled second admin doesn't count); disable stops the user's API token, enable, sign out all devices (token 401) and re-issue invite (fresh link that completes) work; delete asks about owned vaults, sends you back without a choice, deletes or keeps the vaults as chosen, and doesn't ask users without vaults; bad invite links are 404 then throttled (429) and the JSON API route stays separate. Unit tests: flashes are taken once, per session, expire after 5 minutes and are forgotten at sign-out; snapshots of the Users page (plain, with an invite link, with an error and a refilled name), the delete confirmation (with and without vaults), the invite form and the done page. A unit test proves hostile names render escaped in text and in data-confirm/value attributes.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
index 5761ff6..0f78f9f 100644
--- a/crates/server/src/admin.rs
+++ b/crates/server/src/admin.rs
@@ -199,12 +199,18 @@ pub async fn create_user(
 }
 
 /// Clears the user's password and TOTP, signs out all their devices and
-/// admin sessions, and replaces any invite with a fresh one.
+/// admin sessions, and replaces any invite with a fresh one. Refused for the
+/// last enabled admin.
 pub async fn reissue_invite(state: &AppState, user_id: Uuid) -> Result<Link, AdminError> {
     let (now, url) = (state.now(), state.public_url().to_string());
     let link = db(state, move |conn| {
         let tx = write_tx(conn)?;
-        require_user(&tx, user_id)?;
+        let user = require_user(&tx, user_id)?;
+        // Clearing the last enabled admin's credentials would leave no one
+        // able to sign in to the admin.
+        if user.is_admin && !user.disabled && store::count_admins(&tx, true)? <= 1 {
+            return Err(AdminError::LastAdmin);
+        }
         store::set_credentials(&tx, user_id, None, None)?;
         store::revoke_user_devices(&tx, user_id, now)?;
         store::delete_admin_sessions_for(&tx, user_id)?;
diff --git a/crates/server/src/web/flash.rs b/crates/server/src/web/flash.rs
new file mode 100644
index 0000000..216c173
--- /dev/null
+++ b/crates/server/src/web/flash.rs
@@ -0,0 +1,112 @@
+//! One-time messages for the page after a form POST (post/redirect/get).
+//!
+//! An admin action stores what happened (a notice, an error, a new invite
+//! link, or the values typed into a rejected form) against the admin
+//! session, then redirects; the next page shown to that session takes it.
+//! A refresh therefore never repeats an action, and an invite link is shown
+//! once. Flashes live in memory only (invite links embed a token, and
+//! tokens are stored hashed), and are dropped after [`FLASH_TTL_SECS`].
+
+use std::collections::HashMap;
+use std::sync::{Arc, Mutex, MutexGuard};
+
+use halo_server_auth::TokenHash;
+
+use super::users::LinkView;
+
+/// An unread flash is dropped after five minutes.
+pub const FLASH_TTL_SECS: i64 = 300;
+
+/// What the next page shows once.
+#[derive(Debug, Clone, Default, PartialEq, Eq)]
+pub(crate) struct Flash {
+    pub notice: Option<String>,
+    pub error: Option<String>,
+    /// A new invite link to show with a copy button.
+    pub link: Option<LinkView>,
+    /// Field values of a rejected form, to fill it in again.
+    pub form: Vec<(String, String)>,
+}
+
+impl Flash {
+    pub fn notice(text: impl Into<String>) -> Flash {
+        Flash {
+            notice: Some(text.into()),
+            ..Flash::default()
+        }
+    }
+
+    pub fn error(text: impl Into<String>) -> Flash {
+        Flash {
+            error: Some(text.into()),
+            ..Flash::default()
+        }
+    }
+
+    /// A typed field value, if the flash carries the form.
+    pub fn field(&self, name: &str) -> Option<&str> {
+        self.form
+            .iter()
+            .find(|(key, _)| key == name)
+            .map(|(_, value)| value.as_str())
+    }
+}
+
+/// The flashes of all admin sessions, keyed by session-token hash. Cheap to
+/// clone; one per [`super::router`].
+#[derive(Clone, Default)]
+pub struct Flashes(Arc<Mutex<HashMap<TokenHash, (i64, Flash)>>>);
+
+impl Flashes {
+    fn lock(&self) -> MutexGuard<'_, HashMap<TokenHash, (i64, Flash)>> {
+        self.0
+            .lock()
+            .unwrap_or_else(|poisoned| poisoned.into_inner())
+    }
+
+    /// Stores `flash` for the session (replacing any unread one) and drops
+    /// stale ones.
+    pub(crate) fn put(&self, session: TokenHash, flash: Flash, now: i64) {
+        let mut map = self.lock();
+        map.retain(|_, (at, _)| now - *at < FLASH_TTL_SECS);
+        map.insert(session, (now, flash));
+    }
+
+    /// Takes the session's flash, if any and still fresh.
+    pub(crate) fn take(&self, session: &TokenHash, now: i64) -> Option<Flash> {
+        let (at, flash) = self.lock().remove(session)?;
+        (now - at < FLASH_TTL_SECS).then_some(flash)
+    }
+
+    /// Forgets the session's flash (at sign-out).
+    pub(crate) fn forget(&self, session: &TokenHash) {
+        self.lock().remove(session);
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use halo_server_auth::hash_token;
+
+    #[test]
+    fn flashes_are_taken_once_and_expire() {
+        let flashes = Flashes::default();
+        let (a, b) = (hash_token("a"), hash_token("b"));
+        flashes.put(a, Flash::notice("Saved."), 100);
+        assert_eq!(flashes.take(&b, 100), None);
+        assert_eq!(flashes.take(&a, 101), Some(Flash::notice("Saved.")));
+        assert_eq!(flashes.take(&a, 102), None, "only once");
+        flashes.put(a, Flash::error("No."), 100);
+        assert_eq!(flashes.take(&a, 100 + FLASH_TTL_SECS), None, "stale");
+        flashes.put(b, Flash::notice("x"), 100);
+        flashes.forget(&b);
+        assert_eq!(flashes.take(&b, 100), None);
+        let typed = Flash {
+            form: vec![("ttl".into(), "4".into())],
+            ..Flash::default()
+        };
+        assert_eq!(typed.field("ttl"), Some("4"));
+        assert_eq!(typed.field("other"), None);
+    }
+}
diff --git a/crates/server/src/web/format.rs b/crates/server/src/web/format.rs
new file mode 100644
index 0000000..a2520b8
--- /dev/null
+++ b/crates/server/src/web/format.rs
@@ -0,0 +1,20 @@
+//! How the pages show times.
+
+use chrono::DateTime;
+
+/// `2023-11-14 22:13 UTC`; times are shown in UTC.
+pub fn when(unix_secs: i64) -> String {
+    DateTime::from_timestamp(unix_secs, 0)
+        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
+        .unwrap_or_else(|| unix_secs.to_string())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn times_are_utc() {
+        assert_eq!(when(1_700_000_000), "2023-11-14 22:13 UTC");
+    }
+}
diff --git a/crates/server/src/web/invite.rs b/crates/server/src/web/invite.rs
new file mode 100644
index 0000000..f27d007
--- /dev/null
+++ b/crates/server/src/web/invite.rs
@@ -0,0 +1,151 @@
+//! The public invite page, `/invite/{token}`: the invited user chooses a
+//! password and enrols TOTP, then sees how to sign in from the app.
+
+use askama::Template;
+use axum::extract::{Path, Query, State};
+use axum::http::{HeaderMap, StatusCode};
+use axum::response::Response;
+use halo_server_auth::TotpSecret;
+use serde::Deserialize;
+
+use super::qr::TotpView;
+use super::session::{self, PublicPost};
+use super::setup::{check_link_throttle, invalid_link};
+use super::{error_status, error_text, render, service_error_page};
+use crate::admin::{self, AdminError};
+use crate::api::extract::ClientIp;
+use crate::AppState;
+
+#[derive(Template)]
+#[template(path = "invite.html")]
+pub(crate) struct InvitePage {
+    pub username: String,
+    pub server: String,
+    pub token: String,
+    pub csrf: String,
+    pub totp: TotpView,
+    pub error: Option<String>,
+}
+
+#[derive(Template)]
+#[template(path = "invite_done.html")]
+pub(crate) struct InviteDonePage {
+    pub username: String,
+    pub server: String,
+}
+
+/// `GET /invite/{token}`.
+pub async fn page(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    Path(token): Path<String>,
+    headers: HeaderMap,
+) -> Response {
+    if let Some(page) = check_link_throttle(&state, ip).await {
+        return page;
+    }
+    let user = match admin::invite_target(&state, &token).await {
+        Ok(user) => user,
+        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
+        Err(err) => return service_error_page(&err),
+    };
+    let (csrf, cookie) = session::form_token(&state, &headers);
+    let page = InvitePage {
+        totp: TotpView::new(&user.username, &TotpSecret::generate()),
+        username: user.username,
+        server: state.public_url().to_string(),
+        token,
+        csrf,
+        error: None,
+    };
+    session::with_cookie(render(StatusCode::OK, &page), cookie)
+}
+
+#[derive(Deserialize)]
+pub struct InviteForm {
+    #[serde(default)]
+    password: String,
+    #[serde(default)]
+    confirm: String,
+    #[serde(default)]
+    secret: String,
+    #[serde(default)]
+    code: String,
+}
+
+#[derive(Deserialize)]
+pub struct DoneQuery {
+    #[serde(default)]
+    user: String,
+}
+
+/// `GET /invite/done?user=…`: how to sign in from the app. It shows only the
+/// public URL and the name in the query, so it needs no token.
+pub async fn done(
+    State(state): State<AppState>,
+    Query(DoneQuery { user }): Query<DoneQuery>,
+) -> Response {
+    render(
+        StatusCode::OK,
+        &InviteDonePage {
+            username: user,
+            server: state.public_url().to_string(),
+        },
+    )
+}
+
+/// `POST /invite/{token}`: sets the password and TOTP, uses up the link and
+/// redirects to the done page.
+pub async fn complete(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    Path(token): Path<String>,
+    PublicPost { form, csrf }: PublicPost<InviteForm>,
+) -> Response {
+    if let Some(page) = check_link_throttle(&state, ip).await {
+        return page;
+    }
+    let user = match admin::invite_target(&state, &token).await {
+        Ok(user) => user,
+        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
+        Err(err) => return service_error_page(&err),
+    };
+    let Ok(secret) = TotpSecret::from_base32(&form.secret) else {
+        return super::message_page(
+            StatusCode::BAD_REQUEST,
+            "Bad request",
+            "The form was incomplete. Open the link again.",
+            None,
+        );
+    };
+    let server = state.public_url().to_string();
+    let again = |status: StatusCode, error: String| {
+        let page = InvitePage {
+            username: user.username.clone(),
+            server: server.clone(),
+            token: token.clone(),
+            csrf: csrf.clone(),
+            totp: TotpView::new(&user.username, &secret),
+            error: Some(error),
+        };
+        render(status, &page)
+    };
+    if form.password != form.confirm {
+        return again(
+            StatusCode::BAD_REQUEST,
+            "The passwords don't match.".to_string(),
+        );
+    }
+    match admin::complete_invite(&state, &token, &form.password, &secret, form.code.trim()).await {
+        Ok(user) => {
+            let query =
+                serde_urlencoded::to_string([("user", user.username.as_str())]).unwrap_or_default();
+            super::setup::see_other(&format!("/invite/done?{query}"), None)
+        }
+        Err(AdminError::InvalidLink) => invalid_link(&state, ip).await,
+        Err(err) if error_status(&err) == StatusCode::INTERNAL_SERVER_ERROR => {
+            service_error_page(&err)
+        }
+        Err(err) => again(error_status(&err), error_text(&err)),
+    }
+}
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index d51ef1a..62694e5 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -7,12 +7,19 @@
 //! ([`session::AdminPost`] for signed-in forms, [`session::PublicPost`] for
 //! sign-in, setup and invite forms). The admin services in [`crate::admin`]
 //! do no authorisation of their own.
+//!
+//! Signed-in actions follow post/redirect/get: the POST stores a one-time
+//! flash for the session ([`Flashes`]) and redirects, so a refresh never repeats it.
 
+mod flash;
+mod format;
+mod invite;
 mod qr;
 pub mod session;
 mod setup;
 #[cfg(test)]
 mod snapshots;
+mod users;
 
 use std::sync::LazyLock;
 
@@ -26,6 +33,7 @@ use axum::Router;
 use crate::admin::AdminError;
 use crate::{AppState, StoreError};
 
+pub use flash::{Flashes, FLASH_TTL_SECS};
 pub use qr::qr_svg;
 pub use session::{
     AdminAuth, AdminPost, PublicPost, ADMIN_COOKIE, FORM_COOKIE, SESSION_IDLE_SECS,
@@ -33,6 +41,7 @@ pub use session::{
 };
 
 const ADMIN_CSS: &[u8] = include_bytes!("../../static/admin.css");
+const ADMIN_JS: &[u8] = include_bytes!("../../static/admin.js");
 
 /// FNV-1a, for versioning static file URLs by their contents at compile time.
 const fn fnv1a(bytes: &[u8]) -> u64 {
@@ -56,6 +65,16 @@ pub fn css_url() -> &'static str {
     &CSS_URL
 }
 
+const JS_HASH: u64 = fnv1a(ADMIN_JS);
+static JS_URL: LazyLock<String> =
+    LazyLock::new(|| format!("/admin/static/admin.js?v={JS_HASH:016x}"));
+
+/// Where signed-in pages load `admin.js` (copy and confirm buttons) from,
+/// versioned by its contents like [`css_url`].
+pub fn js_url() -> &'static str {
+    &JS_URL
+}
+
 /// Static files: a year, immutable (URLs change when the contents do).
 const STATIC_CACHE: &str = "public, max-age=31536000, immutable";
 
@@ -72,11 +91,38 @@ pub fn router() -> Router<AppState> {
         .route("/admin/signout", post(setup::signout))
         .route("/admin/setup", get(setup::setup_page).post(setup::setup))
         .route("/admin/setup/done", get(setup::setup_done))
+        .route("/admin/users", get(users::list).post(users::add))
+        .route("/admin/users/{id}/invite", post(users::reissue))
+        .route("/admin/users/{id}/disable", post(users::disable))
+        .route("/admin/users/{id}/enable", post(users::enable))
+        .route("/admin/users/{id}/make-admin", post(users::make_admin))
+        .route("/admin/users/{id}/remove-admin", post(users::remove_admin))
+        .route("/admin/users/{id}/sign-out", post(users::sign_out))
+        .route(
+            "/admin/users/{id}/delete",
+            get(users::confirm_delete).post(users::delete),
+        )
+        .route("/invite/done", get(invite::done))
+        .route("/invite/{token}", get(invite::page).post(invite::complete))
         .route("/admin/static/{file}", get(static_file))
         .route("/admin/{*rest}", get(not_found).post(not_found))
+        .layer(axum::Extension(Flashes::default()))
         .layer(axum::middleware::map_response(security_headers))
 }
 
+/// Post/redirect/get: stores `flash` for the admin's session and redirects
+/// to `to` (a page under `/admin`).
+pub(crate) fn redirect_with(
+    state: &AppState,
+    flashes: &Flashes,
+    auth: &AdminAuth,
+    to: &str,
+    flash: flash::Flash,
+) -> Response {
+    flashes.put(auth.session_key(), flash, state.now());
+    setup::see_other(to, None)
+}
+
 /// `GET /admin`: the Users page.
 async fn home(_auth: AdminAuth) -> Redirect {
     Redirect::to("/admin/users")
@@ -85,6 +131,7 @@ async fn home(_auth: AdminAuth) -> Redirect {
 async fn static_file(Path(file): Path<String>) -> Response {
     let (body, content_type) = match file.as_str() {
         "admin.css" => (ADMIN_CSS, "text/css; charset=utf-8"),
+        "admin.js" => (ADMIN_JS, "text/javascript; charset=utf-8"),
         _ => return not_found().await,
     };
     (
@@ -147,6 +194,54 @@ pub(crate) struct MessagePage<'a> {
     pub link: Option<(&'a str, &'a str)>,
 }
 
+/// What the signed-in layout (`admin.html`) needs: the active tab, the
+/// admin's name, the CSRF token for the sign-out form, and an optional
+/// notice or error for the top of the page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct Nav {
+    pub active: &'static str,
+    pub username: String,
+    pub csrf: String,
+    pub notice: Option<String>,
+    pub error: Option<String>,
+}
+
+impl Nav {
+    pub fn new(auth: &AdminAuth, active: &'static str) -> Nav {
+        Nav {
+            active,
+            username: auth.user.username.clone(),
+            csrf: auth.csrf.clone(),
+            notice: None,
+            error: None,
+        }
+    }
+
+    /// The layout for a page, with the session's flash (if any) moved into
+    /// its notice and error; the rest of the flash is returned for the page.
+    pub fn with_flash(
+        state: &AppState,
+        flashes: &Flashes,
+        auth: &AdminAuth,
+        active: &'static str,
+    ) -> (Nav, flash::Flash) {
+        let mut flash = flashes
+            .take(&auth.session_key(), state.now())
+            .unwrap_or_default();
+        let nav = Nav {
+            notice: flash.notice.take(),
+            error: flash.error.take(),
+            ..Nav::new(auth, active)
+        };
+        (nav, flash)
+    }
+}
+
+/// A page for a service error that has no better place to show.
+pub(crate) fn service_error_page(err: &AdminError) -> Response {
+    message_page(error_status(err), "Error", &error_text(err), None)
+}
+
 /// A page with a title, a sentence and an optional link.
 pub(crate) fn message_page(
     status: StatusCode,
diff --git a/crates/server/src/web/session.rs b/crates/server/src/web/session.rs
index c21eb8a..9c2a694 100644
--- a/crates/server/src/web/session.rs
+++ b/crates/server/src/web/session.rs
@@ -203,6 +203,12 @@ impl std::fmt::Debug for AdminAuth {
 }
 
 impl AdminAuth {
+    /// The session's identity for server-side per-session data (flashes):
+    /// the hash of its cookie token.
+    pub(crate) fn session_key(&self) -> TokenHash {
+        self.hash
+    }
+
     /// Ends this session; returns the `Set-Cookie` value that clears the cookie.
     pub async fn end(&self, state: &AppState) -> Result<HeaderValue, StoreError> {
         let hash = self.hash;
diff --git a/crates/server/src/web/setup.rs b/crates/server/src/web/setup.rs
index 884be76..e8b4c13 100644
--- a/crates/server/src/web/setup.rs
+++ b/crates/server/src/web/setup.rs
@@ -130,8 +130,10 @@ pub async fn signin(
 /// `POST /admin/signout`.
 pub async fn signout(
     State(state): State<AppState>,
+    axum::Extension(flashes): axum::Extension<super::Flashes>,
     AdminPost { auth, .. }: AdminPost<NoFields>,
 ) -> Response {
+    flashes.forget(&auth.session_key());
     match auth.end(&state).await {
         Ok(cookie) => see_other(session::SIGN_IN_PATH, Some(cookie)),
         Err(err) => server_error(&err),
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index f12ece9..06ca67d 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -11,8 +11,12 @@ use askama::Template;
 use halo_server_auth::TotpSecret;
 
 use super::qr::TotpView;
+use uuid::Uuid;
+
+use super::invite::{InviteDonePage, InvitePage};
 use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
-use super::MessagePage;
+use super::users::{DeletePage, LinkView, UserRow, UsersPage};
+use super::{MessagePage, Nav};
 
 /// Set to `1` to rewrite the golden files instead of comparing.
 const UPDATE_ENV: &str = "HALO_UPDATE_SNAPSHOTS";
@@ -61,6 +65,21 @@ pub(crate) fn fixed_totp(username: &str) -> TotpView {
 
 pub(crate) const CSRF: &str = "csrf-token-for-snapshots";
 
+/// A fixed id: `0000000n-0000-4000-8000-00000000000n`.
+pub(crate) fn id(n: u8) -> Uuid {
+    Uuid::parse_str(&format!("0000000{n}-0000-4000-8000-00000000000{n}")).expect("uuid")
+}
+
+pub(crate) fn nav(active: &'static str) -> Nav {
+    Nav {
+        active,
+        username: "root".into(),
+        csrf: CSRF.into(),
+        notice: None,
+        error: None,
+    }
+}
+
 #[test]
 fn signin() {
     assert_snapshot(
@@ -142,3 +161,139 @@ fn message() {
         },
     );
 }
+
+fn user_rows() -> Vec<UserRow> {
+    vec![
+        UserRow {
+            id: id(1),
+            username: "ada".into(),
+            is_admin: false,
+            disabled: false,
+            status: "Invite pending",
+            is_self: false,
+            devices: 0,
+            vaults: 0,
+            created: "2023-11-14 22:13 UTC".into(),
+        },
+        UserRow {
+            id: id(2),
+            username: "bob\"<script>'".into(),
+            is_admin: false,
+            disabled: true,
+            status: "Disabled",
+            is_self: false,
+            devices: 2,
+            vaults: 1,
+            created: "2023-11-15 08:00 UTC".into(),
+        },
+        UserRow {
+            id: id(3),
+            username: "root".into(),
+            is_admin: true,
+            disabled: false,
+            status: "Active",
+            is_self: true,
+            devices: 1,
+            vaults: 3,
+            created: "2023-11-14 22:00 UTC".into(),
+        },
+    ]
+}
+
+#[test]
+fn users() {
+    assert_snapshot(
+        "users",
+        &UsersPage {
+            nav: nav("users"),
+            rows: user_rows(),
+            link: None,
+            new_username: String::new(),
+        },
+    );
+    assert_snapshot(
+        "users_invite_link",
+        &UsersPage {
+            nav: nav("users"),
+            rows: user_rows(),
+            link: Some(LinkView {
+                title: "Added ada.".into(),
+                username: "ada".into(),
+                url: "https://halo.example.com/invite/invite-token".into(),
+                expires: Some("2023-11-21 22:13 UTC".into()),
+            }),
+            new_username: String::new(),
+        },
+    );
+    let mut error_nav = nav("users");
+    error_nav.error = Some("The server must keep at least one admin.".into());
+    assert_snapshot(
+        "users_error",
+        &UsersPage {
+            nav: error_nav,
+            rows: user_rows(),
+            link: None,
+            new_username: "has space".into(),
+        },
+    );
+}
+
+#[test]
+fn user_delete() {
+    assert_snapshot(
+        "user_delete",
+        &DeletePage {
+            nav: nav("users"),
+            id: id(2),
+            username: "bob".into(),
+            owned_vaults: 1,
+        },
+    );
+    assert_snapshot(
+        "user_delete_no_vaults",
+        &DeletePage {
+            nav: nav("users"),
+            id: id(1),
+            username: "ada".into(),
+            owned_vaults: 0,
+        },
+    );
+}
+
+#[test]
+fn invite() {
+    assert_snapshot(
+        "invite",
+        &InvitePage {
+            username: "ada".into(),
+            server: "https://halo.example.com".into(),
+            token: "invite-token".into(),
+            csrf: CSRF.into(),
+            totp: fixed_totp("ada"),
+            error: None,
+        },
+    );
+    assert_snapshot(
+        "invite_done",
+        &InviteDonePage {
+            username: "ada@home".into(),
+            server: "https://halo.example.com".into(),
+        },
+    );
+}
+
+#[test]
+fn hostile_names_are_escaped_in_text_and_attributes() {
+    let html = UsersPage {
+        nav: nav("users"),
+        rows: user_rows(),
+        link: None,
+        new_username: "x\" onfocus=\"alert(1)".into(),
+    }
+    .render()
+    .expect("renders");
+    assert!(!html.contains("bob\"<script>'"));
+    assert!(!html.contains("<script>"));
+    assert!(html.contains("data-confirm=\"Make bob&#34;&#60;script&#62;&#39; an admin?"));
+    assert!(html.contains("value=\"x&#34; onfocus=&#34;alert(1)\""));
+}
diff --git a/crates/server/src/web/users.rs b/crates/server/src/web/users.rs
new file mode 100644
index 0000000..05fe060
--- /dev/null
+++ b/crates/server/src/web/users.rs
@@ -0,0 +1,387 @@
+//! Users: list, add (with an invite link), re-issue invite, disable and
+//! enable, make and remove admin, sign out all devices, delete.
+//!
+//! Every POST redirects (post/redirect/get) with a one-time flash: a notice,
+//! an error, or a new invite link, shown once by the next page.
+
+use askama::Template;
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use serde::Deserialize;
+use uuid::Uuid;
+
+use super::flash::Flash;
+use super::format::when;
+use super::session::{AdminAuth, AdminPost, NoFields};
+use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
+use crate::admin::{self, AdminError, Link, UserSummary, VaultDisposition};
+use crate::AppState;
+
+const USERS: &str = "/admin/users";
+
+/// An invite link to show once, above the table. `Debug` leaves out the
+/// URL, which embeds the invite token.
+#[derive(Clone, PartialEq, Eq)]
+pub(crate) struct LinkView {
+    pub title: String,
+    pub username: String,
+    pub url: String,
+    pub expires: Option<String>,
+}
+
+impl std::fmt::Debug for LinkView {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("LinkView")
+            .field("title", &self.title)
+            .field("username", &self.username)
+            .finish_non_exhaustive()
+    }
+}
+
+impl LinkView {
+    fn new(title: &str, username: &str, link: &Link) -> LinkView {
+        LinkView {
+            title: title.to_string(),
+            username: username.to_string(),
+            url: link.url.clone(),
+            expires: link.expires_at.map(when),
+        }
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct UserRow {
+    pub id: Uuid,
+    pub username: String,
+    pub is_admin: bool,
+    pub disabled: bool,
+    pub status: &'static str,
+    /// The signed-in admin's own row: no re-issue, disable, remove-admin or delete.
+    pub is_self: bool,
+    pub devices: u32,
+    pub vaults: u32,
+    pub created: String,
+}
+
+impl UserRow {
+    fn new(summary: &UserSummary, me: Uuid) -> UserRow {
+        let user = &summary.user;
+        let status = if user.disabled {
+            "Disabled"
+        } else if summary.invite_pending {
+            "Invite pending"
+        } else if !user.has_password {
+            "No password"
+        } else {
+            "Active"
+        };
+        UserRow {
+            id: user.id,
+            username: user.username.clone(),
+            is_admin: user.is_admin,
+            disabled: user.disabled,
+            status,
+            is_self: user.id == me,
+            devices: summary.live_devices,
+            vaults: summary.owned_vaults,
+            created: when(user.created_at),
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "users.html")]
+pub(crate) struct UsersPage {
+    pub nav: Nav,
+    pub rows: Vec<UserRow>,
+    pub link: Option<LinkView>,
+    /// The add-user form's username, after a rejected add.
+    pub new_username: String,
+}
+
+/// `GET /admin/users`, with the session's flash.
+pub async fn list(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, flash) = Nav::with_flash(&state, &flashes, &auth, "users");
+    match admin::list_users(&state).await {
+        Ok(users) => render(
+            StatusCode::OK,
+            &UsersPage {
+                nav,
+                rows: users
+                    .iter()
+                    .map(|u| UserRow::new(u, auth.user.id))
+                    .collect(),
+                new_username: flash.field("username").unwrap_or_default().to_string(),
+                link: flash.link,
+            },
+        ),
+        Err(err) => service_error_page(&err),
+    }
+}
+
+/// Redirects to the Users page with what happened.
+fn done(
+    state: &AppState,
+    flashes: &Flashes,
+    auth: &AdminAuth,
+    result: Result<Flash, AdminError>,
+) -> Response {
+    let flash = result.unwrap_or_else(|err| Flash::error(error_text(&err)));
+    redirect_with(state, flashes, auth, USERS, flash)
+}
+
+#[derive(Deserialize)]
+pub struct AddUser {
+    #[serde(default)]
+    username: String,
+    #[serde(default)]
+    admin: Option<String>,
+}
+
+/// `POST /admin/users`: adds the user; the Users page then shows their
+/// invite link once.
+pub async fn add(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, form }: AdminPost<AddUser>,
+) -> Response {
+    let is_admin = form.admin.is_some_and(|v| !v.is_empty());
+    let flash = match admin::create_user(&state, form.username.trim(), is_admin).await {
+        Ok((user, link)) => Flash {
+            link: Some(LinkView::new(
+                &format!("Added {}.", user.username),
+                &user.username,
+                &link,
+            )),
+            ..Flash::default()
+        },
+        Err(err) => Flash {
+            error: Some(error_text(&err)),
+            form: vec![("username".into(), form.username)],
+            ..Flash::default()
+        },
+    };
+    redirect_with(&state, &flashes, &auth, USERS, flash)
+}
+
+/// Admins can't lock themselves out from the web admin: re-issuing their own
+/// invite, disabling, demoting or deleting themselves is refused (another
+/// admin, or `reset-admin`, can do it).
+const NOT_YOURSELF: &str = "You can't do that to your own account here; ask another admin.";
+
+/// The user in the path, or `NoSuchUser` for anything that isn't a UUID.
+fn user_id(text: &str) -> Result<Uuid, AdminError> {
+    Uuid::parse_str(text).map_err(|_| AdminError::NoSuchUser)
+}
+
+async fn summary(state: &AppState, id: Uuid) -> Result<UserSummary, AdminError> {
+    admin::list_users(state)
+        .await?
+        .into_iter()
+        .find(|s| s.user.id == id)
+        .ok_or(AdminError::NoSuchUser)
+}
+
+/// `POST /admin/users/{id}/invite`: clears the password and TOTP, signs out
+/// the user's devices; the Users page then shows the new invite link once.
+pub async fn reissue(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    let result = async {
+        let id = user_id(&id)?;
+        if id == auth.user.id {
+            return Ok(Flash::error(NOT_YOURSELF));
+        }
+        let name = summary(&state, id).await?.user.username;
+        let link = admin::reissue_invite(&state, id).await?;
+        Ok(Flash {
+            link: Some(LinkView::new(
+                &format!("New invite for {name}."),
+                &name,
+                &link,
+            )),
+            ..Flash::default()
+        })
+    }
+    .await;
+    done(&state, &flashes, &auth, result)
+}
+
+/// What a per-user action does.
+#[derive(Debug, Clone, Copy)]
+enum Action {
+    Disable,
+    Enable,
+    MakeAdmin,
+    RemoveAdmin,
+    SignOut,
+}
+
+async fn act(state: &AppState, me: Uuid, id: &str, action: Action) -> Result<Flash, AdminError> {
+    let id = user_id(id)?;
+    if id == me && matches!(action, Action::Disable | Action::RemoveAdmin) {
+        return Ok(Flash::error(NOT_YOURSELF));
+    }
+    let name = summary(state, id).await?.user.username;
+    let text = match action {
+        Action::Disable => {
+            admin::set_disabled(state, id, true).await?;
+            format!("Disabled {name}.")
+        }
+        Action::Enable => {
+            admin::set_disabled(state, id, false).await?;
+            format!("Enabled {name}.")
+        }
+        Action::MakeAdmin => {
+            admin::set_admin(state, id, true).await?;
+            format!("{name} is now an admin.")
+        }
+        Action::RemoveAdmin => {
+            admin::set_admin(state, id, false).await?;
+            format!("{name} is no longer an admin.")
+        }
+        Action::SignOut => {
+            let n = admin::sign_out_all(state, id).await?;
+            let devices = if n == 1 { "device" } else { "devices" };
+            format!("Signed {name} out of {n} {devices}.")
+        }
+    };
+    Ok(Flash::notice(text))
+}
+
+macro_rules! action_handler {
+    ($name:ident, $action:expr, $doc:literal) => {
+        #[doc = $doc]
+        pub async fn $name(
+            State(state): State<AppState>,
+            Extension(flashes): Extension<Flashes>,
+            Path(id): Path<String>,
+            AdminPost { auth, .. }: AdminPost<NoFields>,
+        ) -> Response {
+            let result = act(&state, auth.user.id, &id, $action).await;
+            done(&state, &flashes, &auth, result)
+        }
+    };
+}
+
+action_handler!(
+    disable,
+    Action::Disable,
+    "`POST /admin/users/{id}/disable` (never the last enabled admin)."
+);
+action_handler!(enable, Action::Enable, "`POST /admin/users/{id}/enable`.");
+action_handler!(
+    make_admin,
+    Action::MakeAdmin,
+    "`POST /admin/users/{id}/make-admin`."
+);
+action_handler!(
+    remove_admin,
+    Action::RemoveAdmin,
+    "`POST /admin/users/{id}/remove-admin` (never the last admin)."
+);
+action_handler!(
+    sign_out,
+    Action::SignOut,
+    "`POST /admin/users/{id}/sign-out`: revokes all the user's devices."
+);
+
+#[derive(Template)]
+#[template(path = "user_delete.html")]
+pub(crate) struct DeletePage {
+    pub nav: Nav,
+    pub id: Uuid,
+    pub username: String,
+    pub owned_vaults: u32,
+}
+
+/// `GET /admin/users/{id}/delete`: asks for confirmation, and what to do
+/// with the user's vaults.
+pub async fn confirm_delete(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    auth: AdminAuth,
+) -> Response {
+    let found = match user_id(&id) {
+        Ok(id) => summary(&state, id).await,
+        Err(err) => Err(err),
+    };
+    match found {
+        Ok(summary) if summary.user.id == auth.user.id => {
+            done(&state, &flashes, &auth, Ok(Flash::error(NOT_YOURSELF)))
+        }
+        Ok(summary) => {
+            let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "users");
+            render(
+                StatusCode::OK,
+                &DeletePage {
+                    nav,
+                    id: summary.user.id,
+                    username: summary.user.username,
+                    owned_vaults: summary.owned_vaults,
+                },
+            )
+        }
+        Err(err) => done(&state, &flashes, &auth, Err(err)),
+    }
+}
+
+#[derive(Deserialize)]
+pub struct DeleteForm {
+    #[serde(default)]
+    vaults: Option<String>,
+}
+
+/// `POST /admin/users/{id}/delete`: `vaults` is `delete` or `keep`; it's
+/// required when the user owns vaults (otherwise back to the confirmation).
+pub async fn delete(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    AdminPost { auth, form }: AdminPost<DeleteForm>,
+) -> Response {
+    let disposition = match form.vaults.as_deref() {
+        Some("delete") => Some(VaultDisposition::Delete),
+        Some("keep") => Some(VaultDisposition::Keep),
+        _ => None,
+    };
+    let result = async {
+        let uid = user_id(&id)?;
+        if uid == auth.user.id {
+            return Ok(Some(Flash::error(NOT_YOURSELF)));
+        }
+        let summary = summary(&state, uid).await?;
+        let disposition = match (disposition, summary.owned_vaults) {
+            (Some(d), _) => d,
+            (None, 0) => VaultDisposition::Keep,
+            (None, _) => return Ok(None),
+        };
+        admin::delete_user(&state, uid, disposition).await?;
+        Ok::<_, AdminError>(Some(Flash::notice(format!(
+            "Deleted {}.",
+            summary.user.username
+        ))))
+    }
+    .await;
+    match result {
+        Ok(Some(flash)) => done(&state, &flashes, &auth, Ok(flash)),
+        Ok(None) => redirect_with(
+            &state,
+            &flashes,
+            &auth,
+            &format!("/admin/users/{id}/delete"),
+            Flash::error("Choose what happens to their vaults."),
+        ),
+        Err(err) => done(&state, &flashes, &auth, Err(err)),
+    }
+}
diff --git a/crates/server/static/admin.js b/crates/server/static/admin.js
new file mode 100644
index 0000000..3d45654
--- /dev/null
+++ b/crates/server/static/admin.js
@@ -0,0 +1,21 @@
+// Halo web admin: the only script, loaded on signed-in pages. Hand-written;
+// no build step. Pages are plain full page loads.
+//
+// - <button data-copy="text"> copies its text to the clipboard.
+// - <form data-confirm="question"> asks before it is submitted.
+document.addEventListener("click", function (event) {
+  var button = event.target.closest("button[data-copy]");
+  if (!button || !navigator.clipboard) {
+    return;
+  }
+  navigator.clipboard.writeText(button.dataset.copy).then(function () {
+    button.textContent = "Copied";
+  });
+});
+
+document.addEventListener("submit", function (event) {
+  var form = event.target.closest("form[data-confirm]");
+  if (form && !window.confirm(form.dataset.confirm)) {
+    event.preventDefault();
+  }
+});
diff --git a/crates/server/templates/admin.html b/crates/server/templates/admin.html
new file mode 100644
index 0000000..5cfec68
--- /dev/null
+++ b/crates/server/templates/admin.html
@@ -0,0 +1,32 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>{% block title %}{% endblock %} · Halo admin</title>
+<link rel="stylesheet" href="{{ crate::web::css_url() }}">
+<script src="{{ crate::web::js_url() }}" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users"{% if nav.active == "users" %} class="active"{% endif %}>Users</a>
+<a href="/admin/devices"{% if nav.active == "devices" %} class="active"{% endif %}>Devices</a>
+<a href="/admin/vaults"{% if nav.active == "vaults" %} class="active"{% endif %}>Vaults</a>
+<a href="/admin/settings"{% if nav.active == "settings" %} class="active"{% endif %}>Server settings</a>
+</nav>
+<span class="muted">{{ nav.username }}</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+{% if let Some(notice) = nav.notice %}<div class="notice" role="status">{{ notice }}</div>{% endif %}
+{% if let Some(error) = nav.error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+{% block content %}{% endblock %}
+</main>
+</body>
+</html>
diff --git a/crates/server/templates/invite.html b/crates/server/templates/invite.html
new file mode 100644
index 0000000..1d854fd
--- /dev/null
+++ b/crates/server/templates/invite.html
@@ -0,0 +1,16 @@
+{% extends "public.html" %}
+{% block title %}Join Halo{% endblock %}
+{% block content %}
+<h1>Welcome, {{ username }}</h1>
+<p>Choose a password and set up an authenticator for your Halo account on {{ server }}.</p>
+{% if let Some(error) = error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+<form method="post" action="/invite/{{ token }}" class="card">
+<input type="hidden" name="csrf" value="{{ csrf }}">
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="new-password" minlength="8" required>
+<label for="confirm">Password again</label>
+<input id="confirm" name="confirm" type="password" autocomplete="new-password" minlength="8" required>
+{% include "totp_fields.html" %}
+<button type="submit">Create account</button>
+</form>
+{% endblock %}
diff --git a/crates/server/templates/invite_done.html b/crates/server/templates/invite_done.html
new file mode 100644
index 0000000..724b81c
--- /dev/null
+++ b/crates/server/templates/invite_done.html
@@ -0,0 +1,11 @@
+{% extends "public.html" %}
+{% block title %}You're all set{% endblock %}
+{% block content %}
+<h1>You're all set</h1>
+<p>Sign in from the Halo app with these details and your authenticator. The code you just entered is used up, so sign in with the next one it shows.</p>
+<section>
+<p>Server: <code>{{ server }}</code></p>
+<p>Username: <code>{{ username }}</code></p>
+<p><a class="button" href="halo://server?url={{ server|urlencode_strict }}&amp;user={{ username|urlencode_strict }}">Open in Halo</a></p>
+</section>
+{% endblock %}
diff --git a/crates/server/templates/link_box.html b/crates/server/templates/link_box.html
new file mode 100644
index 0000000..f189aae
--- /dev/null
+++ b/crates/server/templates/link_box.html
@@ -0,0 +1,9 @@
+{% if let Some(link) = link %}
+<section class="notice">
+<p><strong>{{ link.title }}</strong> Send this link to {{ link.username }}. It works once{% if let Some(expires) = link.expires %} and expires {{ expires }}{% endif %}.</p>
+<div class="copy">
+<input type="text" readonly value="{{ link.url }}" aria-label="Invite link">
+<button type="button" class="secondary" data-copy="{{ link.url }}">Copy</button>
+</div>
+</section>
+{% endif %}
diff --git a/crates/server/templates/user_delete.html b/crates/server/templates/user_delete.html
new file mode 100644
index 0000000..790c83b
--- /dev/null
+++ b/crates/server/templates/user_delete.html
@@ -0,0 +1,18 @@
+{% extends "admin.html" %}
+{% block title %}Delete {{ username }}{% endblock %}
+{% block content %}
+<h1>Delete {{ username }}</h1>
+<section>
+<form method="post" action="/admin/users/{{ id }}/delete">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<p>{{ username }} is signed out everywhere and can no longer sign in. This can't be undone.</p>
+{% if owned_vaults > 0 %}
+<p>{{ username }} owns {{ owned_vaults }} {% if owned_vaults == 1 %}vault{% else %}vaults{% endif %}. What should happen to {% if owned_vaults == 1 %}it{% else %}them{% endif %}?</p>
+<label class="inline"><input type="radio" name="vaults" value="delete" required> Delete their vaults</label><br>
+<label class="inline"><input type="radio" name="vaults" value="keep" required> Keep them (unreachable until ownership can be transferred)</label><br>
+{% endif %}
+<button class="danger" type="submit">Delete {{ username }}</button>
+<a href="/admin/users">Cancel</a>
+</form>
+</section>
+{% endblock %}
diff --git a/crates/server/templates/users.html b/crates/server/templates/users.html
new file mode 100644
index 0000000..a9f90b2
--- /dev/null
+++ b/crates/server/templates/users.html
@@ -0,0 +1,53 @@
+{% extends "admin.html" %}
+{% block title %}Users{% endblock %}
+{% block content %}
+<h1>Users</h1>
+{% include "link_box.html" %}
+<section>
+<table>
+<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+{% for row in rows %}
+<tr id="user-{{ row.id }}">
+<td>{{ row.username }}{% if row.is_admin %} <span class="badge">admin</span>{% endif %}</td>
+<td>{{ row.status }}</td>
+<td>{{ row.devices }}</td>
+<td>{{ row.vaults }}</td>
+<td>{{ row.created }}</td>
+<td class="actions">
+{% if row.is_self %}
+<form method="post" action="/admin/users/{{ row.id }}/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+{% else %}
+<form method="post" action="/admin/users/{{ row.id }}/invite" data-confirm="Clear {{ row.username }}&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Re-issue invite</button></form>
+{% if row.disabled %}
+<form method="post" action="/admin/users/{{ row.id }}/enable"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Enable</button></form>
+{% else %}
+<form method="post" action="/admin/users/{{ row.id }}/disable" data-confirm="Disable {{ row.username }}? Their devices stop syncing at once."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Disable</button></form>
+{% endif %}
+{% if row.is_admin %}
+<form method="post" action="/admin/users/{{ row.id }}/remove-admin" data-confirm="Remove {{ row.username }}&#39;s admin rights?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Remove admin</button></form>
+{% else %}
+<form method="post" action="/admin/users/{{ row.id }}/make-admin" data-confirm="Make {{ row.username }} an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Make admin</button></form>
+{% endif %}
+<form method="post" action="/admin/users/{{ row.id }}/sign-out" data-confirm="Sign {{ row.username }} out on all their devices?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/{{ row.id }}/delete">Delete</a>
+{% endif %}
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="{{ new_username }}" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+{% endblock %}
diff --git a/crates/server/tests/common/browser.rs b/crates/server/tests/common/browser.rs
index 2059c7c..0d0d4f2 100644
--- a/crates/server/tests/common/browser.rs
+++ b/crates/server/tests/common/browser.rs
@@ -140,6 +140,16 @@ impl Browser {
         self.post(path, &refs).await
     }
 
+    /// Post/redirect/get: POSTs the form, expects a 303 and returns the page
+    /// it redirects to.
+    pub async fn submit(&mut self, path: &str, fields: &[(&str, &str)]) -> Page {
+        let page = self.post(path, fields).await;
+        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
+        let to = page.location().to_string();
+        assert!(to.starts_with('/'), "redirect to {to}");
+        self.get(&to).await
+    }
+
     /// Signs in through the sign-in page; panics unless it works.
     pub async fn sign_in(&mut self, server: &TestServer, user: &TestUser) -> Page {
         let page = self.get("/admin/signin").await;
diff --git a/crates/server/tests/snapshots/invite.html b/crates/server/tests/snapshots/invite.html
new file mode 100644
index 0000000..97118a5
--- /dev/null
+++ b/crates/server/tests/snapshots/invite.html
@@ -0,0 +1,35 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Join Halo · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Welcome, ada</h1>
+<p>Choose a password and set up an authenticator for your Halo account on https://halo.example.com.</p>
+
+<form method="post" action="/invite/invite-token" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="password">Password</label>
+<input id="password" name="password" type="password" autocomplete="new-password" minlength="8" required>
+<label for="confirm">Password again</label>
+<input id="confirm" name="confirm" type="password" autocomplete="new-password" minlength="8" required>
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr"><svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="245" height="245" viewBox="0 0 245 245" shape-rendering="crispEdges"><rect x="0" y="0" width="245" height="245" fill="#fff"/><path fill="#000" d="M20 20h5v5H20V20M25 20h5v5H25V20M30 20h5v5H30V20M35 20h5v5H35V20M40 20h5v5H40V20M45 20h5v5H45V20M50 20h5v5H50V20M60 20h5v5H60V20M70 20h5v5H70V20M95 20h5v5H95V20M120 20h5v5H120V20M125 20h5v5H125V20M140 20h5v5H140V20M160 20h5v5H160V20M180 20h5v5H180V20M190 20h5v5H190V20M195 20h5v5H195V20M200 20h5v5H200V20M205 20h5v5H205V20M210 20h5v5H210V20M215 20h5v5H215V20M220 20h5v5H220V20M20 25h5v5H20V25M50 25h5v5H50V25M60 25h5v5H60V25M65 25h5v5H65V25M85 25h5v5H85V25M95 25h5v5H95V25M100 25h5v5H100V25M105 25h5v5H105V25M115 25h5v5H115V25M120 25h5v5H120V25M125 25h5v5H125V25M135 25h5v5H135V25M145 25h5v5H145V25M150 25h5v5H150V25M165 25h5v5H165V25M170 25h5v5H170V25M180 25h5v5H180V25M190 25h5v5H190V25M220 25h5v5H220V25M20 30h5v5H20V30M30 30h5v5H30V30M35 30h5v5H35V30M40 30h5v5H40V30M50 30h5v5H50V30M60 30h5v5H60V30M75 30h5v5H75V30M80 30h5v5H80V30M85 30h5v5H85V30M90 30h5v5H90V30M100 30h5v5H100V30M105 30h5v5H105V30M110 30h5v5H110V30M115 30h5v5H115V30M120 30h5v5H120V30M125 30h5v5H125V30M130 30h5v5H130V30M135 30h5v5H135V30M140 30h5v5H140V30M145 30h5v5H145V30M170 30h5v5H170V30M190 30h5v5H190V30M200 30h5v5H200V30M205 30h5v5H205V30M210 30h5v5H210V30M220 30h5v5H220V30M20 35h5v5H20V35M30 35h5v5H30V35M35 35h5v5H35V35M40 35h5v5H40V35M50 35h5v5H50V35M65 35h5v5H65V35M75 35h5v5H75V35M85 35h5v5H85V35M95 35h5v5H95V35M100 35h5v5H100V35M120 35h5v5H120V35M130 35h5v5H130V35M145 35h5v5H145V35M150 35h5v5H150V35M160 35h5v5H160V35M165 35h5v5H165V35M170 35h5v5H170V35M180 35h5v5H180V35M190 35h5v5H190V35M200 35h5v5H200V35M205 35h5v5H205V35M210 35h5v5H210V35M220 35h5v5H220V35M20 40h5v5H20V40M30 40h5v5H30V40M35 40h5v5H35V40M40 40h5v5H40V40M50 40h5v5H50V40M60 40h5v5H60V40M65 40h5v5H65V40M85 40h5v5H85V40M95 40h5v5H95V40M100 40h5v5H100V40M110 40h5v5H110V40M115 40h5v5H115V40M130 40h5v5H130V40M135 40h5v5H135V40M155 40h5v5H155V40M160 40h5v5H160V40M175 40h5v5H175V40M180 40h5v5H180V40M190 40h5v5H190V40M200 40h5v5H200V40M205 40h5v5H205V40M210 40h5v5H210V40M220 40h5v5H220V40M20 45h5v5H20V45M50 45h5v5H50V45M65 45h5v5H65V45M70 45h5v5H70V45M75 45h5v5H75V45M80 45h5v5H80V45M85 45h5v5H85V45M90 45h5v5H90V45M100 45h5v5H100V45M125 45h5v5H125V45M135 45h5v5H135V45M155 45h5v5H155V45M160 45h5v5H160V45M180 45h5v5H180V45M190 45h5v5H190V45M220 45h5v5H220V45M20 50h5v5H20V50M25 50h5v5H25V50M30 50h5v5H30V50M35 50h5v5H35V50M40 50h5v5H40V50M45 50h5v5H45V50M50 50h5v5H50V50M60 50h5v5H60V50M70 50h5v5H70V50M80 50h5v5H80V50M90 50h5v5H90V50M100 50h5v5H100V50M110 50h5v5H110V50M120 50h5v5H120V50M130 50h5v5H130V50M140 50h5v5H140V50M150 50h5v5H150V50M160 50h5v5H160V50M170 50h5v5H170V50M180 50h5v5H180V50M190 50h5v5H190V50M195 50h5v5H195V50M200 50h5v5H200V50M205 50h5v5H205V50M210 50h5v5H210V50M215 50h5v5H215V50M220 50h5v5H220V50M95 55h5v5H95V55M100 55h5v5H100V55M120 55h5v5H120V55M130 55h5v5H130V55M145 55h5v5H145V55M150 55h5v5H150V55M160 55h5v5H160V55M20 60h5v5H20V60M35 60h5v5H35V60M40 60h5v5H40V60M45 60h5v5H45V60M50 60h5v5H50V60M55 60h5v5H55V60M60 60h5v5H60V60M65 60h5v5H65V60M75 60h5v5H75V60M85 60h5v5H85V60M90 60h5v5H90V60M100 60h5v5H100V60M105 60h5v5H105V60M115 60h5v5H115V60M120 60h5v5H120V60M130 60h5v5H130V60M140 60h5v5H140V60M155 60h5v5H155V60M165 60h5v5H165V60M170 60h5v5H170V60M185 60h5v5H185V60M200 60h5v5H200V60M210 60h5v5H210V60M215 60h5v5H215V60M220 60h5v5H220V60M25 65h5v5H25V65M30 65h5v5H30V65M45 65h5v5H45V65M70 65h5v5H70V65M80 65h5v5H80V65M95 65h5v5H95V65M115 65h5v5H115V65M120 65h5v5H120V65M125 65h5v5H125V65M135 65h5v5H135V65M150 65h5v5H150V65M155 65h5v5H155V65M165 65h5v5H165V65M170 65h5v5H170V65M175 65h5v5H175V65M180 65h5v5H180V65M185 65h5v5H185V65M205 65h5v5H205V65M20 70h5v5H20V70M35 70h5v5H35V70M50 70h5v5H50V70M55 70h5v5H55V70M60 70h5v5H60V70M85 70h5v5H85V70M95 70h5v5H95V70M135 70h5v5H135V70M140 70h5v5H140V70M145 70h5v5H145V70M155 70h5v5H155V70M170 70h5v5H170V70M180 70h5v5H180V70M185 70h5v5H185V70M195 70h5v5H195V70M200 70h5v5H200V70M205 70h5v5H205V70M215 70h5v5H215V70M20 75h5v5H20V75M25 75h5v5H25V75M35 75h5v5H35V75M60 75h5v5H60V75M65 75h5v5H65V75M85 75h5v5H85V75M110 75h5v5H110V75M135 75h5v5H135V75M150 75h5v5H150V75M165 75h5v5H165V75M175 75h5v5H175V75M200 75h5v5H200V75M205 75h5v5H205V75M220 75h5v5H220V75M30 80h5v5H30V80M50 80h5v5H50V80M55 80h5v5H55V80M90 80h5v5H90V80M100 80h5v5H100V80M105 80h5v5H105V80M110 80h5v5H110V80M115 80h5v5H115V80M120 80h5v5H120V80M125 80h5v5H125V80M150 80h5v5H150V80M155 80h5v5H155V80M185 80h5v5H185V80M190 80h5v5H190V80M195 80h5v5H195V80M220 80h5v5H220V80M20 85h5v5H20V85M35 85h5v5H35V85M45 85h5v5H45V85M55 85h5v5H55V85M85 85h5v5H85V85M110 85h5v5H110V85M115 85h5v5H115V85M120 85h5v5H120V85M135 85h5v5H135V85M140 85h5v5H140V85M145 85h5v5H145V85M150 85h5v5H150V85M155 85h5v5H155V85M165 85h5v5H165V85M170 85h5v5H170V85M180 85h5v5H180V85M185 85h5v5H185V85M190 85h5v5H190V85M200 85h5v5H200V85M205 85h5v5H205V85M210 85h5v5H210V85M40 90h5v5H40V90M45 90h5v5H45V90M50 90h5v5H50V90M55 90h5v5H55V90M70 90h5v5H70V90M75 90h5v5H75V90M80 90h5v5H80V90M90 90h5v5H90V90M95 90h5v5H95V90M105 90h5v5H105V90M115 90h5v5H115V90M135 90h5v5H135V90M150 90h5v5H150V90M155 90h5v5H155V90M170 90h5v5H170V90M190 90h5v5H190V90M195 90h5v5H195V90M200 90h5v5H200V90M205 90h5v5H205V90M210 90h5v5H210V90M20 95h5v5H20V95M25 95h5v5H25V95M35 95h5v5H35V95M40 95h5v5H40V95M45 95h5v5H45V95M55 95h5v5H55V95M60 95h5v5H60V95M65 95h5v5H65V95M70 95h5v5H70V95M90 95h5v5H90V95M100 95h5v5H100V95M105 95h5v5H105V95M110 95h5v5H110V95M120 95h5v5H120V95M125 95h5v5H125V95M135 95h5v5H135V95M145 95h5v5H145V95M155 95h5v5H155V95M160 95h5v5H160V95M185 95h5v5H185V95M190 95h5v5H190V95M195 95h5v5H195V95M205 95h5v5H205V95M210 95h5v5H210V95M220 95h5v5H220V95M20 100h5v5H20V100M25 100h5v5H25V100M30 100h5v5H30V100M35 100h5v5H35V100M45 100h5v5H45V100M50 100h5v5H50V100M55 100h5v5H55V100M65 100h5v5H65V100M75 100h5v5H75V100M80 100h5v5H80V100M85 100h5v5H85V100M100 100h5v5H100V100M105 100h5v5H105V100M110 100h5v5H110V100M135 100h5v5H135V100M150 100h5v5H150V100M155 100h5v5H155V100M160 100h5v5H160V100M165 100h5v5H165V100M170 100h5v5H170V100M215 100h5v5H215V100M25 105h5v5H25V105M40 105h5v5H40V105M45 105h5v5H45V105M100 105h5v5H100V105M105 105h5v5H105V105M115 105h5v5H115V105M125 105h5v5H125V105M140 105h5v5H140V105M150 105h5v5H150V105M155 105h5v5H155V105M160 105h5v5H160V105M175 105h5v5H175V105M185 105h5v5H185V105M200 105h5v5H200V105M215 105h5v5H215V105M25 110h5v5H25V110M35 110h5v5H35V110M45 110h5v5H45V110M50 110h5v5H50V110M80 110h5v5H80V110M85 110h5v5H85V110M90 110h5v5H90V110M100 110h5v5H100V110M105 110h5v5H105V110M110 110h5v5H110V110M115 110h5v5H115V110M120 110h5v5H120V110M135 110h5v5H135V110M140 110h5v5H140V110M150 110h5v5H150V110M160 110h5v5H160V110M165 110h5v5H165V110M170 110h5v5H170V110M180 110h5v5H180V110M185 110h5v5H185V110M190 110h5v5H190V110M200 110h5v5H200V110M205 110h5v5H205V110M220 110h5v5H220V110M25 115h5v5H25V115M30 115h5v5H30V115M40 115h5v5H40V115M55 115h5v5H55V115M65 115h5v5H65V115M70 115h5v5H70V115M75 115h5v5H75V115M80 115h5v5H80V115M90 115h5v5H90V115M120 115h5v5H120V115M125 115h5v5H125V115M135 115h5v5H135V115M150 115h5v5H150V115M165 115h5v5H165V115M180 115h5v5H180V115M185 115h5v5H185V115M200 115h5v5H200V115M205 115h5v5H205V115M210 115h5v5H210V115M215 115h5v5H215V115M220 115h5v5H220V115M20 120h5v5H20V120M25 120h5v5H25V120M45 120h5v5H45V120M50 120h5v5H50V120M55 120h5v5H55V120M70 120h5v5H70V120M85 120h5v5H85V120M95 120h5v5H95V120M110 120h5v5H110V120M125 120h5v5H125V120M130 120h5v5H130V120M140 120h5v5H140V120M155 120h5v5H155V120M160 120h5v5H160V120M170 120h5v5H170V120M180 120h5v5H180V120M185 120h5v5H185V120M190 120h5v5H190V120M195 120h5v5H195V120M215 120h5v5H215V120M220 120h5v5H220V120M20 125h5v5H20V125M25 125h5v5H25V125M30 125h5v5H30V125M45 125h5v5H45V125M60 125h5v5H60V125M65 125h5v5H65V125M115 125h5v5H115V125M120 125h5v5H120V125M125 125h5v5H125V125M140 125h5v5H140V125M145 125h5v5H145V125M165 125h5v5H165V125M175 125h5v5H175V125M180 125h5v5H180V125M190 125h5v5H190V125M200 125h5v5H200V125M210 125h5v5H210V125M30 130h5v5H30V130M50 130h5v5H50V130M60 130h5v5H60V130M65 130h5v5H65V130M70 130h5v5H70V130M90 130h5v5H90V130M110 130h5v5H110V130M115 130h5v5H115V130M135 130h5v5H135V130M140 130h5v5H140V130M145 130h5v5H145V130M155 130h5v5H155V130M180 130h5v5H180V130M185 130h5v5H185V130M190 130h5v5H190V130M210 130h5v5H210V130M20 135h5v5H20V135M25 135h5v5H25V135M35 135h5v5H35V135M40 135h5v5H40V135M45 135h5v5H45V135M60 135h5v5H60V135M65 135h5v5H65V135M70 135h5v5H70V135M75 135h5v5H75V135M95 135h5v5H95V135M105 135h5v5H105V135M120 135h5v5H120V135M130 135h5v5H130V135M140 135h5v5H140V135M150 135h5v5H150V135M155 135h5v5H155V135M165 135h5v5H165V135M185 135h5v5H185V135M190 135h5v5H190V135M195 135h5v5H195V135M200 135h5v5H200V135M210 135h5v5H210V135M215 135h5v5H215V135M20 140h5v5H20V140M30 140h5v5H30V140M35 140h5v5H35V140M40 140h5v5H40V140M45 140h5v5H45V140M50 140h5v5H50V140M70 140h5v5H70V140M75 140h5v5H75V140M80 140h5v5H80V140M85 140h5v5H85V140M90 140h5v5H90V140M95 140h5v5H95V140M115 140h5v5H115V140M120 140h5v5H120V140M135 140h5v5H135V140M140 140h5v5H140V140M145 140h5v5H145V140M175 140h5v5H175V140M185 140h5v5H185V140M210 140h5v5H210V140M25 145h5v5H25V145M35 145h5v5H35V145M40 145h5v5H40V145M60 145h5v5H60V145M70 145h5v5H70V145M75 145h5v5H75V145M105 145h5v5H105V145M110 145h5v5H110V145M135 145h5v5H135V145M145 145h5v5H145V145M150 145h5v5H150V145M155 145h5v5H155V145M160 145h5v5H160V145M165 145h5v5H165V145M180 145h5v5H180V145M185 145h5v5H185V145M190 145h5v5H190V145M200 145h5v5H200V145M210 145h5v5H210V145M220 145h5v5H220V145M20 150h5v5H20V150M25 150h5v5H25V150M30 150h5v5H30V150M50 150h5v5H50V150M60 150h5v5H60V150M80 150h5v5H80V150M105 150h5v5H105V150M110 150h5v5H110V150M115 150h5v5H115V150M125 150h5v5H125V150M130 150h5v5H130V150M150 150h5v5H150V150M155 150h5v5H155V150M175 150h5v5H175V150M190 150h5v5H190V150M195 150h5v5H195V150M205 150h5v5H205V150M215 150h5v5H215V150M35 155h5v5H35V155M45 155h5v5H45V155M65 155h5v5H65V155M75 155h5v5H75V155M80 155h5v5H80V155M95 155h5v5H95V155M105 155h5v5H105V155M110 155h5v5H110V155M125 155h5v5H125V155M140 155h5v5H140V155M145 155h5v5H145V155M155 155h5v5H155V155M165 155h5v5H165V155M170 155h5v5H170V155M180 155h5v5H180V155M190 155h5v5H190V155M200 155h5v5H200V155M205 155h5v5H205V155M210 155h5v5H210V155M215 155h5v5H215V155M220 155h5v5H220V155M25 160h5v5H25V160M30 160h5v5H30V160M35 160h5v5H35V160M40 160h5v5H40V160M45 160h5v5H45V160M50 160h5v5H50V160M55 160h5v5H55V160M70 160h5v5H70V160M85 160h5v5H85V160M100 160h5v5H100V160M110 160h5v5H110V160M120 160h5v5H120V160M125 160h5v5H125V160M135 160h5v5H135V160M150 160h5v5H150V160M160 160h5v5H160V160M175 160h5v5H175V160M185 160h5v5H185V160M190 160h5v5H190V160M205 160h5v5H205V160M215 160h5v5H215V160M220 160h5v5H220V160M20 165h5v5H20V165M25 165h5v5H25V165M30 165h5v5H30V165M75 165h5v5H75V165M85 165h5v5H85V165M90 165h5v5H90V165M100 165h5v5H100V165M110 165h5v5H110V165M125 165h5v5H125V165M140 165h5v5H140V165M150 165h5v5H150V165M160 165h5v5H160V165M170 165h5v5H170V165M175 165h5v5H175V165M185 165h5v5H185V165M195 165h5v5H195V165M200 165h5v5H200V165M205 165h5v5H205V165M215 165h5v5H215V165M20 170h5v5H20V170M25 170h5v5H25V170M30 170h5v5H30V170M35 170h5v5H35V170M50 170h5v5H50V170M60 170h5v5H60V170M65 170h5v5H65V170M70 170h5v5H70V170M75 170h5v5H75V170M85 170h5v5H85V170M95 170h5v5H95V170M100 170h5v5H100V170M115 170h5v5H115V170M120 170h5v5H120V170M125 170h5v5H125V170M130 170h5v5H130V170M140 170h5v5H140V170M150 170h5v5H150V170M155 170h5v5H155V170M190 170h5v5H190V170M195 170h5v5H195V170M200 170h5v5H200V170M210 170h5v5H210V170M215 170h5v5H215V170M220 170h5v5H220V170M20 175h5v5H20V175M25 175h5v5H25V175M30 175h5v5H30V175M35 175h5v5H35V175M40 175h5v5H40V175M80 175h5v5H80V175M85 175h5v5H85V175M100 175h5v5H100V175M105 175h5v5H105V175M110 175h5v5H110V175M115 175h5v5H115V175M120 175h5v5H120V175M130 175h5v5H130V175M145 175h5v5H145V175M155 175h5v5H155V175M165 175h5v5H165V175M170 175h5v5H170V175M180 175h5v5H180V175M195 175h5v5H195V175M200 175h5v5H200V175M210 175h5v5H210V175M215 175h5v5H215V175M20 180h5v5H20V180M25 180h5v5H25V180M45 180h5v5H45V180M50 180h5v5H50V180M60 180h5v5H60V180M70 180h5v5H70V180M75 180h5v5H75V180M85 180h5v5H85V180M90 180h5v5H90V180M105 180h5v5H105V180M110 180h5v5H110V180M120 180h5v5H120V180M130 180h5v5H130V180M165 180h5v5H165V180M170 180h5v5H170V180M175 180h5v5H175V180M180 180h5v5H180V180M185 180h5v5H185V180M190 180h5v5H190V180M195 180h5v5H195V180M200 180h5v5H200V180M210 180h5v5H210V180M215 180h5v5H215V180M220 180h5v5H220V180M60 185h5v5H60V185M65 185h5v5H65V185M70 185h5v5H70V185M90 185h5v5H90V185M95 185h5v5H95V185M100 185h5v5H100V185M105 185h5v5H105V185M110 185h5v5H110V185M115 185h5v5H115V185M120 185h5v5H120V185M125 185h5v5H125V185M135 185h5v5H135V185M140 185h5v5H140V185M145 185h5v5H145V185M155 185h5v5H155V185M160 185h5v5H160V185M165 185h5v5H165V185M170 185h5v5H170V185M175 185h5v5H175V185M180 185h5v5H180V185M200 185h5v5H200V185M205 185h5v5H205V185M210 185h5v5H210V185M20 190h5v5H20V190M25 190h5v5H25V190M30 190h5v5H30V190M35 190h5v5H35V190M40 190h5v5H40V190M45 190h5v5H45V190M50 190h5v5H50V190M60 190h5v5H60V190M75 190h5v5H75V190M80 190h5v5H80V190M85 190h5v5H85V190M90 190h5v5H90V190M100 190h5v5H100V190M115 190h5v5H115V190M120 190h5v5H120V190M125 190h5v5H125V190M140 190h5v5H140V190M150 190h5v5H150V190M155 190h5v5H155V190M175 190h5v5H175V190M180 190h5v5H180V190M190 190h5v5H190V190M200 190h5v5H200V190M205 190h5v5H205V190M20 195h5v5H20V195M50 195h5v5H50V195M60 195h5v5H60V195M65 195h5v5H65V195M85 195h5v5H85V195M95 195h5v5H95V195M100 195h5v5H100V195M110 195h5v5H110V195M120 195h5v5H120V195M125 195h5v5H125V195M135 195h5v5H135V195M140 195h5v5H140V195M150 195h5v5H150V195M170 195h5v5H170V195M180 195h5v5H180V195M200 195h5v5H200V195M215 195h5v5H215V195M220 195h5v5H220V195M20 200h5v5H20V200M30 200h5v5H30V200M35 200h5v5H35V200M40 200h5v5H40V200M50 200h5v5H50V200M60 200h5v5H60V200M65 200h5v5H65V200M70 200h5v5H70V200M75 200h5v5H75V200M105 200h5v5H105V200M115 200h5v5H115V200M125 200h5v5H125V200M130 200h5v5H130V200M135 200h5v5H135V200M150 200h5v5H150V200M155 200h5v5H155V200M165 200h5v5H165V200M170 200h5v5H170V200M180 200h5v5H180V200M185 200h5v5H185V200M190 200h5v5H190V200M195 200h5v5H195V200M200 200h5v5H200V200M210 200h5v5H210V200M220 200h5v5H220V200M20 205h5v5H20V205M30 205h5v5H30V205M35 205h5v5H35V205M40 205h5v5H40V205M50 205h5v5H50V205M60 205h5v5H60V205M65 205h5v5H65V205M70 205h5v5H70V205M95 205h5v5H95V205M100 205h5v5H100V205M110 205h5v5H110V205M115 205h5v5H115V205M130 205h5v5H130V205M135 205h5v5H135V205M180 205h5v5H180V205M185 205h5v5H185V205M205 205h5v5H205V205M215 205h5v5H215V205M20 210h5v5H20V210M30 210h5v5H30V210M35 210h5v5H35V210M40 210h5v5H40V210M50 210h5v5H50V210M65 210h5v5H65V210M70 210h5v5H70V210M75 210h5v5H75V210M80 210h5v5H80V210M85 210h5v5H85V210M100 210h5v5H100V210M115 210h5v5H115V210M125 210h5v5H125V210M130 210h5v5H130V210M135 210h5v5H135V210M145 210h5v5H145V210M160 210h5v5H160V210M175 210h5v5H175V210M180 210h5v5H180V210M185 210h5v5H185V210M195 210h5v5H195V210M200 210h5v5H200V210M205 210h5v5H205V210M215 210h5v5H215V210M220 210h5v5H220V210M20 215h5v5H20V215M50 215h5v5H50V215M65 215h5v5H65V215M70 215h5v5H70V215M90 215h5v5H90V215M100 215h5v5H100V215M110 215h5v5H110V215M115 215h5v5H115V215M140 215h5v5H140V215M150 215h5v5H150V215M160 215h5v5H160V215M170 215h5v5H170V215M175 215h5v5H175V215M180 215h5v5H180V215M190 215h5v5H190V215M200 215h5v5H200V215M220 215h5v5H220V215M20 220h5v5H20V220M25 220h5v5H25V220M30 220h5v5H30V220M35 220h5v5H35V220M40 220h5v5H40V220M45 220h5v5H45V220M50 220h5v5H50V220M60 220h5v5H60V220M70 220h5v5H70V220M75 220h5v5H75V220M85 220h5v5H85V220M95 220h5v5H95V220M110 220h5v5H110V220M115 220h5v5H115V220M120 220h5v5H120V220M130 220h5v5H130V220M140 220h5v5H140V220M145 220h5v5H145V220M175 220h5v5H175V220M195 220h5v5H195V220M200 220h5v5H200V220M205 220h5v5H205V220M210 220h5v5H210V220"/></svg></div>
+<p>Key: <code>AEBA GBAF AYDQ QCIK BMGA 2DQP CAIR EEYU</code></p>
+<input type="hidden" name="secret" value="AEBAGBAFAYDQQCIKBMGA2DQPCAIREEYU">
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required>
+<button type="submit">Create account</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/invite_done.html b/crates/server/tests/snapshots/invite_done.html
new file mode 100644
index 0000000..dd57df1
--- /dev/null
+++ b/crates/server/tests/snapshots/invite_done.html
@@ -0,0 +1,24 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>You're all set · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>You're all set</h1>
+<p>Sign in from the Halo app with these details and your authenticator. The code you just entered is used up, so sign in with the next one it shows.</p>
+<section>
+<p>Server: <code>https://halo.example.com</code></p>
+<p>Username: <code>ada@home</code></p>
+<p><a class="button" href="halo://server?url=https%3A%2F%2Fhalo.example.com&amp;user=ada%40home">Open in Halo</a></p>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/user_delete.html b/crates/server/tests/snapshots/user_delete.html
new file mode 100644
index 0000000..9e4e52d
--- /dev/null
+++ b/crates/server/tests/snapshots/user_delete.html
@@ -0,0 +1,47 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Delete bob · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Delete bob</h1>
+<section>
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/delete">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<p>bob is signed out everywhere and can no longer sign in. This can't be undone.</p>
+
+<p>bob owns 1 vault. What should happen to it?</p>
+<label class="inline"><input type="radio" name="vaults" value="delete" required> Delete their vaults</label><br>
+<label class="inline"><input type="radio" name="vaults" value="keep" required> Keep them (unreachable until ownership can be transferred)</label><br>
+
+<button class="danger" type="submit">Delete bob</button>
+<a href="/admin/users">Cancel</a>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/user_delete_no_vaults.html b/crates/server/tests/snapshots/user_delete_no_vaults.html
new file mode 100644
index 0000000..32b370e
--- /dev/null
+++ b/crates/server/tests/snapshots/user_delete_no_vaults.html
@@ -0,0 +1,43 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Delete ada · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Delete ada</h1>
+<section>
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/delete">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<p>ada is signed out everywhere and can no longer sign in. This can't be undone.</p>
+
+<button class="danger" type="submit">Delete ada</button>
+<a href="/admin/users">Cancel</a>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users.html b/crates/server/tests/snapshots/users.html
new file mode 100644
index 0000000..5d302cc
--- /dev/null
+++ b/crates/server/tests/snapshots/users.html
@@ -0,0 +1,110 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td>ada</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td>bob&#34;&#60;script&#62;&#39;</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td>root <span class="badge">admin</span></td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_error.html b/crates/server/tests/snapshots/users_error.html
new file mode 100644
index 0000000..bbf22d4
--- /dev/null
+++ b/crates/server/tests/snapshots/users_error.html
@@ -0,0 +1,110 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+<div class="error" role="alert">The server must keep at least one admin.</div>
+
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td>ada</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td>bob&#34;&#60;script&#62;&#39;</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td>root <span class="badge">admin</span></td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="has space" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_invite_link.html b/crates/server/tests/snapshots/users_invite_link.html
new file mode 100644
index 0000000..2411dfa
--- /dev/null
+++ b/crates/server/tests/snapshots/users_invite_link.html
@@ -0,0 +1,118 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Users</h1>
+
+<section class="notice">
+<p><strong>Added ada.</strong> Send this link to ada. It works once and expires 2023-11-21 22:13 UTC.</p>
+<div class="copy">
+<input type="text" readonly value="https://halo.example.com/invite/invite-token" aria-label="Invite link">
+<button type="button" class="secondary" data-copy="https://halo.example.com/invite/invite-token">Copy</button>
+</div>
+</section>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td>ada</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td>bob&#34;&#60;script&#62;&#39;</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td>root <span class="badge">admin</span></td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/web_users.rs b/crates/server/tests/web_users.rs
new file mode 100644
index 0000000..f5c6e2f
--- /dev/null
+++ b/crates/server/tests/web_users.rs
@@ -0,0 +1,516 @@
+//! Web admin: the Users page and the public invite page, end to end
+//! against the in-process server.
+
+mod common;
+
+use common::browser::Browser;
+use common::{client, sign_in};
+use halo_server::admin;
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{Blob, CreateVaultRequest};
+use halo_server_auth::{totp_at, TotpSecret};
+use uuid::Uuid;
+
+const URL: &str = "public_url = \"https://halo.example.com\"";
+
+fn path_of(url: &str) -> String {
+    url.split_once("://")
+        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
+        .unwrap()
+}
+
+/// The invite URL shown in the page's link box.
+fn shown_link(body: &str) -> String {
+    let start = body.find("data-copy=\"").unwrap() + "data-copy=\"".len();
+    body[start..start + body[start..].find('"').unwrap()].to_string()
+}
+
+fn code_for(server: &TestServer, secret: &str) -> String {
+    let secret = TotpSecret::from_base32(secret).unwrap();
+    format!(
+        "{:06}",
+        totp_at(secret.as_bytes(), server.state.now() as u64)
+    )
+}
+
+async fn user_id(server: &TestServer, name: &str) -> Uuid {
+    admin::list_users(&server.state)
+        .await
+        .unwrap()
+        .into_iter()
+        .find(|s| s.user.username == name)
+        .unwrap()
+        .user
+        .id
+}
+
+async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(server);
+    browser.sign_in(server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    (root, browser, csrf)
+}
+
+async fn new_vault(server: &TestServer, access: &str) -> Uuid {
+    let id = Uuid::new_v4();
+    let resp = client()
+        .post(server.api("/vaults"))
+        .bearer_auth(access)
+        .json(&CreateVaultRequest {
+            id,
+            wrapped_vk: Blob(vec![1; 32]),
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 201);
+    id
+}
+
+/// Completes an invite in a fresh browser; returns the user.
+async fn accept_invite(server: &TestServer, link: &str, name: &str) -> TestUser {
+    let mut guest = Browser::new(server);
+    let page = guest.get(&path_of(link)).await;
+    page.assert_status(200)
+        .assert_contains(&format!("<h1>Welcome, {name}</h1>"));
+    let (csrf, secret) = (page.field("csrf"), page.field("secret"));
+    let code = code_for(server, &secret);
+    let page = guest
+        .submit(
+            &path_of(link),
+            &[
+                ("csrf", &csrf),
+                ("password", "password-7"),
+                ("confirm", "password-7"),
+                ("secret", &secret),
+                ("code", &code),
+            ],
+        )
+        .await;
+    page.assert_status(200)
+        .assert_contains("<h1>You're all set</h1>");
+    TestUser {
+        id: user_id(server, name).await,
+        username: name.into(),
+        password: "password-7".into(),
+        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
+    }
+}
+
+#[tokio::test]
+async fn adding_a_user_shows_an_invite_link_that_works_end_to_end() {
+    let server = TestServer::start_with_config(URL).await;
+    let (_, mut admin_browser, csrf) = signed_in_admin(&server).await;
+    let page = admin_browser
+        .post("/admin/users", &[("csrf", &csrf), ("username", " ada ")])
+        .await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/admin/users");
+    let page = admin_browser.get("/admin/users").await;
+    page.assert_status(200)
+        .assert_contains("<strong>Added ada.</strong>")
+        .assert_contains("<button type=\"button\" class=\"secondary\" data-copy=\"https://halo.example.com/invite/")
+        .assert_contains(halo_server::web::js_url());
+    assert!(!page.body.contains("hx-on"));
+    // Full page loads (no htmx), and risky actions ask first via admin.js.
+    assert!(!page.body.contains("hx-boost") && !page.body.contains("htmx"));
+    assert!(page.body.contains(
+        "data-confirm=\"Make ada an admin? Admins manage every user, device and vault.\""
+    ));
+    let script = admin_browser.get(halo_server::web::js_url()).await;
+    script
+        .assert_status(200)
+        .assert_contains("button[data-copy]")
+        .assert_contains("form[data-confirm]");
+    assert_eq!(
+        script.headers["content-type"],
+        "text/javascript; charset=utf-8"
+    );
+    assert!(!page.headers["content-security-policy"]
+        .to_str()
+        .unwrap()
+        .contains("unsafe-eval"));
+    let link = shown_link(&page.body);
+    assert!(link.starts_with("https://halo.example.com/invite/"));
+    assert!(page.body.contains("<td>Invite pending</td>"));
+    // Shown once: a refresh shows the table without the link and adds no one.
+    let page = admin_browser.get("/admin/users").await;
+    assert!(!page.body.contains("data-copy="));
+    assert_eq!(admin::list_users(&server.state).await.unwrap().len(), 2);
+
+    // The invited user's page: mismatched passwords and a wrong code keep
+    // the same key on offer.
+    let mut guest = Browser::new(&server);
+    let page = guest.get(&path_of(&link)).await;
+    page.assert_status(200)
+        .assert_contains("<h1>Welcome, ada</h1>")
+        .assert_contains("on https://halo.example.com.")
+        .assert_contains("<svg xmlns=");
+    let (csrf_g, secret) = (page.field("csrf"), page.field("secret"));
+    let code = code_for(&server, &secret);
+    let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
+    let form = |confirm: &str, code: &str| {
+        vec![
+            ("csrf", csrf_g.clone()),
+            ("password", "password-7".to_string()),
+            ("confirm", confirm.to_string()),
+            ("secret", secret.clone()),
+            ("code", code.to_string()),
+        ]
+    };
+    guest
+        .post_owned(&path_of(&link), &form("password-8", &code))
+        .await
+        .assert_status(400)
+        .assert_contains("The passwords don&#39;t match.");
+    let page = guest
+        .post_owned(&path_of(&link), &form("password-7", &wrong))
+        .await;
+    page.assert_status(400)
+        .assert_contains("That code is wrong");
+    assert_eq!(page.field("secret"), secret);
+    // CSRF applies here too.
+    let mut no_cookie = Browser::new(&server);
+    no_cookie
+        .post_owned(&path_of(&link), &form("password-7", &code))
+        .await
+        .assert_status(403);
+
+    let page = guest
+        .post_owned(&path_of(&link), &form("password-7", &code))
+        .await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/invite/done?user=ada");
+    let page = guest.get(page.location()).await;
+    page.assert_status(200)
+        .assert_contains("<h1>You're all set</h1>")
+        .assert_contains("sign in with the next one it shows")
+        .assert_contains("<code>https://halo.example.com</code>")
+        .assert_contains("<code>ada</code>")
+        .assert_contains("href=\"halo://server?url=https%3A%2F%2Fhalo.example.com&amp;user=ada\"");
+    // The link is used up.
+    guest
+        .get(&path_of(&link))
+        .await
+        .assert_status(404)
+        .assert_contains("This link is invalid, used or expired.");
+
+    // The new account signs in from the app, with the next code.
+    let ada = TestUser {
+        id: user_id(&server, "ada").await,
+        username: "ada".into(),
+        password: "password-7".into(),
+        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
+    };
+    sign_in(&server, &ada).await;
+    admin_browser
+        .get("/admin/users")
+        .await
+        .assert_contains("<td>Active</td>");
+}
+
+#[tokio::test]
+async fn bad_input_is_shown_on_the_page() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    browser
+        .submit(
+            "/admin/users",
+            &[("csrf", &csrf), ("username", "has space")],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("<div class=\"error\" role=\"alert\">Usernames are 1–64 letters")
+        .assert_contains("value=\"has space\"");
+    browser
+        .submit("/admin/users", &[("csrf", &csrf), ("username", "ROOT")])
+        .await
+        .assert_status(200)
+        .assert_contains("That username is taken.");
+    browser
+        .submit("/admin/users/not-a-uuid/disable", &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("No such user.");
+    let unknown = format!("/admin/users/{}/disable", Uuid::new_v4());
+    browser
+        .submit(&unknown, &[("csrf", &csrf)])
+        .await
+        .assert_status(200);
+}
+
+#[tokio::test]
+async fn user_actions_need_a_session_and_the_csrf_token() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let (ada, _) = admin::create_user(&server.state, "ada", false)
+        .await
+        .unwrap();
+    let path = format!("/admin/users/{}/make-admin", ada.id);
+    let paths = [
+        "/admin/users".to_string(),
+        path.clone(),
+        format!("/admin/users/{}/disable", ada.id),
+        format!("/admin/users/{}/invite", ada.id),
+        format!("/admin/users/{}/sign-out", ada.id),
+        format!("/admin/users/{}/delete", ada.id),
+    ];
+    for path in &paths {
+        browser
+            .post(path, &[("username", "x")])
+            .await
+            .assert_status(403);
+        browser
+            .post(path, &[("csrf", "wrong"), ("username", "x")])
+            .await
+            .assert_status(403);
+        let mut anonymous = Browser::new(&server);
+        let page = anonymous
+            .post(path, &[("csrf", &csrf), ("username", "x")])
+            .await;
+        page.assert_status(303);
+        assert_eq!(page.location(), "/admin/signin");
+    }
+    let users = admin::list_users(&server.state).await.unwrap();
+    assert_eq!(users.len(), 2, "nothing was added or deleted");
+    assert!(users.iter().all(|s| !s.user.disabled));
+    assert!(!users
+        .iter()
+        .any(|s| s.user.username == "ada" && s.user.is_admin));
+
+    browser
+        .submit(&path, &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("ada is now an admin.");
+}
+
+#[tokio::test]
+async fn admins_cannot_lock_themselves_out() {
+    let server = TestServer::start().await;
+    let (root, mut browser, csrf) = signed_in_admin(&server).await;
+    // A second admin, so the last-admin rule isn't what refuses these.
+    let ada = server.add_admin("ada", "password-2").await;
+    let page = browser.get("/admin/users").await;
+    for action in ["invite", "disable", "remove-admin", "delete"] {
+        assert!(
+            !page
+                .body
+                .contains(&format!("action=\"/admin/users/{}/{action}\"", root.id)),
+            "no {action} button on your own row"
+        );
+        assert!(
+            page.body
+                .contains(&format!("action=\"/admin/users/{}/{action}\"", ada.id))
+                || action == "delete",
+            "{action} offered for others"
+        );
+    }
+    assert!(page.body.contains("(you)"));
+    for action in ["invite", "disable", "remove-admin", "delete"] {
+        browser
+            .submit(
+                &format!("/admin/users/{}/{action}", root.id),
+                &[("csrf", &csrf), ("vaults", "keep")],
+            )
+            .await
+            .assert_status(200)
+            .assert_contains("You can&#39;t do that to your own account here; ask another admin.");
+    }
+    browser
+        .get(&format!("/admin/users/{}/delete", root.id))
+        .await
+        .assert_status(303);
+    let me = admin::list_users(&server.state)
+        .await
+        .unwrap()
+        .into_iter()
+        .find(|s| s.user.id == root.id)
+        .unwrap();
+    assert!(me.user.is_admin && !me.user.disabled && me.user.has_password);
+    // Signing yourself out of your devices is fine.
+    browser
+        .submit(
+            &format!("/admin/users/{}/sign-out", root.id),
+            &[("csrf", &csrf)],
+        )
+        .await
+        .assert_contains("Signed root out of 0 devices.");
+}
+
+#[tokio::test]
+async fn reissuing_the_last_enabled_admins_invite_is_refused() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    assert!(matches!(
+        admin::reissue_invite(&server.state, root.id).await,
+        Err(admin::AdminError::LastAdmin)
+    ));
+    // A disabled second admin doesn't count.
+    let ada = server.add_admin("ada", "password-2").await;
+    admin::set_disabled(&server.state, ada.id, true)
+        .await
+        .unwrap();
+    assert!(matches!(
+        admin::reissue_invite(&server.state, root.id).await,
+        Err(admin::AdminError::LastAdmin)
+    ));
+    admin::set_disabled(&server.state, ada.id, false)
+        .await
+        .unwrap();
+    admin::reissue_invite(&server.state, root.id).await.unwrap();
+    // ada, now the only admin with a password, can still re-issue others'.
+    let bob = server.add_user("bob", "password-3").await;
+    admin::reissue_invite(&server.state, bob.id).await.unwrap();
+}
+
+#[tokio::test]
+async fn disable_enable_sign_out_and_reissue() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+    let base = format!("/admin/users/{}", ada.id);
+
+    browser
+        .submit(&format!("{base}/disable"), &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("Disabled ada.")
+        .assert_contains("<td>Disabled</td>")
+        .assert_contains(&format!("action=\"{base}/enable\""));
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 401, "a disabled user's token stops working");
+    browser
+        .submit(&format!("{base}/enable"), &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("Enabled ada.");
+
+    browser
+        .submit(&format!("{base}/sign-out"), &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("Signed ada out of 1 device.");
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 401);
+
+    let page = browser
+        .submit(&format!("{base}/invite"), &[("csrf", &csrf)])
+        .await;
+    page.assert_status(200)
+        .assert_contains("<strong>New invite for ada.</strong>")
+        .assert_contains("<td>Invite pending</td>");
+    let renewed = accept_invite(&server, &shown_link(&page.body), "ada").await;
+    sign_in(&server, &renewed).await;
+}
+
+#[tokio::test]
+async fn deleting_a_user_asks_about_their_vaults() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let ada = server.add_user("ada", "password-2").await;
+    let bob = server.add_user("bob", "password-3").await;
+    let cy = server.add_user("cy", "password-4").await;
+    let ada_vault = new_vault(&server, &sign_in(&server, &ada).await.access).await;
+    let bob_vault = new_vault(&server, &sign_in(&server, &bob).await.access).await;
+    let live = || async {
+        admin::list_vaults(&server.state)
+            .await
+            .unwrap()
+            .into_iter()
+            .map(|v| v.id)
+            .collect::<Vec<_>>()
+    };
+
+    let page = browser
+        .get(&format!("/admin/users/{}/delete", ada.id))
+        .await;
+    page.assert_status(200)
+        .assert_contains("<h1>Delete ada</h1>")
+        .assert_contains("ada owns 1 vault.")
+        .assert_contains("value=\"delete\"")
+        .assert_contains("value=\"keep\"");
+    // No choice: asked again, nothing deleted.
+    browser
+        .submit(
+            &format!("/admin/users/{}/delete", ada.id),
+            &[("csrf", &csrf)],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("Choose what happens to their vaults.");
+    browser
+        .submit(
+            &format!("/admin/users/{}/delete", ada.id),
+            &[("csrf", &csrf), ("vaults", "delete")],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("Deleted ada.");
+    assert!(!live().await.contains(&ada_vault));
+
+    browser
+        .submit(
+            &format!("/admin/users/{}/delete", bob.id),
+            &[("csrf", &csrf), ("vaults", "keep")],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("Deleted bob.");
+    assert!(live().await.contains(&bob_vault));
+
+    // A user without vaults isn't asked.
+    let page = browser.get(&format!("/admin/users/{}/delete", cy.id)).await;
+    assert!(!page.body.contains("value=\"keep\""));
+    browser
+        .submit(
+            &format!("/admin/users/{}/delete", cy.id),
+            &[("csrf", &csrf)],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("Deleted cy.");
+    let names: Vec<String> = admin::list_users(&server.state)
+        .await
+        .unwrap()
+        .into_iter()
+        .map(|s| s.user.username)
+        .collect();
+    assert_eq!(names, ["root"]);
+}
+
+#[tokio::test]
+async fn bad_invite_links_are_refused_and_throttled() {
+    let server = TestServer::start().await;
+    let mut guest = Browser::new(&server);
+    for _ in 0..4 {
+        guest
+            .get("/invite/not-a-real-token")
+            .await
+            .assert_status(404)
+            .assert_contains("This link is invalid, used or expired.");
+    }
+    guest
+        .get("/invite/not-a-real-token")
+        .await
+        .assert_status(429);
+    // The JSON API's invite lookup is a different route.
+    let resp = client()
+        .get(server.api("/invite/not-a-real-token"))
+        .send()
+        .await
+        .unwrap();
+    assert_ne!(resp.headers()["content-type"], "text/html; charset=utf-8");
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server/src/admin.rs crates/server/src/web/flash.rs crates/server/src/web/format.rs crates/server/src/web/invite.rs crates/server/src/web/mod.rs crates/server/src/web/session.rs crates/server/src/web/setup.rs crates/server/src/web/snapshots.rs crates/server/src/web/users.rs crates/server/static/admin.js crates/server/templates/admin.html crates/server/templates/invite.html crates/server/templates/invite_done.html crates/server/templates/link_box.html crates/server/templates/user_delete.html crates/server/templates/users.html crates/server/tests/common/browser.rs crates/server/tests/snapshots/invite.html crates/server/tests/snapshots/invite_done.html crates/server/tests/snapshots/user_delete.html crates/server/tests/snapshots/user_delete_no_vaults.html crates/server/tests/snapshots/users.html crates/server/tests/snapshots/users_error.html crates/server/tests/snapshots/users_invite_link.html crates/server/tests/web_users.rs
git commit -m "$(cat <<'MSG'
feat(server): add the Users page and the invite page

/admin/users lists users with their status and counts and lets an admin
add a user, re-issue an invite, disable or enable, make or remove admin,
sign out all devices and delete (asking whether to delete or keep the
user's vaults). Admins can't re-issue, disable, demote or delete
themselves here, and re-issuing the last enabled admin's invite is
refused. Every action follows post/redirect/get: it stores a one-time
flash for the admin session (in memory, since invite links embed a token)
and redirects, so a refresh never repeats it and a new invite link is
shown once. A small static admin.js (no inline script or eval) drives the
copy button and asks before risky actions. The public /invite/{token}
page lets the invited user choose a password, scan a TOTP QR code and
confirm a code, then redirects to a done page with the server URL,
username, a halo://server link and a note that the first sign-in needs
the next code.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 3: Devices, Vaults and Server settings pages

**Files:**
- Create: `crates/server/src/web/devices.rs`
- Modify: `crates/server/src/web/format.rs`
- Modify: `crates/server/src/web/mod.rs`
- Create: `crates/server/src/web/settings.rs`
- Modify: `crates/server/src/web/snapshots.rs`
- Create: `crates/server/src/web/vaults.rs`
- Create: `crates/server/templates/devices.html`
- Create: `crates/server/templates/settings.html`
- Create: `crates/server/templates/vaults.html`
- Create: `crates/server/tests/snapshots/devices.html`
- Create: `crates/server/tests/snapshots/devices_empty.html`
- Create: `crates/server/tests/snapshots/settings.html`
- Create: `crates/server/tests/snapshots/settings_error.html`
- Create: `crates/server/tests/snapshots/vaults.html`
- Create: `crates/server/tests/snapshots/vaults_empty.html`
- Create: `crates/server/tests/web_pages.rs`

**Interfaces:**
- Consumes: web::{Nav, render, error_status, error_text, service_error_page}; halo_server::admin::{list_devices, revoke_device, list_vaults, delete_vault, get_settings, set_settings, backup_now, last_backup, DeviceSummary}; store::{VaultStats, ServerSettings}; backup::BackupInfo. Produces (every POST redirects with a flash): routes GET /admin/devices, POST /admin/devices/{id}/revoke, GET /admin/vaults, POST /admin/vaults/{id}/delete (field `confirm` = short id, case-insensitive), GET /admin/settings, POST /admin/settings/sessions (fields access_ttl_minutes, idle_limit_days (empty = never), passphrase_every_days (empty = off)), POST /admin/settings/backup. Crate-private web::format::{when_opt, size, short_id}. Settings errors carry the typed values in the flash and the form comes back filled in. Revoke asks first (data-confirm). Templates devices.html, vaults.html, settings.html. error_text now shows InvalidSetting messages without the 'invalid setting:' prefix.

**Tests:** Integration tests (tests/web_pages.rs) prove: the Devices page lists a signed-in device's user, name, platform, IP and time, revoke needs the CSRF token, revokes the device (its token stops working) and shows it as revoked, and an unknown device is 404; a vault is deleted only when its short id is typed (wrong text is a flashed error and keeps it; upper case accepted; CSRF enforced; the notice shows once; second delete reports no such vault); session settings show the defaults, reject out-of-range and non-numeric values with the spec's ranges (flashed error, typed values refilled, nothing saved), need CSRF, save valid values and the next token issued uses the new re-check interval and passphrase setting; Back up now needs CSRF, writes a backup into the data folder and the page shows it; a disabled admin's session ends at once and a demoted admin can't sign in. Snapshot tests cover the Devices page (with a revoked device, and empty), the Vaults page (with an error and an owner-less vault, and empty) and Settings (with a backup, and with an error and no backup); a unit test covers time, size and short-id formatting. Also: a device signed in with a hostile name and platform (`<script>`, quotes, `<img>`) renders escaped in cells and the data-confirm attribute; every signed-in GET route (/admin, users, a user's delete page, devices, vaults, settings) redirects to sign-in without a session, while sign-in, setup done and invite done stay public.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/web/devices.rs b/crates/server/src/web/devices.rs
new file mode 100644
index 0000000..072422b
--- /dev/null
+++ b/crates/server/src/web/devices.rs
@@ -0,0 +1,89 @@
+//! Devices: every device that has signed in, and revoking one.
+
+use askama::Template;
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use uuid::Uuid;
+
+use super::flash::Flash;
+use super::format::when;
+use super::session::{AdminAuth, AdminPost, NoFields};
+use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
+use crate::admin::{self, AdminError, DeviceSummary};
+use crate::AppState;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct DeviceRow {
+    pub id: Uuid,
+    pub username: String,
+    pub name: String,
+    pub platform: String,
+    pub created: String,
+    pub last_seen: String,
+    pub last_ip: String,
+    pub revoked: Option<String>,
+}
+
+impl DeviceRow {
+    fn new(summary: &DeviceSummary) -> DeviceRow {
+        let device = &summary.device;
+        DeviceRow {
+            id: device.id,
+            username: summary.username.clone(),
+            name: device.name.clone(),
+            platform: device.platform.clone(),
+            created: when(device.created_at),
+            last_seen: when(device.last_seen_at),
+            last_ip: device.last_ip.clone().unwrap_or_else(|| "–".into()),
+            revoked: device.revoked_at.map(when),
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "devices.html")]
+pub(crate) struct DevicesPage {
+    pub nav: Nav,
+    pub rows: Vec<DeviceRow>,
+}
+
+/// `GET /admin/devices`, with the session's flash.
+pub async fn list(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "devices");
+    match admin::list_devices(&state).await {
+        Ok(devices) => render(
+            StatusCode::OK,
+            &DevicesPage {
+                nav,
+                rows: devices.iter().map(DeviceRow::new).collect(),
+            },
+        ),
+        Err(err) => service_error_page(&err),
+    }
+}
+
+/// `POST /admin/devices/{id}/revoke`: signs the device out at once, then
+/// back to the Devices page.
+pub async fn revoke(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    let result = async {
+        let id = Uuid::parse_str(&id).map_err(|_| AdminError::NoSuchDevice)?;
+        admin::revoke_device(&state, id).await
+    }
+    .await;
+    let flash = match result {
+        Ok(()) => Flash::notice("Device revoked."),
+        Err(err) => Flash::error(error_text(&err)),
+    };
+    redirect_with(&state, &flashes, &auth, "/admin/devices", flash)
+}
diff --git a/crates/server/src/web/format.rs b/crates/server/src/web/format.rs
index a2520b8..9e860e2 100644
--- a/crates/server/src/web/format.rs
+++ b/crates/server/src/web/format.rs
@@ -1,6 +1,7 @@
-//! How the pages show times.
+//! How the pages show times, sizes and ids.
 
 use chrono::DateTime;
+use uuid::Uuid;
 
 /// `2023-11-14 22:13 UTC`; times are shown in UTC.
 pub fn when(unix_secs: i64) -> String {
@@ -9,12 +10,44 @@ pub fn when(unix_secs: i64) -> String {
         .unwrap_or_else(|| unix_secs.to_string())
 }
 
+/// [`when`], or `never` / a dash for `None`.
+pub fn when_opt(unix_secs: Option<i64>, none: &str) -> String {
+    unix_secs.map_or_else(|| none.to_string(), when)
+}
+
+/// `512 B`, `1.5 KiB`, `12.0 MiB`, …
+pub fn size(bytes: u64) -> String {
+    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
+    if bytes < 1024 {
+        return format!("{bytes} B");
+    }
+    let mut value = bytes as f64 / 1024.0;
+    let mut unit = 0;
+    while value >= 1024.0 && unit + 1 < UNITS.len() {
+        value /= 1024.0;
+        unit += 1;
+    }
+    format!("{value:.1} {}", UNITS[unit])
+}
+
+/// A vault's short id: the first 8 hex digits of its UUID.
+pub fn short_id(id: Uuid) -> String {
+    id.simple().to_string()[..8].to_string()
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
 
     #[test]
-    fn times_are_utc() {
+    fn formats() {
         assert_eq!(when(1_700_000_000), "2023-11-14 22:13 UTC");
+        assert_eq!(when_opt(None, "never"), "never");
+        assert_eq!(size(0), "0 B");
+        assert_eq!(size(1023), "1023 B");
+        assert_eq!(size(1536), "1.5 KiB");
+        assert_eq!(size(16 * 1024 * 1024), "16.0 MiB");
+        let id = Uuid::parse_str("0123abcd-0000-4000-8000-000000000000").unwrap();
+        assert_eq!(short_id(id), "0123abcd");
     }
 }
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index 62694e5..536fd7c 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -11,15 +11,18 @@
 //! Signed-in actions follow post/redirect/get: the POST stores a one-time
 //! flash for the session ([`Flashes`]) and redirects, so a refresh never repeats it.
 
+mod devices;
 mod flash;
 mod format;
 mod invite;
 mod qr;
 pub mod session;
+mod settings;
 mod setup;
 #[cfg(test)]
 mod snapshots;
 mod users;
+mod vaults;
 
 use std::sync::LazyLock;
 
@@ -103,6 +106,13 @@ pub fn router() -> Router<AppState> {
             get(users::confirm_delete).post(users::delete),
         )
         .route("/invite/done", get(invite::done))
+        .route("/admin/devices", get(devices::list))
+        .route("/admin/devices/{id}/revoke", post(devices::revoke))
+        .route("/admin/vaults", get(vaults::list))
+        .route("/admin/vaults/{id}/delete", post(vaults::delete))
+        .route("/admin/settings", get(settings::page))
+        .route("/admin/settings/sessions", post(settings::save_sessions))
+        .route("/admin/settings/backup", post(settings::backup_now))
         .route("/invite/{token}", get(invite::page).post(invite::complete))
         .route("/admin/static/{file}", get(static_file))
         .route("/admin/{*rest}", get(not_found).post(not_found))
@@ -289,6 +299,7 @@ pub(crate) fn error_text(err: &AdminError) -> String {
         return "Something went wrong on the server; see its log.".to_string();
     }
     match err {
+        AdminError::Store(StoreError::InvalidSetting(text)) => sentence(text),
         AdminError::Store(inner) => sentence(&inner.to_string()),
         other => sentence(&other.to_string()),
     }
diff --git a/crates/server/src/web/settings.rs b/crates/server/src/web/settings.rs
new file mode 100644
index 0000000..c408597
--- /dev/null
+++ b/crates/server/src/web/settings.rs
@@ -0,0 +1,203 @@
+//! Server settings: Sessions (re-check interval, idle limit, passphrase
+//! interval) and Backups (the last one, and "Back up now").
+
+use askama::Template;
+use axum::extract::State;
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use serde::Deserialize;
+
+use super::flash::Flash;
+use super::format::{size, when};
+use super::session::{AdminAuth, AdminPost, NoFields};
+use super::{error_text, redirect_with, render, Flashes, Nav};
+use crate::admin;
+use crate::backup::BackupInfo;
+use crate::store::ServerSettings;
+use crate::AppState;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct BackupView {
+    pub name: String,
+    pub size: String,
+    pub when: String,
+}
+
+impl BackupView {
+    fn new(info: &BackupInfo) -> BackupView {
+        BackupView {
+            name: info
+                .path
+                .file_name()
+                .map(|n| n.to_string_lossy().into_owned())
+                .unwrap_or_default(),
+            size: size(info.size),
+            when: when(info.created_at),
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "settings.html")]
+pub(crate) struct SettingsPage {
+    pub nav: Nav,
+    pub access_ttl_minutes: String,
+    /// Empty for never.
+    pub idle_limit_days: String,
+    /// Empty for off.
+    pub passphrase_every_days: String,
+    pub backup: Option<BackupView>,
+    /// `03`.
+    pub backup_hour: String,
+    pub backup_keep: u32,
+}
+
+/// The form's fields as typed.
+#[derive(Debug, Clone, Default, Deserialize)]
+pub struct SessionsForm {
+    #[serde(default)]
+    access_ttl_minutes: String,
+    #[serde(default)]
+    idle_limit_days: String,
+    #[serde(default)]
+    passphrase_every_days: String,
+}
+
+impl SessionsForm {
+    fn from_settings(settings: &ServerSettings) -> SessionsForm {
+        let days = |d: Option<u32>| d.map(|d| d.to_string()).unwrap_or_default();
+        SessionsForm {
+            access_ttl_minutes: (settings.access_ttl_secs / 60).to_string(),
+            idle_limit_days: days(settings.idle_limit_days),
+            passphrase_every_days: days(settings.passphrase_every_days),
+        }
+    }
+
+    /// The typed values a rejected form left in the flash, if any.
+    fn from_flash(flash: &Flash) -> Option<SessionsForm> {
+        let ttl = flash.field("access_ttl_minutes")?;
+        Some(SessionsForm {
+            access_ttl_minutes: ttl.to_string(),
+            idle_limit_days: flash
+                .field("idle_limit_days")
+                .unwrap_or_default()
+                .to_string(),
+            passphrase_every_days: flash
+                .field("passphrase_every_days")
+                .unwrap_or_default()
+                .to_string(),
+        })
+    }
+
+    /// The fields as name/value pairs, for a flash.
+    fn into_fields(self) -> Vec<(String, String)> {
+        vec![
+            ("access_ttl_minutes".into(), self.access_ttl_minutes),
+            ("idle_limit_days".into(), self.idle_limit_days),
+            ("passphrase_every_days".into(), self.passphrase_every_days),
+        ]
+    }
+
+    /// Parses the fields; ranges are checked by `ServerSettings::validate`.
+    fn parse(&self) -> Result<ServerSettings, String> {
+        let minutes: i64 =
+            self.access_ttl_minutes.trim().parse().map_err(|_| {
+                "The re-check interval must be a whole number of minutes.".to_string()
+            })?;
+        let days = |text: &str, what: &str| -> Result<Option<u32>, String> {
+            let text = text.trim();
+            if text.is_empty() {
+                return Ok(None);
+            }
+            text.parse()
+                .map(Some)
+                .map_err(|_| format!("The {what} must be a whole number of days, or empty."))
+        };
+        Ok(ServerSettings {
+            access_ttl_secs: minutes.saturating_mul(60),
+            idle_limit_days: days(&self.idle_limit_days, "idle limit")?,
+            passphrase_every_days: days(&self.passphrase_every_days, "passphrase interval")?,
+        })
+    }
+}
+
+const SETTINGS: &str = "/admin/settings";
+
+/// `GET /admin/settings`, with the session's flash (and the typed values of
+/// a rejected Sessions form).
+pub async fn page(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (mut nav, flash) = Nav::with_flash(&state, &flashes, &auth, "settings");
+    let form = match SessionsForm::from_flash(&flash) {
+        Some(form) => form,
+        None => match admin::get_settings(&state).await {
+            Ok(settings) => SessionsForm::from_settings(&settings),
+            Err(err) => return super::service_error_page(&err),
+        },
+    };
+    let backup = match admin::last_backup(&state).await {
+        Ok(backup) => backup.as_ref().map(BackupView::new),
+        Err(err) => {
+            nav.error.get_or_insert_with(|| error_text(&err));
+            None
+        }
+    };
+    let config = state.config();
+    render(
+        StatusCode::OK,
+        &SettingsPage {
+            nav,
+            access_ttl_minutes: form.access_ttl_minutes,
+            idle_limit_days: form.idle_limit_days,
+            passphrase_every_days: form.passphrase_every_days,
+            backup,
+            backup_hour: format!("{:02}", config.backup_hour),
+            backup_keep: config.backup_keep,
+        },
+    )
+}
+
+/// `POST /admin/settings/sessions`: validates and saves (new values apply
+/// to the next token issued), then back to the settings page; a rejected
+/// form comes back filled in as typed.
+pub async fn save_sessions(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, form }: AdminPost<SessionsForm>,
+) -> Response {
+    let saved = match form.parse() {
+        Ok(settings) => admin::set_settings(&state, settings)
+            .await
+            .map_err(|err| error_text(&err)),
+        Err(error) => Err(error),
+    };
+    let flash = match saved {
+        Ok(()) => {
+            tracing::info!(admin = %auth.user.username, "session settings changed");
+            Flash::notice("Saved.")
+        }
+        Err(error) => Flash {
+            error: Some(error),
+            form: form.into_fields(),
+            ..Flash::default()
+        },
+    };
+    redirect_with(&state, &flashes, &auth, SETTINGS, flash)
+}
+
+/// `POST /admin/settings/backup`: "Back up now", then back to the settings page.
+pub async fn backup_now(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    let flash = match admin::backup_now(&state).await {
+        Ok(info) => Flash::notice(format!("Backed up {}.", size(info.size))),
+        Err(err) => Flash::error(error_text(&err)),
+    };
+    redirect_with(&state, &flashes, &auth, SETTINGS, flash)
+}
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index 06ca67d..4e0f4d6 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -13,9 +13,12 @@ use halo_server_auth::TotpSecret;
 use super::qr::TotpView;
 use uuid::Uuid;
 
+use super::devices::{DeviceRow, DevicesPage};
 use super::invite::{InviteDonePage, InvitePage};
+use super::settings::{BackupView, SettingsPage};
 use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
 use super::users::{DeletePage, LinkView, UserRow, UsersPage};
+use super::vaults::{VaultRow, VaultsPage};
 use super::{MessagePage, Nav};
 
 /// Set to `1` to rewrite the golden files instead of comparing.
@@ -297,3 +300,105 @@ fn hostile_names_are_escaped_in_text_and_attributes() {
     assert!(html.contains("data-confirm=\"Make bob&#34;&#60;script&#62;&#39; an admin?"));
     assert!(html.contains("value=\"x&#34; onfocus=&#34;alert(1)\""));
 }
+
+#[test]
+fn devices() {
+    let rows = vec![
+        DeviceRow {
+            id: id(4),
+            username: "ada".into(),
+            name: "Ada's MacBook".into(),
+            platform: "macOS".into(),
+            created: "2023-11-14 22:13 UTC".into(),
+            last_seen: "2023-11-15 09:30 UTC".into(),
+            last_ip: "198.51.100.7".into(),
+            revoked: None,
+        },
+        DeviceRow {
+            id: id(5),
+            username: "bob".into(),
+            name: "iPhone".into(),
+            platform: "iOS".into(),
+            created: "2023-11-14 22:20 UTC".into(),
+            last_seen: "2023-11-14 22:20 UTC".into(),
+            last_ip: "–".into(),
+            revoked: Some("2023-11-15 10:00 UTC".into()),
+        },
+    ];
+    let mut done = nav("devices");
+    done.notice = Some("Device revoked.".into());
+    assert_snapshot("devices", &DevicesPage { nav: done, rows });
+    assert_snapshot(
+        "devices_empty",
+        &DevicesPage {
+            nav: nav("devices"),
+            rows: Vec::new(),
+        },
+    );
+}
+
+#[test]
+fn vaults() {
+    let rows = vec![
+        VaultRow {
+            id: id(6),
+            owner: Some("ada".into()),
+            short_id: "00000006".into(),
+            records: 42,
+            size: "18.3 KiB".into(),
+            last_change: "2023-11-15 09:30 UTC".into(),
+        },
+        VaultRow {
+            id: id(7),
+            owner: None,
+            short_id: "00000007".into(),
+            records: 0,
+            size: "0 B".into(),
+            last_change: "never".into(),
+        },
+    ];
+    let mut error = nav("vaults");
+    error.error = Some("Type the vault's id, 00000006, to delete it.".into());
+    assert_snapshot("vaults", &VaultsPage { nav: error, rows });
+    assert_snapshot(
+        "vaults_empty",
+        &VaultsPage {
+            nav: nav("vaults"),
+            rows: Vec::new(),
+        },
+    );
+}
+
+#[test]
+fn settings() {
+    assert_snapshot(
+        "settings",
+        &SettingsPage {
+            nav: nav("settings"),
+            access_ttl_minutes: "60".into(),
+            idle_limit_days: "30".into(),
+            passphrase_every_days: String::new(),
+            backup: Some(BackupView {
+                name: "halo-20231115-030000.db".into(),
+                size: "96.0 KiB".into(),
+                when: "2023-11-15 03:00 UTC".into(),
+            }),
+            backup_hour: "03".into(),
+            backup_keep: 7,
+        },
+    );
+    let mut error = nav("settings");
+    error.error = Some("The re-check interval must be between 5 minutes and 24 hours.".into());
+    assert_snapshot(
+        "settings_error",
+        &SettingsPage {
+            nav: error,
+            access_ttl_minutes: "4".into(),
+            idle_limit_days: String::new(),
+            passphrase_every_days: "14".into(),
+            backup: None,
+            backup_hour: "03".into(),
+            backup_keep: 7,
+        },
+    );
+}
diff --git a/crates/server/src/web/vaults.rs b/crates/server/src/web/vaults.rs
new file mode 100644
index 0000000..00fbc20
--- /dev/null
+++ b/crates/server/src/web/vaults.rs
@@ -0,0 +1,98 @@
+//! Vaults: owner, short id, record count, size and last change; deleting one
+//! takes typing its short id.
+
+use askama::Template;
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use serde::Deserialize;
+use uuid::Uuid;
+
+use super::flash::Flash;
+use super::format::{short_id, size, when_opt};
+use super::session::{AdminAuth, AdminPost};
+use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
+use crate::admin::{self, AdminError};
+use crate::store::VaultStats;
+use crate::AppState;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct VaultRow {
+    pub id: Uuid,
+    pub owner: Option<String>,
+    pub short_id: String,
+    pub records: u64,
+    pub size: String,
+    pub last_change: String,
+}
+
+impl VaultRow {
+    fn new(stats: &VaultStats) -> VaultRow {
+        VaultRow {
+            id: stats.id,
+            owner: stats.owner_username.clone(),
+            short_id: short_id(stats.id),
+            records: stats.record_count,
+            size: size(stats.size_bytes),
+            last_change: when_opt(stats.last_change, "never"),
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "vaults.html")]
+pub(crate) struct VaultsPage {
+    pub nav: Nav,
+    pub rows: Vec<VaultRow>,
+}
+
+/// `GET /admin/vaults`, with the session's flash.
+pub async fn list(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "vaults");
+    match admin::list_vaults(&state).await {
+        Ok(vaults) => render(
+            StatusCode::OK,
+            &VaultsPage {
+                nav,
+                rows: vaults.iter().map(VaultRow::new).collect(),
+            },
+        ),
+        Err(err) => service_error_page(&err),
+    }
+}
+
+#[derive(Deserialize)]
+pub struct DeleteVault {
+    #[serde(default)]
+    confirm: String,
+}
+
+/// `POST /admin/vaults/{id}/delete`: `confirm` must be the short id; then
+/// back to the Vaults page.
+pub async fn delete(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    AdminPost { auth, form }: AdminPost<DeleteVault>,
+) -> Response {
+    let flash = match Uuid::parse_str(&id) {
+        Err(_) => Flash::error(error_text(&AdminError::NoSuchVault)),
+        Ok(id) => {
+            let short = short_id(id);
+            if form.confirm.trim().to_ascii_lowercase() != short {
+                Flash::error(format!("Type the vault's id, {short}, to delete it."))
+            } else {
+                match admin::delete_vault(&state, id).await {
+                    Ok(()) => Flash::notice(format!("Deleted vault {short}.")),
+                    Err(err) => Flash::error(error_text(&err)),
+                }
+            }
+        }
+    };
+    redirect_with(&state, &flashes, &auth, "/admin/vaults", flash)
+}
diff --git a/crates/server/templates/devices.html b/crates/server/templates/devices.html
new file mode 100644
index 0000000..871402c
--- /dev/null
+++ b/crates/server/templates/devices.html
@@ -0,0 +1,33 @@
+{% extends "admin.html" %}
+{% block title %}Devices{% endblock %}
+{% block content %}
+<h1>Devices</h1>
+<section>
+{% if rows.is_empty() %}
+<p class="muted">No device has signed in yet.</p>
+{% else %}
+<table>
+<thead><tr><th>User</th><th>Name</th><th>Platform</th><th>Created</th><th>Last seen</th><th>Last IP</th><th>Actions</th></tr></thead>
+<tbody>
+{% for row in rows %}
+<tr id="device-{{ row.id }}">
+<td>{{ row.username }}</td>
+<td>{{ row.name }}</td>
+<td>{{ row.platform }}</td>
+<td>{{ row.created }}</td>
+<td>{{ row.last_seen }}</td>
+<td>{{ row.last_ip }}</td>
+<td class="actions">
+{% if let Some(revoked) = row.revoked %}
+<span class="muted">Revoked {{ revoked }}</span>
+{% else %}
+<form method="post" action="/admin/devices/{{ row.id }}/revoke" data-confirm="Sign out {{ row.username }}&#39;s {{ row.name }}?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small danger" type="submit">Revoke</button></form>
+{% endif %}
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/templates/settings.html b/crates/server/templates/settings.html
new file mode 100644
index 0000000..d318657
--- /dev/null
+++ b/crates/server/templates/settings.html
@@ -0,0 +1,34 @@
+{% extends "admin.html" %}
+{% block title %}Server settings{% endblock %}
+{% block content %}
+<h1>Server settings</h1>
+<section>
+<h2>Sessions</h2>
+<form method="post" action="/admin/settings/sessions">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<label for="access_ttl_minutes">Re-check interval (minutes)</label>
+<input class="short" id="access_ttl_minutes" name="access_ttl_minutes" type="number" min="5" max="1440" value="{{ access_ttl_minutes }}" required>
+<p class="muted">How often devices check that they are still allowed in: 5 minutes to 24 hours. Default 60.</p>
+<label for="idle_limit_days">Sign out devices idle for (days)</label>
+<input class="short" id="idle_limit_days" name="idle_limit_days" type="number" min="1" max="3650" value="{{ idle_limit_days }}">
+<p class="muted">Leave empty for never. Default 30.</p>
+<label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
+<input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="{{ passphrase_every_days }}">
+<p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<button type="submit">Save</button>
+</form>
+</section>
+<section>
+<h2>Backups</h2>
+{% if let Some(backup) = backup %}
+<p>Last backup: <code>{{ backup.name }}</code>, {{ backup.size }}, {{ backup.when }}.</p>
+{% else %}
+<p>No backup yet.</p>
+{% endif %}
+<p class="muted">A backup is written to <code>backups/</code> in the data folder every night at {{ backup_hour }}:00 server time; the newest {{ backup_keep }} are kept.</p>
+<form method="post" action="/admin/settings/backup">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button type="submit">Back up now</button>
+</form>
+</section>
+{% endblock %}
diff --git a/crates/server/templates/vaults.html b/crates/server/templates/vaults.html
new file mode 100644
index 0000000..33cd86d
--- /dev/null
+++ b/crates/server/templates/vaults.html
@@ -0,0 +1,33 @@
+{% extends "admin.html" %}
+{% block title %}Vaults{% endblock %}
+{% block content %}
+<h1>Vaults</h1>
+<p class="muted">Vault names are encrypted on the devices; the server only knows ids.</p>
+<section>
+{% if rows.is_empty() %}
+<p class="muted">No vaults yet.</p>
+{% else %}
+<table>
+<thead><tr><th>Owner</th><th>Id</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
+<tbody>
+{% for row in rows %}
+<tr id="vault-{{ row.id }}">
+<td>{% if let Some(owner) = row.owner %}{{ owner }}{% else %}<span class="muted">deleted user</span>{% endif %}</td>
+<td><code>{{ row.short_id }}</code></td>
+<td>{{ row.records }}</td>
+<td>{{ row.size }}</td>
+<td>{{ row.last_change }}</td>
+<td class="actions">
+<form method="post" action="/admin/vaults/{{ row.id }}/delete">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<input class="short" type="text" name="confirm" placeholder="{{ row.short_id }}" aria-label="Type {{ row.short_id }} to delete" autocomplete="off" required>
+<button class="small danger" type="submit">Delete</button>
+</form>
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/tests/snapshots/devices.html b/crates/server/tests/snapshots/devices.html
new file mode 100644
index 0000000..acde49e
--- /dev/null
+++ b/crates/server/tests/snapshots/devices.html
@@ -0,0 +1,72 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Devices · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices" class="active">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+<div class="notice" role="status">Device revoked.</div>
+
+
+<h1>Devices</h1>
+<section>
+
+<table>
+<thead><tr><th>User</th><th>Name</th><th>Platform</th><th>Created</th><th>Last seen</th><th>Last IP</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="device-00000004-0000-4000-8000-000000000004">
+<td>ada</td>
+<td>Ada&#39;s MacBook</td>
+<td>macOS</td>
+<td>2023-11-14 22:13 UTC</td>
+<td>2023-11-15 09:30 UTC</td>
+<td>198.51.100.7</td>
+<td class="actions">
+
+<form method="post" action="/admin/devices/00000004-0000-4000-8000-000000000004/revoke" data-confirm="Sign out ada&#39;s Ada&#39;s MacBook?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small danger" type="submit">Revoke</button></form>
+
+</td>
+</tr>
+
+<tr id="device-00000005-0000-4000-8000-000000000005">
+<td>bob</td>
+<td>iPhone</td>
+<td>iOS</td>
+<td>2023-11-14 22:20 UTC</td>
+<td>2023-11-14 22:20 UTC</td>
+<td>–</td>
+<td class="actions">
+
+<span class="muted">Revoked 2023-11-15 10:00 UTC</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/devices_empty.html b/crates/server/tests/snapshots/devices_empty.html
new file mode 100644
index 0000000..dc6104d
--- /dev/null
+++ b/crates/server/tests/snapshots/devices_empty.html
@@ -0,0 +1,39 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Devices · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices" class="active">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Devices</h1>
+<section>
+
+<p class="muted">No device has signed in yet.</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/settings.html b/crates/server/tests/snapshots/settings.html
new file mode 100644
index 0000000..9f2c393
--- /dev/null
+++ b/crates/server/tests/snapshots/settings.html
@@ -0,0 +1,61 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Server settings · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings" class="active">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Server settings</h1>
+<section>
+<h2>Sessions</h2>
+<form method="post" action="/admin/settings/sessions">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="access_ttl_minutes">Re-check interval (minutes)</label>
+<input class="short" id="access_ttl_minutes" name="access_ttl_minutes" type="number" min="5" max="1440" value="60" required>
+<p class="muted">How often devices check that they are still allowed in: 5 minutes to 24 hours. Default 60.</p>
+<label for="idle_limit_days">Sign out devices idle for (days)</label>
+<input class="short" id="idle_limit_days" name="idle_limit_days" type="number" min="1" max="3650" value="30">
+<p class="muted">Leave empty for never. Default 30.</p>
+<label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
+<input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="">
+<p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<button type="submit">Save</button>
+</form>
+</section>
+<section>
+<h2>Backups</h2>
+
+<p>Last backup: <code>halo-20231115-030000.db</code>, 96.0 KiB, 2023-11-15 03:00 UTC.</p>
+
+<p class="muted">A backup is written to <code>backups/</code> in the data folder every night at 03:00 server time; the newest 7 are kept.</p>
+<form method="post" action="/admin/settings/backup">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button type="submit">Back up now</button>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/settings_error.html b/crates/server/tests/snapshots/settings_error.html
new file mode 100644
index 0000000..7b7496f
--- /dev/null
+++ b/crates/server/tests/snapshots/settings_error.html
@@ -0,0 +1,61 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Server settings · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings" class="active">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+<div class="error" role="alert">The re-check interval must be between 5 minutes and 24 hours.</div>
+
+<h1>Server settings</h1>
+<section>
+<h2>Sessions</h2>
+<form method="post" action="/admin/settings/sessions">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="access_ttl_minutes">Re-check interval (minutes)</label>
+<input class="short" id="access_ttl_minutes" name="access_ttl_minutes" type="number" min="5" max="1440" value="4" required>
+<p class="muted">How often devices check that they are still allowed in: 5 minutes to 24 hours. Default 60.</p>
+<label for="idle_limit_days">Sign out devices idle for (days)</label>
+<input class="short" id="idle_limit_days" name="idle_limit_days" type="number" min="1" max="3650" value="">
+<p class="muted">Leave empty for never. Default 30.</p>
+<label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
+<input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="14">
+<p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<button type="submit">Save</button>
+</form>
+</section>
+<section>
+<h2>Backups</h2>
+
+<p>No backup yet.</p>
+
+<p class="muted">A backup is written to <code>backups/</code> in the data folder every night at 03:00 server time; the newest 7 are kept.</p>
+<form method="post" action="/admin/settings/backup">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button type="submit">Back up now</button>
+</form>
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vaults.html b/crates/server/tests/snapshots/vaults.html
new file mode 100644
index 0000000..ef2e140
--- /dev/null
+++ b/crates/server/tests/snapshots/vaults.html
@@ -0,0 +1,75 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Vaults · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+<div class="error" role="alert">Type the vault&#39;s id, 00000006, to delete it.</div>
+
+<h1>Vaults</h1>
+<p class="muted">Vault names are encrypted on the devices; the server only knows ids.</p>
+<section>
+
+<table>
+<thead><tr><th>Owner</th><th>Id</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
+<tbody>
+
+<tr id="vault-00000006-0000-4000-8000-000000000006">
+<td>ada</td>
+<td><code>00000006</code></td>
+<td>42</td>
+<td>18.3 KiB</td>
+<td>2023-11-15 09:30 UTC</td>
+<td class="actions">
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/delete">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input class="short" type="text" name="confirm" placeholder="00000006" aria-label="Type 00000006 to delete" autocomplete="off" required>
+<button class="small danger" type="submit">Delete</button>
+</form>
+</td>
+</tr>
+
+<tr id="vault-00000007-0000-4000-8000-000000000007">
+<td><span class="muted">deleted user</span></td>
+<td><code>00000007</code></td>
+<td>0</td>
+<td>0 B</td>
+<td>never</td>
+<td class="actions">
+<form method="post" action="/admin/vaults/00000007-0000-4000-8000-000000000007/delete">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input class="short" type="text" name="confirm" placeholder="00000007" aria-label="Type 00000007 to delete" autocomplete="off" required>
+<button class="small danger" type="submit">Delete</button>
+</form>
+</td>
+</tr>
+
+</tbody>
+</table>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vaults_empty.html b/crates/server/tests/snapshots/vaults_empty.html
new file mode 100644
index 0000000..a47c475
--- /dev/null
+++ b/crates/server/tests/snapshots/vaults_empty.html
@@ -0,0 +1,40 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Vaults · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Vaults</h1>
+<p class="muted">Vault names are encrypted on the devices; the server only knows ids.</p>
+<section>
+
+<p class="muted">No vaults yet.</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/web_pages.rs b/crates/server/tests/web_pages.rs
new file mode 100644
index 0000000..77034b6
--- /dev/null
+++ b/crates/server/tests/web_pages.rs
@@ -0,0 +1,342 @@
+//! Web admin: the Devices, Vaults and Server settings pages, against the
+//! in-process server.
+
+mod common;
+
+use common::browser::Browser;
+use common::{client, sign_in};
+use halo_server::admin;
+use halo_server::store::ServerSettings;
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{Blob, CreateVaultRequest};
+use uuid::Uuid;
+
+async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(server);
+    browser.sign_in(server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    (root, browser, csrf)
+}
+
+async fn status_with(server: &TestServer, access: &str) -> u16 {
+    client()
+        .get(server.api("/vaults"))
+        .bearer_auth(access)
+        .send()
+        .await
+        .unwrap()
+        .status()
+        .as_u16()
+}
+
+#[tokio::test]
+async fn devices_page_lists_and_revokes_devices() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+
+    let page = browser.get("/admin/devices").await;
+    page.assert_status(200)
+        .assert_contains("<td>ada</td>")
+        .assert_contains("<td>Test Mac</td>")
+        .assert_contains("<td>macOS</td>")
+        .assert_contains("<td>127.0.0.1</td>")
+        .assert_contains("<td>2023-11-14 22:13 UTC</td>");
+    let revoke = format!("/admin/devices/{}/revoke", session.device_id);
+    assert!(page.body.contains(&format!("action=\"{revoke}\"")));
+
+    // Without the CSRF token nothing happens.
+    browser.post(&revoke, &[]).await.assert_status(403);
+    assert_eq!(status_with(&server, &session.access).await, 200);
+
+    let page = browser.submit(&revoke, &[("csrf", &csrf)]).await;
+    page.assert_status(200)
+        .assert_contains("Device revoked.")
+        .assert_contains("<span class=\"muted\">Revoked 2023-11-14 22:13 UTC</span>");
+    assert!(!page.body.contains(&format!("action=\"{revoke}\"")));
+    assert_eq!(status_with(&server, &session.access).await, 401);
+
+    browser
+        .submit(
+            &format!("/admin/devices/{}/revoke", Uuid::new_v4()),
+            &[("csrf", &csrf)],
+        )
+        .await
+        .assert_status(200)
+        .assert_contains("No such device.");
+}
+
+#[tokio::test]
+async fn vaults_are_deleted_only_by_typing_the_short_id() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+    let id = Uuid::new_v4();
+    let resp = client()
+        .post(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .json(&CreateVaultRequest {
+            id,
+            wrapped_vk: Blob(vec![1; 32]),
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 201);
+    let short = id.simple().to_string()[..8].to_string();
+
+    let page = browser.get("/admin/vaults").await;
+    page.assert_status(200)
+        .assert_contains("<td>ada</td>")
+        .assert_contains(&format!("<td><code>{short}</code></td>"))
+        .assert_contains("<td>never</td>");
+    let delete = format!("/admin/vaults/{id}/delete");
+    browser
+        .post(&delete, &[("confirm", &short)])
+        .await
+        .assert_status(403);
+    browser
+        .submit(&delete, &[("csrf", &csrf), ("confirm", "nope")])
+        .await
+        .assert_status(200)
+        .assert_contains(&format!("Type the vault&#39;s id, {short}, to delete it."));
+    assert_eq!(admin::list_vaults(&server.state).await.unwrap().len(), 1);
+
+    let page = browser
+        .submit(
+            &delete,
+            &[("csrf", &csrf), ("confirm", &short.to_uppercase())],
+        )
+        .await;
+    page.assert_status(200)
+        .assert_contains(&format!("Deleted vault {short}."))
+        .assert_contains("No vaults yet.");
+    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
+    // The notice was a one-time flash: reloading doesn't show it again.
+    let page = browser.get("/admin/vaults").await;
+    assert!(!page.body.contains("Deleted vault"));
+    browser
+        .submit(&delete, &[("csrf", &csrf), ("confirm", &short)])
+        .await
+        .assert_status(200)
+        .assert_contains("No such vault.");
+}
+
+#[tokio::test]
+async fn session_settings_are_validated_and_saved() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    let page = browser.get("/admin/settings").await;
+    page.assert_status(200);
+    assert_eq!(page.field("access_ttl_minutes"), "60");
+    assert_eq!(page.field("idle_limit_days"), "30");
+    assert_eq!(page.field("passphrase_every_days"), "");
+
+    for (ttl, idle, passphrase, error) in [
+        (
+            "4",
+            "30",
+            "",
+            "The re-check interval must be between 5 minutes and 24 hours.",
+        ),
+        (
+            "1441",
+            "30",
+            "",
+            "The re-check interval must be between 5 minutes and 24 hours.",
+        ),
+        (
+            "ten",
+            "30",
+            "",
+            "The re-check interval must be a whole number of minutes.",
+        ),
+        (
+            "60",
+            "0",
+            "",
+            "The idle limit must be 1-3650 days or never.",
+        ),
+        (
+            "60",
+            "30",
+            "366",
+            "The passphrase interval must be 1-365 days or off.",
+        ),
+        (
+            "60",
+            "-1",
+            "",
+            "The idle limit must be a whole number of days, or empty.",
+        ),
+    ] {
+        let page = browser
+            .submit(
+                "/admin/settings/sessions",
+                &[
+                    ("csrf", &csrf),
+                    ("access_ttl_minutes", ttl),
+                    ("idle_limit_days", idle),
+                    ("passphrase_every_days", passphrase),
+                ],
+            )
+            .await;
+        page.assert_status(200).assert_contains(error);
+        assert_eq!(page.field("access_ttl_minutes"), ttl, "typed value kept");
+    }
+    assert_eq!(
+        admin::get_settings(&server.state).await.unwrap(),
+        ServerSettings::default()
+    );
+    let fields = [
+        ("access_ttl_minutes", "10"),
+        ("idle_limit_days", ""),
+        ("passphrase_every_days", "14"),
+    ];
+    browser
+        .post("/admin/settings/sessions", &fields)
+        .await
+        .assert_status(403);
+
+    let mut with_csrf = fields.to_vec();
+    with_csrf.push(("csrf", &csrf));
+    let page = browser.submit("/admin/settings/sessions", &with_csrf).await;
+    page.assert_status(200).assert_contains("Saved.");
+    assert_eq!(page.field("idle_limit_days"), "");
+    assert_eq!(
+        admin::get_settings(&server.state).await.unwrap(),
+        ServerSettings {
+            access_ttl_secs: 600,
+            idle_limit_days: None,
+            passphrase_every_days: Some(14),
+        }
+    );
+    // The next token issued follows the new interval.
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+    assert_eq!(session.expires_at, server.state.now() + 600);
+    assert_eq!(session.settings.passphrase_every_days, Some(14));
+}
+
+#[tokio::test]
+async fn back_up_now_writes_a_backup_and_shows_it() {
+    let server = TestServer::start().await;
+    let (_, mut browser, csrf) = signed_in_admin(&server).await;
+    browser
+        .get("/admin/settings")
+        .await
+        .assert_contains("No backup yet.")
+        .assert_contains("every night at 03:00 server time; the newest 7 are kept");
+    browser
+        .post("/admin/settings/backup", &[])
+        .await
+        .assert_status(403);
+    assert!(admin::last_backup(&server.state).await.unwrap().is_none());
+
+    let page = browser
+        .submit("/admin/settings/backup", &[("csrf", &csrf)])
+        .await;
+    page.assert_status(200)
+        .assert_contains("Backed up ")
+        .assert_contains("Last backup: <code>halo-");
+    let info = admin::last_backup(&server.state).await.unwrap().unwrap();
+    assert!(info.path.starts_with(server.data_dir().join("backups")));
+}
+
+#[tokio::test]
+async fn a_disabled_or_demoted_admin_loses_the_admin_at_once() {
+    let server = TestServer::start().await;
+    let (_, mut root_browser, root_csrf) = signed_in_admin(&server).await;
+    let ada = server.add_admin("ada", "password-2").await;
+    let mut ada_browser = Browser::new(&server);
+    ada_browser.sign_in(&server, &ada).await;
+    ada_browser.get("/admin/devices").await.assert_status(200);
+
+    root_browser
+        .submit(
+            &format!("/admin/users/{}/disable", ada.id),
+            &[("csrf", &root_csrf)],
+        )
+        .await
+        .assert_status(200);
+    let page = ada_browser.get("/admin/devices").await;
+    page.assert_status(303);
+    assert_eq!(page.location(), "/admin/signin");
+
+    // Enabled again but demoted: signing in is refused.
+    admin::set_disabled(&server.state, ada.id, false)
+        .await
+        .unwrap();
+    admin::set_admin(&server.state, ada.id, false)
+        .await
+        .unwrap();
+
+    let csrf = ada_browser.get("/admin/signin").await.field("csrf");
+    let code = server.totp(&ada);
+    ada_browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "ada"),
+                ("password", "password-2"),
+                ("code", &code),
+            ],
+        )
+        .await
+        .assert_status(403);
+}
+
+#[tokio::test]
+async fn hostile_device_names_are_escaped() {
+    let server = TestServer::start().await;
+    let (_, mut browser, _) = signed_in_admin(&server).await;
+    let ada = server.add_user("ada", "password-2").await;
+    let mut request = common::sign_in_request(&server, &ada);
+    request.device.name = "<script>alert(\"x\")</script>'".into();
+    request.device.platform = "\"><img src=x>".into();
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&request)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+    let page = browser.get("/admin/devices").await;
+    page.assert_status(200)
+        .assert_contains("<td>&#60;script&#62;alert(&#34;x&#34;)&#60;/script&#62;&#39;</td>")
+        .assert_contains("<td>&#34;&#62;&#60;img src=x&#62;</td>")
+        .assert_contains("data-confirm=\"Sign out ada&#39;s &#60;script&#62;");
+    assert!(!page.body.contains("<script>alert"));
+    assert!(!page.body.contains("<img src=x>"));
+}
+
+#[tokio::test]
+async fn every_admin_page_needs_a_session() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-2").await;
+    let mut anonymous = Browser::new(&server);
+    for path in [
+        "/admin".to_string(),
+        "/admin/users".to_string(),
+        format!("/admin/users/{}/delete", ada.id),
+        "/admin/devices".to_string(),
+        "/admin/vaults".to_string(),
+        "/admin/settings".to_string(),
+    ] {
+        let page = anonymous.get(&path).await;
+        assert_eq!(page.status, 303, "{path}");
+        assert_eq!(page.location(), "/admin/signin", "{path}");
+    }
+    // The public pages don't.
+    for path in [
+        "/admin/signin",
+        "/admin/setup/done",
+        "/invite/done?user=ada",
+    ] {
+        anonymous.get(path).await.assert_status(200);
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server/src/web/devices.rs crates/server/src/web/format.rs crates/server/src/web/mod.rs crates/server/src/web/settings.rs crates/server/src/web/snapshots.rs crates/server/src/web/vaults.rs crates/server/templates/devices.html crates/server/templates/settings.html crates/server/templates/vaults.html crates/server/tests/snapshots/devices.html crates/server/tests/snapshots/devices_empty.html crates/server/tests/snapshots/settings.html crates/server/tests/snapshots/settings_error.html crates/server/tests/snapshots/vaults.html crates/server/tests/snapshots/vaults_empty.html crates/server/tests/web_pages.rs
git commit -m "$(cat <<'MSG'
feat(server): add the Devices, Vaults and Server settings pages

/admin/devices lists every device (user, name, platform, created, last
seen, last IP) and revokes one after a confirmation; /admin/vaults lists
owner, short id, record count, size and last change and deletes a vault
once its short id is typed; /admin/settings edits the session settings
within the spec's ranges and shows the last backup with a "Back up now"
button. Every action redirects with a one-time flash (post/redirect/get);
a rejected settings form comes back filled in as typed.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 4: Serve the web admin, healthcheck subcommand and the Docker image

**Files:**
- Create: `.dockerignore`
- Create: `Dockerfile`
- Modify: `crates/server/src/cli.rs`
- Modify: `crates/server/src/config.rs`
- Modify: `crates/server/src/serve.rs`
- Modify: `crates/server/tests/server_run.rs`
- Create: `docker-compose.example.yml`

**Interfaces:**
- Consumes: web::router(); serve::run; Config. Produces: `cli::Command::Healthcheck` (parsed from `healthcheck`), `pub const cli::HEALTHCHECK_TIMEOUT: Duration` (5 s), `cli::run`'s Serve arm now passes `crate::web::router()`; `pub async fn serve::healthcheck(config: &Config, timeout: Duration) -> Result<(), ServeError>` (GET /healthz on the listen address, unspecified -> loopback; TCP connect only when built-in TLS is configured); `ServeError::Unhealthy(String)`; `pub fn Config::load_existing(data_dir: &Path) -> Result<Config, ConfigError>` (defaults if no file, writes nothing). Files: Dockerfile (a `skeleton` stage reduces the workspace to manifests + stub sources so the dependency build layer is cached until a manifest or Cargo.lock changes; rust:1.94.0-slim-bookworm builder that builds deps against the stubs, then copies and touches the real server crates; debian:bookworm-slim runtime with tzdata, user halo uid/gid 10001, HALO_DATA=/data, VOLUME /data, EXPOSE 8080, HEALTHCHECK `halo-server healthcheck`, ENTRYPOINT halo-server CMD serve), .dockerignore (allowlist: Cargo.toml, Cargo.lock, crates/), docker-compose.example.yml.

**Tests:** tests/server_run.rs: running `cli::run` with `serve` serves the web admin's sign-in page as HTML and the public invite route next to the API, `healthcheck` succeeds against it and fails with Unhealthy once it stops; `Config::load_existing` returns defaults without creating config.toml and `serve::healthcheck` reports a connect failure on a port nothing listens on. The CLI parse test now covers `healthcheck`. The image was built and run locally (native arm64): it reports healthy, runs as uid 10001 and logs the setup link. The dependency-caching layer was checked locally: after editing a server source, the dependency build step was a cache hit, three crates rebuilt (11 s), and the image came up healthy.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/.dockerignore b/.dockerignore
new file mode 100644
index 0000000..e920785
--- /dev/null
+++ b/.dockerignore
@@ -0,0 +1,8 @@
+# Only what the halo-server build needs: the workspace manifests and crates.
+# (rust-toolchain.toml stays out so the Dockerfile's pinned compiler is used.)
+*
+!Cargo.toml
+!Cargo.lock
+!crates/
+crates/**/target/
+**/.DS_Store
diff --git a/Dockerfile b/Dockerfile
new file mode 100644
index 0000000..37f3d52
--- /dev/null
+++ b/Dockerfile
@@ -0,0 +1,59 @@
+# The Halo vault server image (linux/amd64 in CI):
+#   docker build --platform linux/amd64 -t halo-server .
+# See docs/server/README.md for running it.
+
+# Base images are pinned by tag, not digest: CI builds with `--pull`, so each
+# build picks up the tag's latest security updates.
+
+# Skeleton: the workspace manifests with stub sources. It only changes when a
+# manifest or Cargo.lock does, so the dependency layer below stays cached
+# while the server's sources change.
+FROM rust:1.94.0-slim-bookworm AS skeleton
+WORKDIR /src
+COPY Cargo.toml Cargo.lock ./
+COPY crates ./crates
+# Every .rs file stays (manifests may name examples, benches or bins) but is
+# emptied: lib.rs files empty, the rest `fn main() {}`; other files go.
+RUN echo 'fn main() {}' > /tmp/main.rs && : > /tmp/lib.rs \
+    && find crates -type f ! -name Cargo.toml ! -name '*.rs' -delete \
+    && find crates -type f -name '*.rs' ! -name lib.rs -exec cp /tmp/main.rs {} \; \
+    && find crates -type f -name lib.rs -exec cp /tmp/lib.rs {} \; \
+    && find crates -type d -empty -delete
+
+# Builder: Rust pinned to the workspace MSRV (`rust-version` in Cargo.toml, the
+# toolchain CI's msrv job uses). rust-toolchain.toml is left out of the build
+# context (.dockerignore), so this compiler is the one used.
+FROM rust:1.94.0-slim-bookworm AS builder
+WORKDIR /src
+# Dependencies first, against the stubs (no BuildKit-only features such as
+# cache mounts, so the classic builder works too).
+COPY --from=skeleton /src ./
+RUN cargo build --release --locked -p halo-server --bin halo-server
+# Then the real sources. COPY keeps the files' own times, which can be older
+# than the stub builds, so touch the server crates to force their rebuild.
+COPY crates ./crates
+RUN find crates/server crates/server-api crates/server-auth -type f -exec touch {} + \
+    && cargo build --release --locked -p halo-server --bin halo-server \
+    && cp target/release/halo-server /usr/local/bin/halo-server
+
+FROM debian:bookworm-slim
+# tzdata: the nightly backup runs at `backup_hour` in the container's local
+# time, set with TZ (e.g. TZ=Europe/London).
+RUN apt-get update \
+    && apt-get install -y --no-install-recommends tzdata \
+    && rm -rf /var/lib/apt/lists/* \
+    && groupadd --system --gid 10001 halo \
+    && useradd --system --uid 10001 --gid halo --home-dir /data --shell /usr/sbin/nologin halo \
+    && mkdir /data \
+    && chown halo:halo /data \
+    && chmod 700 /data
+COPY --from=builder /usr/local/bin/halo-server /usr/local/bin/halo-server
+USER halo
+ENV HALO_DATA=/data
+VOLUME /data
+EXPOSE 8080
+# `healthcheck` asks the running server for GET /healthz itself; no curl needed.
+HEALTHCHECK --interval=30s --timeout=10s --start-period=20s --retries=3 \
+    CMD ["halo-server", "healthcheck"]
+ENTRYPOINT ["halo-server"]
+CMD ["serve"]
diff --git a/crates/server/src/cli.rs b/crates/server/src/cli.rs
index 4a09fa5..e556fdc 100644
--- a/crates/server/src/cli.rs
+++ b/crates/server/src/cli.rs
@@ -1,4 +1,4 @@
-//! `halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | version]`.
+//! `halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | healthcheck | version]`.
 
 use std::path::PathBuf;
 
@@ -9,12 +9,16 @@ use crate::{backup, Config, DataDir, Db};
 /// Where data lives when neither `--data` nor `HALO_DATA` says otherwise.
 pub const DEFAULT_DATA_DIR: &str = "/data";
 
+/// How long `healthcheck` waits for the server.
+pub const HEALTHCHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
+
 pub const USAGE: &str =
-    "usage: halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | version]
+    "usage: halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | healthcheck | version]
 
   serve                  run the server (default)
   backup <path>          write a consistent copy of the database to <path>
   reset-admin <username> print a link that resets that admin's password and TOTP
+  healthcheck            exit 0 if the running server answers GET /healthz (for Docker)
   version                print the version
 
 The data directory (config.toml, halo.db, backups/) is --data, else $HALO_DATA, else /data.";
@@ -24,6 +28,7 @@ pub enum Command {
     Serve,
     Backup(PathBuf),
     ResetAdmin(String),
+    Healthcheck,
     Version,
     Help,
 }
@@ -70,6 +75,7 @@ pub fn parse(
         ["backup"] => return Err("backup needs a destination path".into()),
         ["reset-admin", name] => Command::ResetAdmin((*name).to_string()),
         ["reset-admin"] => return Err("reset-admin needs a username".into()),
+        ["healthcheck"] => Command::Healthcheck,
         ["version"] => Command::Version,
         ["help"] => Command::Help,
         other => return Err(format!("unknown command {:?}", other.join(" "))),
@@ -113,9 +119,13 @@ pub async fn run(invocation: Invocation) -> Result<(), ServeError> {
                 link.url
             );
         }
+        Command::Healthcheck => {
+            let config = Config::load_existing(&data.0)?;
+            serve::healthcheck(&config, HEALTHCHECK_TIMEOUT).await?;
+        }
         Command::Serve => {
             let state = serve::open_state(&data)?;
-            serve::run(state, axum::Router::new(), serve::shutdown_signal()).await?;
+            serve::run(state, crate::web::router(), serve::shutdown_signal()).await?;
         }
     }
     Ok(())
@@ -153,6 +163,10 @@ mod tests {
             parse(args(&["version"]), None).unwrap().command,
             Command::Version
         );
+        assert_eq!(
+            parse(args(&["healthcheck"]), None).unwrap().command,
+            Command::Healthcheck
+        );
         assert_eq!(
             parse(args(&["--help"]), None).unwrap().command,
             Command::Help
diff --git a/crates/server/src/config.rs b/crates/server/src/config.rs
index 5612980..b8121b7 100644
--- a/crates/server/src/config.rs
+++ b/crates/server/src/config.rs
@@ -150,6 +150,20 @@ impl Config {
         })
     }
 
+    /// Reads `<data_dir>/config.toml` if it exists, else the defaults; writes
+    /// nothing (for `healthcheck`).
+    pub fn load_existing(data_dir: &Path) -> Result<Config, ConfigError> {
+        let path = data_dir.join(CONFIG_FILE);
+        match std::fs::read_to_string(&path) {
+            Ok(text) => Config::parse(&text).map_err(|e| match e {
+                ConfigError::Parse { message, .. } => ConfigError::Parse { path, message },
+                other => other,
+            }),
+            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::parse(""),
+            Err(source) => Err(ConfigError::Io { path, source }),
+        }
+    }
+
     /// True when `ip` is one of the trusted reverse proxies.
     pub fn is_trusted_proxy(&self, ip: std::net::IpAddr) -> bool {
         self.trusted_proxies.iter().any(|net| net.contains(&ip))
diff --git a/crates/server/src/serve.rs b/crates/server/src/serve.rs
index 3c5f298..00d80a7 100644
--- a/crates/server/src/serve.rs
+++ b/crates/server/src/serve.rs
@@ -35,6 +35,59 @@ pub enum ServeError {
     Tls(String),
     #[error(transparent)]
     Io(#[from] std::io::Error),
+    #[error("unhealthy: {0}")]
+    Unhealthy(String),
+}
+
+/// `halo-server healthcheck`: connects to the server on this machine (the
+/// `listen` address, with an unspecified address replaced by loopback) and
+/// requires `200` from `GET /healthz`. With built-in TLS on, a TCP connect
+/// is enough. Needs no curl in the image.
+pub async fn healthcheck(config: &Config, timeout: std::time::Duration) -> Result<(), ServeError> {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+
+    let mut addr = config.listen;
+    if addr.ip().is_unspecified() {
+        addr.set_ip(match addr.ip() {
+            std::net::IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
+            std::net::IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
+        });
+    }
+    let check = async {
+        let mut stream = tokio::net::TcpStream::connect(addr)
+            .await
+            .map_err(|e| format!("connecting to {addr}: {e}"))?;
+        if config.tls_cert.is_some() && config.tls_key.is_some() {
+            return Ok(());
+        }
+        stream
+            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
+            .await
+            .map_err(|e| format!("sending: {e}"))?;
+        let mut head = Vec::new();
+        stream
+            .take(4096)
+            .read_to_end(&mut head)
+            .await
+            .map_err(|e| format!("reading: {e}"))?;
+        let status_line = String::from_utf8_lossy(&head)
+            .lines()
+            .next()
+            .unwrap_or_default()
+            .to_string();
+        if status_line.starts_with("HTTP/1.1 200") {
+            Ok(())
+        } else {
+            Err(format!("GET /healthz answered {status_line:?}"))
+        }
+    };
+    match tokio::time::timeout(timeout, check).await {
+        Ok(Ok(())) => Ok(()),
+        Ok(Err(message)) => Err(ServeError::Unhealthy(message)),
+        Err(_) => Err(ServeError::Unhealthy(format!(
+            "no answer from {addr} in {timeout:?}"
+        ))),
+    }
 }
 
 /// Serves `app` on `listener` until `shutdown` resolves. Handlers see the
diff --git a/crates/server/tests/server_run.rs b/crates/server/tests/server_run.rs
index 689dc25..1d49269 100644
--- a/crates/server/tests/server_run.rs
+++ b/crates/server/tests/server_run.rs
@@ -180,3 +180,54 @@ async fn back_up_now_and_report_the_last_backup() {
     assert!(!made[0].path.exists(), "pruned to backup_keep");
     assert!(made[1].path.exists());
 }
+
+#[tokio::test]
+async fn cli_serve_mounts_the_web_admin_and_healthcheck_sees_it() {
+    let dir = tempfile::tempdir().unwrap();
+    let port = write_config(dir.path(), "");
+    let data = DataDir(dir.path().to_path_buf());
+    let invocation = |command| Invocation {
+        command,
+        data_dir: data.clone(),
+    };
+    let server = tokio::spawn(cli::run(invocation(Command::Serve)));
+    wait_for_port(port).await;
+
+    let resp = reqwest::get(format!("http://127.0.0.1:{port}/admin/signin"))
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+    assert_eq!(resp.headers()["content-type"], "text/html; charset=utf-8");
+    assert!(resp.text().await.unwrap().contains("<h1>Sign in</h1>"));
+    let resp = reqwest::get(format!("http://127.0.0.1:{port}/invite/nope"))
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 404);
+
+    cli::run(invocation(Command::Healthcheck)).await.unwrap();
+    server.abort();
+    let _ = server.await;
+    let err = cli::run(invocation(Command::Healthcheck))
+        .await
+        .unwrap_err();
+    assert!(matches!(err, serve::ServeError::Unhealthy(_)), "{err}");
+}
+
+#[tokio::test]
+async fn healthcheck_without_config_uses_defaults_and_writes_nothing() {
+    let dir = tempfile::tempdir().unwrap();
+    let config = halo_server::Config::load_existing(dir.path()).unwrap();
+    assert_eq!(config.listen.port(), 8080);
+    assert!(!dir.path().join("config.toml").exists());
+    // Nothing answers on a fresh port.
+    let config =
+        halo_server::Config::parse(&format!("listen = \"127.0.0.1:{}\"", free_port())).unwrap();
+    let err = serve::healthcheck(&config, Duration::from_secs(2))
+        .await
+        .unwrap_err();
+    assert!(
+        err.to_string()
+            .starts_with("unhealthy: connecting to 127.0.0.1:"),
+        "{err}"
+    );
+}
diff --git a/docker-compose.example.yml b/docker-compose.example.yml
new file mode 100644
index 0000000..f5aef78
--- /dev/null
+++ b/docker-compose.example.yml
@@ -0,0 +1,30 @@
+# Example: Halo server behind Nginx Proxy Manager.
+# Copy to docker-compose.yml, adjust, then `docker compose up -d` and read the
+# setup link from `docker compose logs halo`. See docs/server/README.md.
+services:
+  halo:
+    image: ghcr.io/angel12/halo-server:latest
+    container_name: halo-server
+    restart: unless-stopped
+    environment:
+      # The nightly backup runs at `backup_hour` (config.toml) in this time zone.
+      TZ: Europe/London
+    volumes:
+      # config.toml, halo.db and backups/. A bind mount must be writable by
+      # uid 10001, the image's user: `sudo chown 10001:10001 ./halo-data`.
+      - halo-data:/data
+    networks:
+      - proxy
+    # Without a reverse proxy, publish the port instead:
+    # ports:
+    #   - "8080:8080"
+
+volumes:
+  halo-data:
+
+networks:
+  # The network Nginx Proxy Manager is on; it reaches this container as
+  # http://halo-server:8080. Create it once with `docker network create proxy`
+  # and attach Nginx Proxy Manager to it too.
+  proxy:
+    external: true
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A .dockerignore Dockerfile crates/server/src/cli.rs crates/server/src/config.rs crates/server/src/serve.rs crates/server/tests/server_run.rs docker-compose.example.yml
git commit -m "$(cat <<'MSG'
feat(server): serve the web admin and add the Docker image

`halo-server serve` now mounts the web admin next to the API. A new
`halo-server healthcheck` subcommand asks the running server for
GET /healthz, so the image's HEALTHCHECK needs no curl. The multi-stage
Dockerfile builds with Rust 1.94.0 (the workspace MSRV), compiling the
dependencies against stub sources first so they stay cached while the
server changes, and runs on debian:bookworm-slim as a non-root user with
a /data volume on port 8080; .dockerignore keeps the context to the
workspace crates, and docker-compose.example.yml shows running it behind
a reverse proxy.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 5: CI docker job and the server guides

**Files:**
- Modify: `.gitea/workflows/ci.yml`
- Modify: `README.md`
- Modify: `docs/rust-ci.md`
- Create: `docs/server/README.md`
- Create: `docs/server/nginx-proxy-manager.md`
- Modify: `scripts/check-rust-policy.py`

**Interfaces:**
- Consumes: Dockerfile; workspace version. Produces: `docker` job in .gitea/workflows/ci.yml (if push to refs/heads/main, needs [msrv, rust], ubuntu-latest, `concurrency: { group: docker-main, cancel-in-progress: false }`; tags latest, <server version> and <server version>-<first 7 of github.sha>; docker login git.example.com -u halo with secrets.REGISTRY_TOKEN; docker build --pull --platform linux/amd64; push both; logout). scripts/check-rust-policy.py also asserts every `FROM rust:<x.y.z>` in Dockerfile equals the workspace MSRV. Docs: docs/server/README.md, docs/server/nginx-proxy-manager.md; README.md CI list and docs/rust-ci.md mention the job/check. The job comment and README note the runner needs the Docker CLI and the host's Docker socket in the job container, and REGISTRY_TOKEN must be a Gitea token for spencer with package write. Docs: the README and the NPM guide say to set public_url and restart before using the first-run setup link; the NPM guide turns on HSTS.

**Tests:** No new cargo tests; the gate's policy script now fails if the Dockerfile's Rust image drifts from the MSRV (checked by temporarily changing it to 1.95.0). The docker job's tag step was dry-run locally (prints `latest, 0.1.0, 0.1.0-<sha>`) and the YAML parsed; the job itself can't run outside the Gitea runner.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index add52c1..ae58f17 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -54,6 +54,53 @@ jobs:
       - run: cargo test -p halo-proto-pikvm --features capture --locked
       - run: cargo clippy -p halo-proto-pikvm --all-targets --features capture --locked -- -D warnings
 
+  docker:
+    # The server image (spec §3.1): linux/amd64, pushed to Gitea's registry on pushes to
+    # main once the Rust jobs pass. Tags: latest, <server version>, <server version>-<short SHA>.
+    # Needs a runner whose job container has the Docker CLI and the host's Docker socket,
+    # and the REGISTRY_TOKEN secret (a Gitea token for user halo with package write).
+    if: github.event_name == 'push' && github.ref == 'refs/heads/main'
+    needs: [msrv, rust]
+    runs-on: ubuntu-latest
+    # One image build at a time; a newer push waits rather than cancelling a push in progress.
+    concurrency:
+      group: docker-main
+      cancel-in-progress: false
+    env:
+      IMAGE: ghcr.io/angel12/halo-server
+    steps:
+      - uses: actions/checkout@v4
+      - name: Image tags
+        # The server crate's version: its own `version = "…"`, else the workspace's.
+        env:
+          SHA: ${{ github.sha }}
+        run: |
+          version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/server/Cargo.toml | head -1)
+          if [ -z "$version" ]; then
+            version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
+          fi
+          [ -n "$version" ] || { echo "no version found"; exit 1; }
+          echo "VERSION=$version" >> "$GITHUB_ENV"
+          echo "VERSION_SHA=$version-${SHA:0:7}" >> "$GITHUB_ENV"
+          echo "image tags: latest, $version, $version-${SHA:0:7}"
+      - name: Log in to the registry
+        env:
+          REGISTRY_TOKEN: ${{ secrets.REGISTRY_TOKEN }}
+        run: echo "$REGISTRY_TOKEN" | docker login git.example.com -u halo --password-stdin
+      - name: Build
+        # --pull: fresh base images (they're pinned by tag, not digest), so security updates land.
+        run: >
+          docker build --pull --platform linux/amd64
+          -t "$IMAGE:latest" -t "$IMAGE:$VERSION" -t "$IMAGE:$VERSION_SHA" .
+      - name: Push
+        run: |
+          docker push "$IMAGE:$VERSION_SHA"
+          docker push "$IMAGE:$VERSION"
+          docker push "$IMAGE:latest"
+      - name: Log out
+        if: always()
+        run: docker logout git.example.com || true
+
   apple:
     # Runs alongside the rust job (a different machine) rather than after it.
     runs-on: macos
diff --git a/README.md b/README.md
index 4d1ffca..4fdfd9e 100644
--- a/README.md
+++ b/README.md
@@ -173,3 +173,10 @@ pushes to `main`, on the project's Gitea:
 - `rust` (Linux): fmt, clippy, tests, rustdoc, and the `capture` feature tests.
 - `apple` (macOS): the Apple-only H.264 decoder tests, the xcframework, XcodeGen,
   the test servers, then macOS unit tests and iOS Simulator unit and UI tests.
+- `docker` (Linux, pushes to `main` only, after `msrv` and `rust`): builds the
+  `halo-server` image for `linux/amd64` and pushes it to
+  `ghcr.io/angel12/halo-server` as `latest`, `<version>` and `<version>-<short SHA>`,
+  logging in as `spencer` with the `REGISTRY_TOKEN` secret (a Gitea token that can write
+  packages). The runner must give this job's `ubuntu-latest` container the Docker CLI and the
+  host's Docker socket. Running the server:
+  [docs/server/README.md](docs/server/README.md).
diff --git a/docs/rust-ci.md b/docs/rust-ci.md
index 70dcc66..8ad3062 100644
--- a/docs/rust-ci.md
+++ b/docs/rust-ci.md
@@ -10,7 +10,7 @@ formatting, Clippy, tests and rustdoc coverage on the current development compil
 All 16 members inherit the root lint policy. The initial set checks ignored must-use results, unsafe API safety documentation
 and broken rustdoc
 links. CI promotes warnings to errors. `scripts/check-rust-policy.py` checks member
-inheritance and the CI/MSRV agreement. Add lints only after resolving their findings;
+inheritance and the CI/MSRV agreement, including the server Dockerfile's `rust:` builder image. Add lints only after resolving their findings;
 do not enable all of pedantic or suppress it wholesale. `unsafe_op_in_unsafe_fn`
 is deferred: enabling it exposes eight existing raw-pointer operations in the FFI
 framebuffer API. Review those alongside the functional FFI changes before rollout. The `key_between` error
diff --git a/docs/server/README.md b/docs/server/README.md
new file mode 100644
index 0000000..756f87a
--- /dev/null
+++ b/docs/server/README.md
@@ -0,0 +1,118 @@
+# Running the Halo server
+
+The Halo server keeps server vaults in sync between your devices. It runs as one Docker container
+(`linux/amd64`) with its data in a `/data` volume, behind a reverse proxy that terminates HTTPS.
+For the proxy, see [nginx-proxy-manager.md](nginx-proxy-manager.md).
+
+## Run it with Docker Compose
+
+1. Copy [`docker-compose.example.yml`](../../docker-compose.example.yml) to `docker-compose.yml` and
+   adjust it: the time zone (`TZ`), and the network your reverse proxy is on.
+2. Start it:
+
+   ```sh
+   docker compose up -d
+   ```
+
+   The image is `ghcr.io/angel12/halo-server:latest`; each build is also tagged
+   `<version>` (e.g. `0.1.0`) and `<version>-<commit>` (e.g. `0.1.0-1a2b3c4`), if you'd rather pin one.
+3. On first start the server writes `/data/config.toml` with defaults. Set `public_url` to the
+   address people and apps use, e.g. `public_url = "https://halo.example.com"`, then restart:
+
+   ```sh
+   docker compose restart halo
+   ```
+
+   Invite and setup links are built from `public_url`, so set it **before** opening the setup link:
+   the link logged on the very first start points at `http://localhost:8080`. Each start logs a new
+   link and the old one stops working, so use the one from after the restart.
+
+The image runs as uid 10001. A named volume (as in the example) gets the right owner by itself; a
+bind mount must be writable by that user (`sudo chown 10001:10001 ./halo-data`).
+
+## First-run setup
+
+Once `public_url` is set and the server restarted (see above), take the setup link from the log.
+Until an admin exists, the server logs a new single-use setup link at every start:
+
+```sh
+docker compose logs halo | grep "No admin yet"
+```
+
+```
+No admin yet. Create one at https://halo.example.com/admin/setup?token=…
+```
+
+Open it, choose the admin's username and password, scan the QR code with an authenticator app and
+type a code to confirm. The link stops working once an admin exists. Each authenticator code
+works once, so the first sign-in needs the next code your app shows, not the one used for setup.
+The web admin is at
+`<public_url>/admin`; every account, admins included, signs in with a password and an
+authenticator code.
+
+From the admin you add users (each gets a 7-day invite link to choose a password and set up an
+authenticator), manage devices and vaults, and change the session settings.
+
+## Configuration
+
+`/data/config.toml` (restart after editing):
+
+| Setting | Default | Meaning |
+|---|---|---|
+| `public_url` | `http://localhost:8080` | The address people and apps use; required for invite and setup links |
+| `listen` | `0.0.0.0:8080` | Where the server listens inside the container |
+| `trusted_proxies` | `["172.16.0.0/12"]` | Proxies whose `X-Forwarded-For` / `X-Real-IP` are believed (for sign-in throttling and the device list). Narrow it to your proxy's network |
+| `backup_keep` | `7` | How many nightly backups to keep |
+| `backup_hour` | `3` | The hour (0–23) of the nightly backup, in the container's time zone |
+| `tls_cert`, `tls_key` | unset | Optional built-in TLS; normally the proxy does TLS |
+
+## Time zone
+
+The nightly backup runs at `backup_hour` in the container's local time, which is UTC unless you set
+`TZ` (e.g. `TZ=Europe/London` in the compose file). The web admin shows times in UTC.
+
+## Backups
+
+- Every night at `backup_hour` the server writes a consistent copy of the database to
+  `/data/backups/halo-YYYYMMDD-HHMMSS.db` and keeps the newest `backup_keep`.
+- **Server settings → Backups → Back up now** in the web admin makes one at any time.
+- From the command line, while the server runs:
+
+  ```sh
+  docker compose exec halo halo-server backup /data/backups/manual.db
+  ```
+
+**Keep backups private.** They contain users' password hashes and authenticator (TOTP) secrets as
+well as the encrypted vaults. The server writes them readable by its own user only (mode 0600);
+keep any copies you take just as private.
+
+To restore, stop the server, replace `/data/halo.db` with a backup (and remove any `halo.db-wal` and
+`halo.db-shm` next to it), then start the server.
+
+## Lost admin access: `reset-admin`
+
+If an admin loses their password or authenticator, run:
+
+```sh
+docker compose exec halo halo-server reset-admin <username>
+```
+
+It prints a link, valid for 24 hours, that sets a new password and authenticator for that admin,
+ends their admin sessions, signs out their devices and enables the account if it was disabled. It
+works while the server is running.
+
+## Health
+
+The image's `HEALTHCHECK` runs `halo-server healthcheck`, which asks the running server for
+`GET /healthz`; `docker compose ps` shows the result.
+
+## Upgrading
+
+```sh
+docker compose pull
+docker compose up -d
+```
+
+The database is migrated on start. Take a backup first (**Back up now**) so you can go back: copy
+`/data/backups` somewhere safe, and to downgrade, restore the backup with the older image. An older
+server refuses to open a database a newer one has migrated.
diff --git a/docs/server/nginx-proxy-manager.md b/docs/server/nginx-proxy-manager.md
new file mode 100644
index 0000000..0a0f19b
--- /dev/null
+++ b/docs/server/nginx-proxy-manager.md
@@ -0,0 +1,79 @@
+# Halo server behind Nginx Proxy Manager
+
+These steps put the Halo server behind [Nginx Proxy Manager](https://nginxproxymanager.com/)
+(NPM), which handles HTTPS. They assume both run with Docker on the same host and share a Docker
+network (the example compose file calls it `proxy`).
+
+## 1. Put both containers on one network
+
+```sh
+docker network create proxy            # once
+docker network connect proxy <npm-container-name>
+```
+
+Start Halo with [`docker-compose.example.yml`](../../docker-compose.example.yml), which joins the
+`proxy` network as `halo-server`. Don't publish port 8080 on the host; NPM reaches it over the
+network.
+
+## 2. Add the proxy host
+
+In NPM, **Hosts → Proxy Hosts → Add Proxy Host**:
+
+**Details**
+
+- Domain names: your server's name, e.g. `halo.example.com`
+- Scheme: `http`
+- Forward hostname / IP: `halo-server` (the container name)
+- Forward port: `8080`
+- **Websockets Support: on** (the apps get change notifications over a WebSocket)
+- **Block Common Exploits: on**
+
+**SSL**
+
+- SSL certificate: *Request a new SSL certificate* (Let's Encrypt)
+- **Force SSL: on**
+- **HTTP/2 Support: on**
+- **HSTS Enabled: on** (browsers then refuse plain HTTP to this name; the admin's cookies are
+  `Secure` and HTTPS-only anyway)
+
+**Advanced** — in *Custom Nginx Configuration*:
+
+```nginx
+client_max_body_size 16m;
+proxy_read_timeout 120s;
+```
+
+`client_max_body_size` lets the apps upload a full batch of changes (the server accepts up to
+16 MiB); `proxy_read_timeout` keeps quiet WebSocket connections open between the server's pings.
+
+## 3. Tell Halo about the proxy
+
+Edit `config.toml` in the Halo data volume:
+
+```toml
+public_url = "https://halo.example.com"
+
+# Only the proxy's network: Halo believes X-Forwarded-For / X-Real-IP from
+# these addresses, for sign-in throttling and the device list.
+trusted_proxies = ["172.20.0.0/16"]
+```
+
+Narrow `trusted_proxies` to the network NPM reaches Halo on; the default (`172.16.0.0/12`, every
+Docker bridge network) also trusts any other container on the host to claim any client address. To
+find the `proxy` network's range:
+
+```sh
+docker network inspect proxy --format '{{range .IPAM.Config}}{{.Subnet}}{{end}}'
+```
+
+Then restart Halo (`docker compose restart halo`). Do this **before** using the first-run setup
+link: links are built from `public_url`, and each start logs a fresh one (the one from the first
+start points at `http://localhost:8080`).
+
+## 4. Check it
+
+- `https://halo.example.com/healthz` answers `ok`.
+- `https://halo.example.com/admin` shows the sign-in page (or use the first-run setup link from the
+  log, see [README.md](README.md)).
+- Sign in from the Halo app; the Devices page in the admin shows your real IP address, not NPM's.
+  If it shows NPM's, `trusted_proxies` doesn't include NPM's address.
diff --git a/scripts/check-rust-policy.py b/scripts/check-rust-policy.py
index d562711..805d7b8 100644
--- a/scripts/check-rust-policy.py
+++ b/scripts/check-rust-policy.py
@@ -14,4 +14,7 @@ msrv = workspace["package"]["rust-version"]
 workflow = (root / ".gitea/workflows/ci.yml").read_text()
 versions = re.findall(r"(?:toolchain: |cargo \+)(\d+\.\d+\.\d+)", workflow)
 assert versions and all(v == msrv + ".0" for v in versions), "CI compiler must match workspace MSRV"
-print(f"All {len(workspace['members'])} members inherit lints and Rust {msrv}; CI agrees")
+# The server image's builder (FROM rust:<version>-...) is pinned to the MSRV too.
+images = re.findall(r"^FROM rust:(\d+\.\d+\.\d+)", (root / "Dockerfile").read_text(), re.M)
+assert images and all(v == msrv + ".0" for v in images), "Dockerfile's Rust must match workspace MSRV"
+print(f"All {len(workspace['members'])} members inherit lints and Rust {msrv}; CI and the Dockerfile agree")
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A .gitea/workflows/ci.yml README.md docs/rust-ci.md docs/server/README.md docs/server/nginx-proxy-manager.md scripts/check-rust-policy.py
git commit -m "$(cat <<'MSG'
feat(server): push the server image from CI and add the server guides

A `docker` CI job, on pushes to main after the msrv and rust jobs (one at
a time), builds the linux/amd64 image with fresh base images and pushes
ghcr.io/angel12/halo-server as latest, <version> and
<version>-<short SHA>, logging in with REGISTRY_TOKEN. The policy script
now also checks the Dockerfile's Rust matches the MSRV. docs/server/
explains running the server with compose, setting public_url before the
first-run setup link, TZ and backups, reset-admin and upgrading, and the
Nginx Proxy Manager setup (with HSTS).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

