//! Web admin: first-run setup, sign-in with TOTP, sessions, CSRF and the
//! static assets, against the in-process server.

mod common;

use common::browser::{field, Browser};
use halo_server::admin;
use halo_server::testing::{wrong_totp, TestServer, TestUser};
use halo_server::web::{SESSION_IDLE_SECS, SESSION_MAX_SECS};
use halo_server::StoreError;
use halo_server_auth::{totp_at, TotpSecret};

fn code_for(server: &TestServer, secret: &str) -> String {
    let secret = TotpSecret::from_base32(secret).unwrap();
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), server.state.now() as u64)
    )
}

fn path_of(url: &str) -> String {
    url.split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
        .unwrap()
}

async fn is_signed_in(browser: &mut Browser) -> bool {
    let page = browser.get("/admin").await;
    assert_eq!(page.status, 303);
    match page.location() {
        "/admin/users" => true,
        "/admin/signin" => false,
        other => panic!("unexpected redirect to {other}"),
    }
}

#[tokio::test]
async fn first_run_setup_creates_the_admin_and_signs_in() {
    let server = TestServer::start().await;
    let link = admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .unwrap();
    let path = path_of(&link.url);
    let mut browser = Browser::new(&server);
    assert!(!is_signed_in(&mut browser).await);

    let page = browser.get(&path).await;
    page.assert_status(200)
        .assert_contains("<h1>Set up Halo</h1>")
        .assert_contains("<svg xmlns=\"http://www.w3.org/2000/svg\"");
    assert!(page
        .set_cookies()
        .iter()
        .any(|c| c.starts_with("halo_form=") && c.contains("HttpOnly; SameSite=Strict")));
    let (csrf, token, secret) = (
        page.field("csrf"),
        page.field("token"),
        page.field("secret"),
    );
    assert_eq!(csrf, browser.cookies["halo_form"]);
    let grouped = (0..secret.len())
        .step_by(4)
        .map(|i| &secret[i..i + 4])
        .collect::<Vec<_>>()
        .join(" ");
    page.assert_contains(&format!("<code>{grouped}</code>"));

    let form = |password2: &str, code: String| {
        vec![
            ("csrf", csrf.clone()),
            ("token", token.clone()),
            ("username", "root".to_string()),
            ("password", "password-1".to_string()),
            ("confirm", password2.to_string()),
            ("secret", secret.clone()),
            ("code", code),
        ]
    };
    browser
        .post_owned(
            "/admin/setup",
            &form("password-2", code_for(&server, &secret)),
        )
        .await
        .assert_status(400)
        .assert_contains("The passwords don&#39;t match.");
    let bad_code = form(
        "password-1",
        wrong_totp(
            TotpSecret::from_base32(&secret).unwrap().as_bytes(),
            server.state.now(),
        ),
    );
    let page = browser.post_owned("/admin/setup", &bad_code).await;
    page.assert_status(400)
        .assert_contains("That code is wrong; check the time on your phone.");
    assert_eq!(
        page.field("secret"),
        secret,
        "the same key is offered again"
    );

    let good = form("password-1", code_for(&server, &secret));
    let used_code = good[6].1.clone();
    let page = browser.post_owned("/admin/setup", &good).await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/setup/done");
    browser
        .get("/admin/setup/done")
        .await
        .assert_status(200)
        .assert_contains("<h1>Admin created</h1>")
        .assert_contains("the next code your authenticator shows")
        .assert_contains("href=\"/admin/signin\"");
    assert!(!is_signed_in(&mut browser).await, "setup doesn't sign in");

    // The code used for setup is spent; the next one signs in.
    let csrf = browser.get("/admin/signin").await.field("csrf");
    browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "root"),
                ("password", "password-1"),
                ("code", &used_code),
            ],
        )
        .await
        .assert_status(401);
    let admin_user = TestUser {
        id: admin::list_users(&server.state).await.unwrap()[0].user.id,
        username: "root".into(),
        password: "password-1".into(),
        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
    };
    let page = browser.sign_in(&server, &admin_user).await;
    let cookie = page
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("halo_admin="))
        .unwrap();
    assert!(cookie.contains("; Path=/; HttpOnly; SameSite=Strict"));
    assert!(!cookie.contains("Secure"), "plain-HTTP localhost: {cookie}");
    assert!(cookie.contains(&format!("Max-Age={SESSION_MAX_SECS}")));
    assert!(is_signed_in(&mut browser).await);

    let root = admin::list_users(&server.state).await.unwrap();
    assert_eq!(root.len(), 1);
    assert!(root[0].user.is_admin && root[0].user.has_totp);

    // Single use: the link is gone, and a second admin can't be made with it.
    browser
        .get(&path)
        .await
        .assert_status(404)
        .assert_contains("This link is invalid, used or expired.");
    assert!(admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn sign_in_needs_password_and_totp_and_an_admin() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let ada = server.add_user("ada", "password-2").await;
    let mut browser = Browser::new(&server);
    let csrf = browser.get("/admin/signin").await.field("csrf");
    let attempt = |user: &TestUser, password: &str, code: String| {
        let (csrf, name, password) = (csrf.clone(), user.username.clone(), password.to_string());
        vec![
            ("csrf", csrf),
            ("username", name),
            ("password", password),
            ("code", code),
        ]
    };
    async fn post(browser: &mut Browser, fields: Vec<(&str, String)>) -> common::browser::Page {
        browser.post_owned("/admin/signin", &fields).await
    }

    // No code (once the password is right) is asked for, not refused.
    let page = post(&mut browser, attempt(&root, "password-1", String::new())).await;
    page.assert_status(401)
        .assert_contains("Enter the code from your authenticator.");
    assert_eq!(page.field("username"), "root", "username kept");
    // A wrong code and a wrong password are refused the same way.
    for fields in [
        attempt(
            &root,
            "password-1",
            wrong_totp(root.totp_secret.as_bytes(), server.state.now()),
        ),
        attempt(&root, "password-x", server.totp(&root)),
    ] {
        let page = post(&mut browser, fields).await;
        page.assert_status(401)
            .assert_contains("Wrong username, password or code.");
        assert_eq!(page.field("username"), "root", "username kept");
        assert!(!browser.cookies.contains_key("halo_admin"));
    }
    // A user who isn't an admin can't sign in here.
    post(&mut browser, attempt(&ada, "password-2", server.totp(&ada)))
        .await
        .assert_status(403)
        .assert_contains("This account is not an admin.");
    assert!(!browser.cookies.contains_key("halo_admin"));

    let page = post(
        &mut browser,
        attempt(&root, "password-1", server.totp(&root)),
    )
    .await;
    page.assert_status(303);
    assert!(is_signed_in(&mut browser).await);
}

#[tokio::test]
async fn admin_sign_in_is_throttled() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    let csrf = browser.get("/admin/signin").await.field("csrf");
    for _ in 0..4 {
        browser
            .post(
                "/admin/signin",
                &[
                    ("csrf", &csrf),
                    ("username", "root"),
                    ("password", "nope"),
                    ("code", "000000"),
                ],
            )
            .await
            .assert_status(401);
    }
    let code = server.totp(&root);
    browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "root"),
                ("password", "password-1"),
                ("code", &code),
            ],
        )
        .await
        .assert_status(429)
        .assert_contains("Too many attempts. Wait 2 seconds");
}

#[tokio::test]
async fn posts_without_the_right_csrf_token_are_refused() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);

    // Sign-in: no token, a wrong token, and no cookie at all.
    browser.get("/admin/signin").await;
    let code = server.totp(&root);
    let creds = [
        ("username", "root"),
        ("password", "password-1"),
        ("code", code.as_str()),
    ];
    browser
        .post("/admin/signin", &creds)
        .await
        .assert_status(403)
        .assert_contains("Form expired");
    let mut with_wrong = creds.to_vec();
    let other = halo_server_auth::new_token().token;
    with_wrong.push(("csrf", &other));
    browser
        .post("/admin/signin", &with_wrong)
        .await
        .assert_status(403);
    let mut stranger = Browser::new(&server);
    stranger
        .post("/admin/signin", &with_wrong)
        .await
        .assert_status(403);
    assert!(!browser.cookies.contains_key("halo_admin"));

    // Sign-out with no token or a wrong one leaves the session alone.
    browser.sign_in(&server, &root).await;
    browser.post("/admin/signout", &[]).await.assert_status(403);
    browser
        .post("/admin/signout", &[("csrf", &other)])
        .await
        .assert_status(403);
    let form_token = browser.cookies["halo_form"].clone();
    browser
        .post("/admin/signout", &[("csrf", &form_token)])
        .await
        .assert_status(403);
    assert!(is_signed_in(&mut browser).await);

    let csrf = browser.csrf("/admin/users").await;
    let cookie = browser.cookies["halo_admin"].clone();
    let page = browser.post("/admin/signout", &[("csrf", &csrf)]).await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/signin");
    assert!(page
        .set_cookies()
        .iter()
        .any(|c| c.starts_with("halo_admin=;") && c.contains("Max-Age=0")));
    assert!(!is_signed_in(&mut browser).await);
    // The old cookie no longer works either.
    browser.cookies.insert("halo_admin".into(), cookie);
    assert!(!is_signed_in(&mut browser).await);
}

#[tokio::test]
async fn a_session_that_cannot_be_refreshed_does_not_authenticate() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    // Force a zero-row refresh even though the session lookup succeeded.
    server
        .state
        .db()
        .run(|conn| -> Result<(), StoreError> {
            conn.execute_batch(
                "CREATE TRIGGER skip_refresh BEFORE UPDATE ON admin_sessions
             BEGIN SELECT RAISE(IGNORE); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(!is_signed_in(&mut browser).await);
}

#[tokio::test]
async fn sessions_expire_when_idle() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    // Each request pushes the idle expiry forward.
    for _ in 0..3 {
        server.clock.advance(SESSION_IDLE_SECS - 60);
        assert!(is_signed_in(&mut browser).await);
    }
    server.clock.advance(SESSION_IDLE_SECS);
    assert!(!is_signed_in(&mut browser).await);
    assert!(
        !browser.cookies.contains_key("halo_admin"),
        "cookie cleared"
    );
}

#[tokio::test]
async fn sessions_end_after_twelve_hours_however_busy() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let step = SESSION_IDLE_SECS - 60;
    let mut elapsed = 0;
    while elapsed + step < SESSION_MAX_SECS {
        server.clock.advance(step);
        elapsed += step;
        assert!(is_signed_in(&mut browser).await, "at {elapsed}s");
    }
    server.clock.advance(SESSION_MAX_SECS - elapsed);
    assert!(!is_signed_in(&mut browser).await);
}

/// Built-in TLS serves HTTPS whatever `public_url` says, so its cookies are
/// `Secure` and `__Host-` even with the default localhost `public_url`.
#[tokio::test]
async fn cookies_are_secure_with_built_in_tls_on_a_localhost_public_url() {
    let server =
        TestServer::start_with_config("tls_cert = \"/data/cert.pem\"\ntls_key = \"/data/key.pem\"")
            .await;
    let mut browser = Browser::new(&server);
    let page = browser.get("/admin/signin").await;
    let form_cookie = page.set_cookies().into_iter().next().unwrap();
    assert!(
        form_cookie.starts_with("__Host-halo_form="),
        "{form_cookie}"
    );
    assert!(form_cookie.ends_with("; Secure"), "{form_cookie}");
}

#[tokio::test]
async fn cookies_are_secure_unless_public_url_is_http_localhost() {
    let server = TestServer::start_with_config("public_url = \"https://halo.example.com\"").await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    let page = browser.get("/admin/signin").await;
    let form_cookie = page.set_cookies().into_iter().next().unwrap();
    assert!(
        form_cookie.starts_with("__Host-halo_form="),
        "{form_cookie}"
    );
    assert!(form_cookie.ends_with("; Path=/; HttpOnly; SameSite=Strict; Secure"));
    let page = browser.sign_in(&server, &root).await;
    let cookie = page.set_cookies().into_iter().next().unwrap();
    assert!(cookie.starts_with("__Host-halo_admin="), "{cookie}");
    assert!(
        cookie.contains("; Path=/; HttpOnly; SameSite=Strict; Secure"),
        "{cookie}"
    );
    assert!(!cookie.contains("Domain"));
    // The prefixed cookie is the one read back.
    let page = browser.get("/admin").await;
    assert_eq!(page.location(), "/admin/users");
    // A plain-named cookie is ignored under https.
    let token = browser.cookies.remove("__Host-halo_admin").unwrap();
    browser.cookies.insert("halo_admin".into(), token);
    assert_eq!(browser.get("/admin").await.location(), "/admin/signin");
}

#[tokio::test]
async fn signing_in_again_ends_the_old_session_and_expired_ones_are_swept() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let old = browser.cookies["halo_admin"].clone();
    browser.sign_in(&server, &root).await;
    assert_ne!(browser.cookies["halo_admin"], old);
    assert!(is_signed_in(&mut browser).await);
    let mut stale = Browser::new(&server);
    stale.cookies.insert("halo_admin".into(), old);
    assert!(!is_signed_in(&mut stale).await, "the old session is gone");

    // The nightly sweep removes sessions past their expiry.
    let count = || async {
        server
            .state
            .db()
            .run(|conn| -> Result<i64, StoreError> {
                Ok(conn.query_row("SELECT COUNT(*) FROM admin_sessions", [], |r| r.get(0))?)
            })
            .await
            .unwrap()
    };
    assert_eq!(count().await, 1);
    assert_eq!(
        halo_server::web::session::sweep_expired_sessions(&server.state)
            .await
            .unwrap(),
        0
    );
    server.clock.advance(SESSION_IDLE_SECS);
    assert_eq!(
        halo_server::web::session::sweep_expired_sessions(&server.state)
            .await
            .unwrap(),
        1
    );
    assert_eq!(count().await, 0);
}

#[tokio::test]
async fn reset_admin_link_replaces_password_and_totp() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut old_session = Browser::new(&server);
    old_session.sign_in(&server, &root).await;

    let link = admin::reset_admin_link(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "root",
    )
    .await
    .unwrap();
    let mut browser = Browser::new(&server);
    let page = browser.get(&path_of(&link.url)).await;
    page.assert_status(200)
        .assert_contains("<h1>Reset root</h1>");
    assert!(
        !page.body.contains("name=\"username\""),
        "no username field"
    );
    let (csrf, token, secret) = (
        page.field("csrf"),
        page.field("token"),
        page.field("secret"),
    );
    let code = code_for(&server, &secret);
    let page = browser
        .post(
            "/admin/setup",
            &[
                ("csrf", &csrf),
                ("token", &token),
                ("password", "password-9"),
                ("confirm", "password-9"),
                ("secret", &secret),
                ("code", &code),
            ],
        )
        .await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/setup/done?reset=1");
    browser
        .get(page.location())
        .await
        .assert_status(200)
        .assert_contains("<h1>Admin reset</h1>")
        .assert_contains("its devices are signed out");
    assert!(!is_signed_in(&mut old_session).await, "old sessions end");

    // The new password and key work (with the next code); the old ones don't.
    let renewed = TestUser {
        password: "password-9".into(),
        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
        ..root.clone()
    };
    Browser::new(&server).sign_in(&server, &renewed).await;
    let mut stale = Browser::new(&server);
    let csrf = stale.get("/admin/signin").await.field("csrf");
    let code = server.totp(&root);
    stale
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "root"),
                ("password", "password-1"),
                ("code", &code),
            ],
        )
        .await
        .assert_status(401);
    browser.get(&path_of(&link.url)).await.assert_status(404);
}

#[tokio::test]
async fn bad_setup_links_are_throttled() {
    let server = TestServer::start().await;
    let mut browser = Browser::new(&server);
    for _ in 0..4 {
        browser
            .get("/admin/setup?token=nonsense")
            .await
            .assert_status(404);
    }
    browser
        .get("/admin/setup?token=nonsense")
        .await
        .assert_status(429);
}

#[tokio::test]
async fn static_assets_and_page_headers() {
    let server = TestServer::start().await;
    let mut browser = Browser::new(&server);
    let css_url = halo_server::web::css_url();
    let hash = css_url.strip_prefix("/admin/static/admin.css?v=").unwrap();
    assert_eq!(hash.len(), 16, "a content hash, not the version");
    let css = browser.get(css_url).await;
    css.assert_status(200);
    assert_eq!(css.headers["content-type"], "text/css; charset=utf-8");
    assert_eq!(
        css.headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    browser
        .get("/admin/static/nothing.js")
        .await
        .assert_status(404);

    let page = browser.get("/admin/signin").await;
    page.assert_status(200)
        .assert_contains(&format!("<link rel=\"stylesheet\" href=\"{css_url}\">"));
    // Plain full-page forms: no htmx boosting, and no script at all on public pages.
    assert!(!page.body.contains("hx-boost"));
    assert!(!page.body.contains("<script"));
    assert_eq!(page.headers["cache-control"], "no-store");
    assert_eq!(page.headers["x-frame-options"], "DENY");
    assert_eq!(page.headers["referrer-policy"], "no-referrer");
    assert!(page.headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("frame-ancestors 'none'"));
    assert!(page.headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("img-src 'self';"));
    assert_eq!(page.headers["halo-api"], "4.0");
    assert!(field(&page.body, "csrf").is_some());

    browser
        .get("/admin/no-such-page")
        .await
        .assert_status(404)
        .assert_contains("There is no page here.");
}
