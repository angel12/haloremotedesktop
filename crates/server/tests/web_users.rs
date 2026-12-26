//! Web admin: the Users page and the public invite page, end to end
//! against the in-process server.

mod common;

use common::browser::Browser;
use common::{client, create_vault_response, sign_in};
use halo_server::admin;
use halo_server::testing::{wrong_totp, TestServer, TestUser};
use halo_server_api::SignInResponse;
use halo_server_auth::{totp_at, TotpSecret};
use uuid::Uuid;

const URL: &str = "public_url = \"https://halo.example.com\"";

fn path_of(url: &str) -> String {
    url.split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
        .unwrap()
}

/// The invite URL shown in the page's link box.
fn shown_link(body: &str) -> String {
    let start = body.find("data-copy=\"").unwrap() + "data-copy=\"".len();
    body[start..start + body[start..].find('"').unwrap()].to_string()
}

fn code_for(server: &TestServer, secret: &str) -> String {
    let secret = TotpSecret::from_base32(secret).unwrap();
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), server.state.now() as u64)
    )
}

async fn user_id(server: &TestServer, name: &str) -> Uuid {
    admin::list_users(&server.state)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.user.username == name)
        .unwrap()
        .user
        .id
}

async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(server);
    browser.sign_in(server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    (root, browser, csrf)
}

async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
    let id = Uuid::new_v4();
    let resp = create_vault_response(server, session, id).await;
    assert_eq!(resp.status(), 201);
    id
}

/// Completes an invite in a fresh browser; returns the user.
async fn accept_invite(server: &TestServer, link: &str, name: &str) -> TestUser {
    let mut guest = Browser::new(server);
    let page = guest.get(&path_of(link)).await;
    page.assert_status(200)
        .assert_contains(&format!("<h1>Welcome, {name}</h1>"));
    let (csrf, secret) = (page.field("csrf"), page.field("secret"));
    let code = code_for(server, &secret);
    let page = guest
        .submit(
            &path_of(link),
            &[
                ("csrf", &csrf),
                ("password", "password-7"),
                ("confirm", "password-7"),
                ("secret", &secret),
                ("code", &code),
            ],
        )
        .await;
    page.assert_status(200)
        .assert_contains("<h1>You're all set</h1>");
    TestUser {
        id: user_id(server, name).await,
        username: name.into(),
        password: "password-7".into(),
        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
    }
}

#[tokio::test]
async fn adding_a_user_shows_an_invite_link_that_works_end_to_end() {
    let server = TestServer::start_with_config(URL).await;
    let (_, mut admin_browser, csrf) = signed_in_admin(&server).await;
    let page = admin_browser
        .post("/admin/users", &[("csrf", &csrf), ("username", " ada ")])
        .await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/users");
    let page = admin_browser.get("/admin/users").await;
    page.assert_status(200)
        .assert_contains("<strong>Added ada.</strong>")
        .assert_contains("<button type=\"button\" class=\"secondary\" data-copy=\"https://halo.example.com/invite/")
        .assert_contains(halo_server::web::js_url());
    assert!(!page.body.contains("hx-on"));
    // Full page loads (no htmx), and risky actions ask first via admin.js.
    assert!(!page.body.contains("hx-boost") && !page.body.contains("htmx"));
    assert!(page.body.contains(
        "data-confirm=\"Make ada an admin? Admins manage every user, device and vault.\""
    ));
    let script = admin_browser.get(halo_server::web::js_url()).await;
    script
        .assert_status(200)
        .assert_contains("button[data-copy]")
        .assert_contains("form[data-confirm]");
    assert_eq!(
        script.headers["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert!(!page.headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("unsafe-eval"));
    let link = shown_link(&page.body);
    assert!(link.starts_with("https://halo.example.com/invite/"));
    assert!(page.body.contains("<td>Invite pending</td>"));
    // Shown once: a refresh shows the table without the link and adds no one.
    let page = admin_browser.get("/admin/users").await;
    assert!(!page.body.contains("data-copy="));
    assert_eq!(admin::list_users(&server.state).await.unwrap().len(), 2);

    // The invited user's page: mismatched passwords and a wrong code keep
    // the same key on offer.
    let mut guest = Browser::new(&server);
    let page = guest.get(&path_of(&link)).await;
    page.assert_status(200)
        .assert_contains("<h1>Welcome, ada</h1>")
        .assert_contains("on https://halo.example.com.")
        .assert_contains("<svg xmlns=");
    let (csrf_g, secret) = (page.field("csrf"), page.field("secret"));
    let code = code_for(&server, &secret);
    let wrong = wrong_totp(
        TotpSecret::from_base32(&secret).unwrap().as_bytes(),
        server.state.now(),
    );
    let form = |confirm: &str, code: &str| {
        vec![
            ("csrf", csrf_g.clone()),
            ("password", "password-7".to_string()),
            ("confirm", confirm.to_string()),
            ("secret", secret.clone()),
            ("code", code.to_string()),
        ]
    };
    guest
        .post_owned(&path_of(&link), &form("password-8", &code))
        .await
        .assert_status(400)
        .assert_contains("The passwords don&#39;t match.");
    let page = guest
        .post_owned(&path_of(&link), &form("password-7", &wrong))
        .await;
    page.assert_status(400)
        .assert_contains("That code is wrong");
    assert_eq!(page.field("secret"), secret);
    // CSRF applies here too.
    let mut no_cookie = Browser::new(&server);
    no_cookie
        .post_owned(&path_of(&link), &form("password-7", &code))
        .await
        .assert_status(403);

    let page = guest
        .post_owned(&path_of(&link), &form("password-7", &code))
        .await;
    page.assert_status(303);
    assert_eq!(page.location(), "/invite/done?user=ada");
    let page = guest.get(page.location()).await;
    page.assert_status(200)
        .assert_contains("<h1>You're all set</h1>")
        .assert_contains("sign in with the next one it shows")
        .assert_contains("<code>https://halo.example.com</code>")
        .assert_contains("<code>ada</code>")
        .assert_contains("href=\"halo://server?url=https%3A%2F%2Fhalo.example.com&amp;user=ada\"");
    // The link is used up.
    guest
        .get(&path_of(&link))
        .await
        .assert_status(404)
        .assert_contains("This link is invalid, used or expired.");

    // The new account signs in from the app, with the next code.
    let ada = TestUser {
        id: user_id(&server, "ada").await,
        username: "ada".into(),
        password: "password-7".into(),
        totp_secret: TotpSecret::from_base32(&secret).unwrap(),
    };
    sign_in(&server, &ada).await;
    let page = admin_browser.get("/admin/users").await;
    let ada_row = page.row(&format!("user-{}", ada.id));
    assert!(ada_row.contains("<td>Active</td>"), "{ada_row}");
}

#[tokio::test]
async fn bad_input_is_shown_on_the_page() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    browser
        .submit(
            "/admin/users",
            &[("csrf", &csrf), ("username", "has space")],
        )
        .await
        .assert_status(200)
        .assert_contains("<div class=\"error\" role=\"alert\">Usernames are 1–64 letters")
        .assert_contains("value=\"has space\"");
    browser
        .submit("/admin/users", &[("csrf", &csrf), ("username", "ROOT")])
        .await
        .assert_status(200)
        .assert_contains("That username is taken.");
    browser
        .submit("/admin/users/not-a-uuid/disable", &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("No such user.");
    let unknown = format!("/admin/users/{}/disable", Uuid::new_v4());
    browser
        .submit(&unknown, &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("No such user.");
}

#[tokio::test]
async fn user_actions_need_a_session_and_the_csrf_token() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let (ada, _) = admin::create_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "ada",
        false,
    )
    .await
    .unwrap();
    let path = format!("/admin/users/{}/make-admin", ada.id);
    let paths = [
        "/admin/users".to_string(),
        path.clone(),
        format!("/admin/users/{}/disable", ada.id),
        format!("/admin/users/{}/invite", ada.id),
        format!("/admin/users/{}/sign-out", ada.id),
        format!("/admin/users/{}/delete", ada.id),
    ];
    for path in &paths {
        browser
            .post(path, &[("username", "x")])
            .await
            .assert_status(403);
        browser
            .post(path, &[("csrf", "wrong"), ("username", "x")])
            .await
            .assert_status(403);
        let mut anonymous = Browser::new(&server);
        let page = anonymous
            .post(path, &[("csrf", &csrf), ("username", "x")])
            .await;
        page.assert_status(303);
        assert_eq!(page.location(), "/admin/signin");
    }
    let users = admin::list_users(&server.state).await.unwrap();
    assert_eq!(users.len(), 2, "nothing was added or deleted");
    assert!(users.iter().all(|s| !s.user.disabled));
    assert!(!users
        .iter()
        .any(|s| s.user.username == "ada" && s.user.is_admin));

    browser
        .submit(&path, &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("ada is now an admin.");
}

#[tokio::test]
async fn admins_cannot_lock_themselves_out() {
    let server = TestServer::start().await;
    let (root, mut browser, csrf) = signed_in_admin(&server).await;
    // A second admin, so the last-admin rule isn't what refuses these.
    let ada = server.add_admin("ada", "password-2").await;
    let page = browser.get("/admin/users").await;
    for action in ["invite", "disable", "remove-admin"] {
        assert!(
            !page
                .body
                .contains(&format!("action=\"/admin/users/{}/{action}\"", root.id)),
            "no {action} button on your own row"
        );
        assert!(
            page.body
                .contains(&format!("action=\"/admin/users/{}/{action}\"", ada.id)),
            "{action} offered for others"
        );
    }
    page.assert_not_contains(&format!(r#"href="/admin/users/{}/delete""#, root.id))
        .assert_contains(&format!(r#"href="/admin/users/{}/delete""#, ada.id));
    assert!(page.body.contains("(you)"));
    for action in ["invite", "disable", "remove-admin", "delete"] {
        browser
            .submit(
                &format!("/admin/users/{}/{action}", root.id),
                &[("csrf", &csrf), ("vaults", "keep")],
            )
            .await
            .assert_status(200)
            .assert_contains("You can&#39;t do that to your own account here; ask another admin.");
    }
    browser
        .get(&format!("/admin/users/{}/delete", root.id))
        .await
        .assert_status(303);
    let me = admin::list_users(&server.state)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.user.id == root.id)
        .unwrap();
    assert!(me.user.is_admin && !me.user.disabled && me.user.has_password);
    // Signing yourself out of your devices is fine.
    browser
        .submit(
            &format!("/admin/users/{}/sign-out", root.id),
            &[("csrf", &csrf)],
        )
        .await
        .assert_contains("Signed root out of 0 devices.");
}

#[tokio::test]
async fn reissuing_the_last_enabled_admins_invite_is_refused() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    assert!(matches!(
        admin::reissue_invite(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id
        )
        .await,
        Err(admin::AdminError::LastAdmin)
    ));
    // A disabled second admin doesn't count.
    let ada = server.add_admin("ada", "password-2").await;
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        true,
    )
    .await
    .unwrap();
    assert!(matches!(
        admin::reissue_invite(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id
        )
        .await,
        Err(admin::AdminError::LastAdmin)
    ));
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        false,
    )
    .await
    .unwrap();
    admin::reissue_invite(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        root.id,
    )
    .await
    .unwrap();
    // ada, now the only admin with a password, can still re-issue others'.
    let bob = server.add_user("bob", "password-3").await;
    admin::reissue_invite(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        bob.id,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn individual_actions_do_not_load_unrelated_user_rows() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    // An unreadable timestamp makes any accidental full list lookup fail.
    server
        .state
        .db()
        .run(move |conn| {
            conn.execute(
                "UPDATE users SET created_at = 'invalid' WHERE id = ?1",
                [bob.id],
            )?;
            Ok::<_, halo_server::StoreError>(())
        })
        .await
        .unwrap();
    assert!(admin::list_users(&server.state).await.is_err());
    let base = format!("/admin/users/{}", ada.id);
    browser
        .get(&format!("{base}/delete"))
        .await
        .assert_status(200);
    browser
        .post(&format!("{base}/disable"), &[("csrf", &csrf)])
        .await
        .assert_status(303);
    let user = server
        .state
        .db()
        .run(move |conn| halo_server::store::get_user(conn, ada.id))
        .await
        .unwrap()
        .unwrap();
    assert!(user.disabled);
}

#[tokio::test]
async fn disable_enable_sign_out_and_reissue() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;
    let base = format!("/admin/users/{}", ada.id);

    browser
        .submit(&format!("{base}/disable"), &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("Disabled ada.")
        .assert_contains("<td>Disabled</td>")
        .assert_contains(&format!("action=\"{base}/enable\""));
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401, "a disabled user's token stops working");
    browser
        .submit(&format!("{base}/enable"), &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("Enabled ada.");

    browser
        .submit(&format!("{base}/sign-out"), &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("Signed ada out of 1 device.");
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);

    let page = browser
        .submit(&format!("{base}/invite"), &[("csrf", &csrf)])
        .await;
    page.assert_status(200)
        .assert_contains("<strong>New invite for ada.</strong>")
        .assert_contains("<td>Invite pending</td>");
    let renewed = accept_invite(&server, &shown_link(&page.body), "ada").await;
    sign_in(&server, &renewed).await;
}

#[tokio::test]
async fn deleting_a_user_asks_about_their_vaults() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-2").await;
    let bob = server.add_user("bob", "password-3").await;
    let cy = server.add_user("cy", "password-4").await;
    let ada_vault = new_vault(&server, &sign_in(&server, &ada).await).await;
    let bob_vault = new_vault(&server, &sign_in(&server, &bob).await).await;
    let live = || async {
        admin::list_vaults(&server.state)
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.id)
            .collect::<Vec<_>>()
    };

    let page = browser
        .get(&format!("/admin/users/{}/delete", ada.id))
        .await;
    page.assert_status(200)
        .assert_contains("<h1>Delete ada</h1>")
        .assert_contains("ada is the only member of 1 vault.")
        .assert_contains("value=\"delete\"")
        .assert_contains("value=\"keep\"");
    // No choice: asked again, nothing deleted.
    browser
        .submit(
            &format!("/admin/users/{}/delete", ada.id),
            &[("csrf", &csrf)],
        )
        .await
        .assert_status(200)
        .assert_contains("Choose what happens to their vaults.");
    browser
        .submit(
            &format!("/admin/users/{}/delete", ada.id),
            &[("csrf", &csrf), ("vaults", "delete")],
        )
        .await
        .assert_status(200)
        .assert_contains("Deleted ada.");
    assert!(!live().await.contains(&ada_vault));

    browser
        .submit(
            &format!("/admin/users/{}/delete", bob.id),
            &[("csrf", &csrf), ("vaults", "keep")],
        )
        .await
        .assert_status(200)
        .assert_contains("Deleted bob.");
    assert!(live().await.contains(&bob_vault));

    // A user without vaults isn't asked.
    let page = browser.get(&format!("/admin/users/{}/delete", cy.id)).await;
    assert!(!page.body.contains("value=\"keep\""));
    browser
        .submit(
            &format!("/admin/users/{}/delete", cy.id),
            &[("csrf", &csrf)],
        )
        .await
        .assert_status(200)
        .assert_contains("Deleted cy.");
    let names: Vec<String> = admin::list_users(&server.state)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.user.username)
        .collect();
    assert_eq!(names, ["root"]);
}

#[tokio::test]
async fn bad_invite_links_are_refused_and_throttled() {
    let server = TestServer::start().await;
    let mut guest = Browser::new(&server);
    for _ in 0..4 {
        guest
            .get("/invite/not-a-real-token")
            .await
            .assert_status(404)
            .assert_contains("This link is invalid, used or expired.");
    }
    guest
        .get("/invite/not-a-real-token")
        .await
        .assert_status(429);
    // The JSON API's invite lookup is a different route.
    let resp = client()
        .get(server.api("/invite/not-a-real-token"))
        .send()
        .await
        .unwrap();
    assert_ne!(resp.headers()["content-type"], "text/html; charset=utf-8");
}
