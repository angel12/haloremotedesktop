//! HTML snapshot tests: every page template rendered with fixed data and
//! compared with its golden file in `tests/snapshots/<name>.html`.
//!
//! After an intended change to a page, regenerate the files with
//! `HALO_UPDATE_SNAPSHOTS=1 cargo test -p halo-server --lib web::snapshots`
//! and review the diff.

use std::path::PathBuf;

use askama::Template;
use halo_server_auth::TotpSecret;

use super::qr::TotpView;
use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
use super::MessagePage;

/// Set to `1` to rewrite the golden files instead of comparing.
const UPDATE_ENV: &str = "HALO_UPDATE_SNAPSHOTS";

fn snapshot_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.html"))
}

/// Renders `template` and compares it with `tests/snapshots/<name>.html`.
pub(crate) fn assert_snapshot(name: &str, template: &impl Template) {
    let html = template.render().expect("template renders");
    let path = snapshot_path(name);
    if std::env::var(UPDATE_ENV).is_ok_and(|v| v == "1") {
        std::fs::write(&path, &html).expect("write snapshot");
        return;
    }
    let golden = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "no snapshot {}; run with {UPDATE_ENV}=1 to create it",
            path.display()
        )
    });
    if golden != html {
        let line = golden
            .lines()
            .zip(html.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| golden.lines().count().min(html.lines().count()));
        panic!(
            "{name}.html differs from the rendered page at line {}:\n  golden: {:?}\n  now:    {:?}\n\
             If the change is intended, rerun with {UPDATE_ENV}=1 and review the diff.",
            line + 1,
            golden.lines().nth(line).unwrap_or(""),
            html.lines().nth(line).unwrap_or(""),
        );
    }
}

/// A fixed TOTP secret, so the QR code and key are stable.
pub(crate) fn fixed_totp(username: &str) -> TotpView {
    let secret = TotpSecret::from_bytes((1..=20).collect()).expect("valid secret");
    TotpView::new(username, &secret)
}

pub(crate) const CSRF: &str = "csrf-token-for-snapshots";

#[test]
fn signin() {
    assert_snapshot(
        "signin",
        &SignInPage {
            csrf: CSRF.into(),
            username: String::new(),
            error: None,
        },
    );
    assert_snapshot(
        "signin_error",
        &SignInPage {
            csrf: CSRF.into(),
            username: "root<script>".into(),
            error: Some("Wrong username, password or code.".into()),
        },
    );
}

#[test]
fn setup_first_admin() {
    assert_snapshot(
        "setup_first_admin",
        &SetupPage {
            first_admin: true,
            username: String::new(),
            token: "setup-token".into(),
            csrf: CSRF.into(),
            totp: fixed_totp("admin"),
            error: None,
        },
    );
}

#[test]
fn setup_reset_admin() {
    assert_snapshot(
        "setup_reset_admin",
        &SetupPage {
            first_admin: false,
            username: "root".into(),
            token: "reset-token".into(),
            csrf: CSRF.into(),
            totp: fixed_totp("root"),
            error: Some("That code is wrong; check the time on your phone.".into()),
        },
    );
}

#[test]
fn setup_done() {
    assert_snapshot(
        "setup_done",
        &MessagePage {
            title: "Admin created",
            message: SETUP_DONE,
            link: Some(("/admin/signin", "Sign in")),
        },
    );
    assert_snapshot(
        "setup_done_reset",
        &MessagePage {
            title: "Admin reset",
            message: RESET_DONE,
            link: Some(("/admin/signin", "Sign in")),
        },
    );
}

#[test]
fn message() {
    assert_snapshot(
        "message",
        &MessagePage {
            title: "Link not valid",
            message: "This link is invalid, used or expired. Ask an admin for a new one.",
            link: Some(("/admin", "Go to the admin")),
        },
    );
}
