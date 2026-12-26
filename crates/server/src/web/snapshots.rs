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
use uuid::Uuid;

use super::audit::{AuditPage, EventRow, GroupOption, EVENT_GROUPS};
use super::devices::{DeviceRow, DevicesPage};
use super::invite::{InviteDonePage, InvitePage};
use super::ldap::{CertView, FormView, LdapPage, ReportView, StepView, SyncView, TestUserView};
use super::recovery::RecoveryPage;
use super::rules::{RuleRowView, RuleView, RulesPage};
use super::settings::{BackupView, SettingsPage};
use super::setup::{SetupPage, SignInEnrolPage, SignInPage, RESET_DONE, SETUP_DONE};
use super::users::{
    CandidateView, DeletePage, DirectoryAdd, LinkView, RequestView, UserPage, UserRow,
    UserVaultRow, UsersPage,
};
use super::vaults::{MemberView, VaultPage, VaultRow, VaultsPage};
use super::{MessagePage, Nav};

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

/// A fixed id: `0000000n-0000-4000-8000-00000000000n`.
pub(crate) fn id(n: u8) -> Uuid {
    Uuid::parse_str(&format!("0000000{n}-0000-4000-8000-00000000000{n}")).expect("uuid")
}

pub(crate) fn nav(active: &'static str) -> Nav {
    Nav {
        active,
        username: "root".into(),
        csrf: CSRF.into(),
        notice: None,
        error: None,
    }
}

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
fn signin_enrol() {
    assert_snapshot(
        "signin_enrol",
        &SignInEnrolPage {
            csrf: CSRF.into(),
            username: "dana".into(),
            token: "enrol-token".into(),
            totp: fixed_totp("dana"),
            error: None,
        },
    );
    assert_snapshot(
        "signin_enrol_error",
        &SignInEnrolPage {
            csrf: CSRF.into(),
            username: "dana".into(),
            token: "enrol-token".into(),
            totp: fixed_totp("dana"),
            error: Some("That code is wrong; check the time on your phone.".into()),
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

fn user_rows() -> Vec<UserRow> {
    vec![
        UserRow {
            id: id(1),
            username: "ada".into(),
            is_admin: false,
            disabled: false,
            status: "Invite pending",
            source: "Local",
            directory: false,
            disabled_by_directory: false,
            gone: false,
            admin_from_directory: false,
            is_self: false,
            devices: 0,
            vaults: 0,
            created: "2023-11-14 22:13 UTC".into(),
            recovery_badge: Some("Recovery admin (waiting)"),
            recovery_requested: true,
            keys_reset: false,
        },
        UserRow {
            id: id(2),
            username: "bob\"<script>'".into(),
            is_admin: false,
            disabled: true,
            status: "Disabled",
            source: "Local",
            directory: false,
            disabled_by_directory: false,
            gone: false,
            admin_from_directory: false,
            is_self: false,
            devices: 2,
            vaults: 1,
            created: "2023-11-15 08:00 UTC".into(),
            recovery_badge: None,
            recovery_requested: false,
            keys_reset: true,
        },
        UserRow {
            id: id(3),
            username: "root".into(),
            is_admin: true,
            disabled: false,
            status: "Active",
            source: "Local",
            directory: false,
            disabled_by_directory: false,
            gone: false,
            admin_from_directory: false,
            is_self: true,
            devices: 1,
            vaults: 3,
            created: "2023-11-14 22:00 UTC".into(),
            recovery_badge: Some("Recovery admin"),
            recovery_requested: false,
            keys_reset: false,
        },
    ]
}

#[test]
fn users() {
    assert_snapshot(
        "users",
        &UsersPage {
            nav: nav("users"),
            rows: user_rows(),
            link: None,
            new_username: String::new(),
            directory_add: None,
            admin_group: String::new(),
        },
    );
    assert_snapshot(
        "users_invite_link",
        &UsersPage {
            nav: nav("users"),
            rows: user_rows(),
            link: Some(LinkView {
                title: "Added ada.".into(),
                username: "ada".into(),
                url: "https://halo.example.com/invite/invite-token".into(),
                expires: Some("2023-11-21 22:13 UTC".into()),
            }),
            new_username: String::new(),
            directory_add: None,
            admin_group: String::new(),
        },
    );
    let mut error_nav = nav("users");
    error_nav.error = Some("The server must keep at least one admin.".into());
    assert_snapshot(
        "users_error",
        &UsersPage {
            nav: error_nav,
            rows: user_rows(),
            link: None,
            new_username: "has space".into(),
            directory_add: None,
            admin_group: String::new(),
        },
    );
}

fn directory_rows() -> Vec<UserRow> {
    let row = |n: u8, name: &str| UserRow {
        id: id(n),
        username: name.into(),
        is_admin: false,
        disabled: false,
        status: "Active",
        source: "LDAP",
        directory: true,
        disabled_by_directory: false,
        gone: false,
        admin_from_directory: false,
        is_self: false,
        devices: 1,
        vaults: 2,
        created: "2023-11-15 08:00 UTC".into(),
        recovery_badge: None,
        recovery_requested: false,
        keys_reset: false,
    };
    let mut rows = user_rows();
    rows.push(row(4, "dana"));
    rows.push(UserRow {
        disabled: true,
        status: "Disabled",
        disabled_by_directory: true,
        ..row(5, "eli")
    });
    rows.push(UserRow {
        gone: true,
        ..row(6, "fay<b>")
    });
    rows.push(UserRow {
        is_admin: true,
        admin_from_directory: true,
        ..row(7, "gus")
    });
    rows
}

#[test]
fn users_with_directory_users() {
    let page = |directory_add| UsersPage {
        nav: nav("users"),
        rows: directory_rows(),
        link: None,
        new_username: String::new(),
        directory_add,
        admin_group: "cn=halo-admins,ou=groups,dc=halo,dc=test".into(),
    };
    assert_snapshot("users_directory", &page(None));
    assert_snapshot(
        "users_directory_search",
        &page(Some(DirectoryAdd {
            query: "d".into(),
            searched: true,
            results: vec![
                CandidateView {
                    username: "dana".into(),
                    dn: "cn=dana,ou=people,dc=halo,dc=test".into(),
                    note: Some("Already added"),
                },
                CandidateView {
                    username: "dee<script>".into(),
                    dn: "cn=dee,ou=people,dc=halo,dc=test".into(),
                    note: None,
                },
            ],
            error: None,
        })),
    );
    assert_snapshot(
        "users_directory_search_error",
        &page(Some(DirectoryAdd {
            query: "d".into(),
            searched: true,
            results: Vec::new(),
            error: Some("Can't reach the directory: connection refused.".into()),
        })),
    );
    assert_snapshot("users_directory_form", &page(Some(DirectoryAdd::default())));
}

#[test]
fn user_delete() {
    assert_snapshot(
        "user_delete",
        &DeletePage {
            nav: nav("users"),
            id: id(2),
            username: "bob".into(),
            solo_vaults: 1,
            last_holder: false,
        },
    );
    assert_snapshot(
        "user_delete_no_vaults",
        &DeletePage {
            nav: nav("users"),
            id: id(1),
            username: "ada".into(),
            solo_vaults: 0,
            last_holder: false,
        },
    );
    assert_snapshot(
        "user_delete_last_holder",
        &DeletePage {
            nav: nav("users"),
            id: id(1),
            username: "ada".into(),
            solo_vaults: 0,
            last_holder: true,
        },
    );
}

#[test]
fn invite() {
    assert_snapshot(
        "invite",
        &InvitePage {
            username: "ada".into(),
            server: "https://halo.example.com".into(),
            token: "invite-token".into(),
            csrf: CSRF.into(),
            totp: fixed_totp("ada"),
            error: None,
        },
    );
    assert_snapshot(
        "invite_done",
        &InviteDonePage {
            username: "ada@home".into(),
            server: "https://halo.example.com".into(),
        },
    );
}

#[test]
fn hostile_names_are_escaped_in_text_and_attributes() {
    let html = UsersPage {
        nav: nav("users"),
        rows: user_rows(),
        link: None,
        new_username: "x\" onfocus=\"alert(1)".into(),
        directory_add: None,
        admin_group: String::new(),
    }
    .render()
    .expect("renders");
    assert!(!html.contains("bob\"<script>'"));
    assert!(!html.contains("<script>"));
    assert!(html.contains("data-confirm=\"Make bob&#34;&#60;script&#62;&#39; an admin?"));
    assert!(html.contains("value=\"x&#34; onfocus=&#34;alert(1)\""));
}

#[test]
fn devices() {
    let rows = vec![
        DeviceRow {
            id: id(4),
            username: "ada".into(),
            name: "Ada's MacBook".into(),
            platform: "macOS".into(),
            created: "2023-11-14 22:13 UTC".into(),
            last_seen: "2023-11-15 09:30 UTC".into(),
            last_ip: "198.51.100.7".into(),
            revoked: None,
        },
        DeviceRow {
            id: id(5),
            username: "bob".into(),
            name: "iPhone".into(),
            platform: "iOS".into(),
            created: "2023-11-14 22:20 UTC".into(),
            last_seen: "2023-11-14 22:20 UTC".into(),
            last_ip: "–".into(),
            revoked: Some("2023-11-15 10:00 UTC".into()),
        },
    ];
    let mut done = nav("devices");
    done.notice = Some("Device revoked.".into());
    assert_snapshot("devices", &DevicesPage { nav: done, rows });
    assert_snapshot(
        "devices_empty",
        &DevicesPage {
            nav: nav("devices"),
            rows: Vec::new(),
        },
    );
}

#[test]
fn vaults() {
    let rows = vec![
        VaultRow {
            id: id(6),
            owner: Some("ada".into()),
            short_id: "00000006".into(),
            members: 3,
            records: 42,
            size: "18.3 KiB".into(),
            last_change: "2023-11-15 09:30 UTC".into(),
            recoverable: "On",
        },
        VaultRow {
            id: id(7),
            owner: None,
            short_id: "00000007".into(),
            members: 0,
            records: 0,
            size: "0 B".into(),
            last_change: "never".into(),
            recoverable: "Not set",
        },
        VaultRow {
            id: id(8),
            owner: Some("bob".into()),
            short_id: "00000008".into(),
            members: 2,
            records: 5,
            size: "2.0 KiB".into(),
            last_change: "2023-11-15 10:00 UTC".into(),
            recoverable: "Off",
        },
    ];
    let mut error = nav("vaults");
    error.error = Some("Type the vault's id, 00000006, to delete it.".into());
    assert_snapshot("vaults", &VaultsPage { nav: error, rows });
    assert_snapshot(
        "vaults_empty",
        &VaultsPage {
            nav: nav("vaults"),
            rows: Vec::new(),
        },
    );
}

fn member(n: u8, name: &str, role: &'static str, scope: &str, removed: bool) -> MemberView {
    MemberView {
        user_id: id(n),
        username: name.into(),
        role,
        scope: scope.into(),
        added: "2023-11-14 22:13 UTC".into(),
        admin_removed: removed,
        via: String::new(),
    }
}

#[test]
fn vault() {
    let page = |rotation_due: Option<&str>, members| VaultPage {
        nav: nav("vaults"),
        id: id(6),
        short_id: "00000006".into(),
        owner: Some("ada".into()),
        created: "2023-11-14 22:13 UTC".into(),
        rotation_due: rotation_due.map(str::to_string),
        log_entries: 4,
        members,
        rules: Vec::new(),
        recoverable: "On",
        no_manager: false,
    };
    assert_snapshot(
        "vault",
        &page(
            None,
            vec![
                member(1, "ada", "Manager", "All", false),
                member(2, "bob", "Editor", "3 of 12 credentials", false),
                member(3, "cy", "Viewer", "None", false),
            ],
        ),
    );
    let mut stuck = page(
        Some("2023-11-16 08:00 UTC"),
        vec![
            member(1, "ada", "Manager", "All", true),
            member(2, "bob", "Editor", "All", false),
        ],
    );
    stuck.recoverable = "Off";
    stuck.no_manager = true;
    assert_snapshot("vault_no_manager", &stuck);
    assert_snapshot(
        "vault_rotation_pending",
        &page(
            Some("2023-11-16 08:00 UTC"),
            vec![
                member(1, "ada", "Manager", "All", false),
                member(2, "bob<b>", "Editor", "All", true),
                member(3, "(deleted user)", "Viewer", "None", true),
            ],
        ),
    );
}

fn rule_view(n: u8, group: &str, role: &'static str, scope: &str, removed: bool) -> RuleView {
    RuleView {
        rule_id: id(n),
        group_name: group.into(),
        group_dn: format!("cn={group},ou=groups,dc=halo,dc=test"),
        role,
        scope: scope.into(),
        matching_users: 3,
        members: if removed {
            "None".into()
        } else {
            "dana, eli".into()
        },
        admin_removed: removed,
    }
}

#[test]
fn vault_with_rules() {
    let mut dana = member(2, "dana", "Editor", "All", false);
    dana.via = "halo-ops".into();
    let mut eli = member(3, "eli", "Viewer", "None", false);
    eli.via = "halo-ops, halo-<b>".into();
    assert_snapshot(
        "vault_rules",
        &VaultPage {
            nav: nav("vaults"),
            id: id(6),
            short_id: "00000006".into(),
            owner: Some("ada".into()),
            created: "2023-11-14 22:13 UTC".into(),
            rotation_due: None,
            log_entries: 6,
            recoverable: "Not set",
            no_manager: false,
            members: vec![member(1, "ada", "Manager", "All", false), dana, eli],
            rules: vec![
                rule_view(1, "halo-ops", "Editor", "All", false),
                rule_view(2, "halo-<b>", "Viewer", "2 credentials", false),
                rule_view(3, "old-group", "Viewer", "None", true),
            ],
        },
    );
}

#[test]
fn rules() {
    let row = |vault: u8, owner: Option<&str>, rule| RuleRowView {
        vault_id: id(vault),
        short_id: format!("0000000{vault}"),
        owner: owner.map(str::to_string),
        rule,
    };
    assert_snapshot(
        "rules",
        &RulesPage {
            nav: nav("rules"),
            rows: vec![
                row(
                    6,
                    Some("ada"),
                    rule_view(1, "halo-ops", "Editor", "All", false),
                ),
                row(
                    6,
                    Some("ada"),
                    rule_view(2, "halo-<b>", "Viewer", "1 credential", false),
                ),
                row(7, None, rule_view(1, "old-group", "Viewer", "None", true)),
            ],
        },
    );
    assert_snapshot(
        "rules_empty",
        &RulesPage {
            nav: nav("rules"),
            rows: Vec::new(),
        },
    );
}

#[test]
fn user() {
    let page = |fingerprint: Option<&str>, vaults| UserPage {
        nav: nav("users"),
        id: id(2),
        username: "bob".into(),
        status: "Active",
        source: "Local",
        directory: false,
        disabled: false,
        disabled_by_directory: false,
        gone: false,
        admin_from_directory: false,
        is_self: false,
        is_admin: false,
        admin_group: String::new(),
        created: "2023-11-14 22:13 UTC".into(),
        vaults,
        fingerprint: fingerprint.map(str::to_string),
        recovery_badge: None,
        last_holder: false,
        keys_reset: false,
        request: None,
        can_approve: true,
    };
    assert_snapshot(
        "user",
        &page(
            Some("12345 67890 01234 56789 00042 99999"),
            vec![
                UserVaultRow {
                    id: id(6),
                    short_id: "00000006".into(),
                    role: "Manager",
                },
                UserVaultRow {
                    id: id(7),
                    short_id: "00000007".into(),
                    role: "Viewer",
                },
            ],
        ),
    );
    assert_snapshot("user_no_keys", &page(None, Vec::new()));
    for (name, badge, last_holder) in [
        ("user_recovery_admin", "Recovery admin", false),
        ("user_recovery_admin_last_holder", "Recovery admin", true),
        (
            "user_recovery_admin_waiting",
            "Recovery admin (waiting)",
            false,
        ),
    ] {
        assert_snapshot(
            name,
            &UserPage {
                recovery_badge: Some(badge),
                last_holder,
                ..page(Some("12345 67890 01234 56789 00042 99999"), Vec::new())
            },
        );
    }

    let request = RequestView {
        id: id(9),
        created: "2023-11-15 08:00 UTC".into(),
        expires: "2023-11-22 08:00 UTC".into(),
        device: "Bob's <iPhone>".into(),
        ip: Some("192.0.2.7".into()),
        fingerprint: "11111 22222 33333 44444 55555 66666".into(),
    };
    assert_snapshot(
        "user_recovery_requested",
        &UserPage {
            request: Some(request.clone()),
            ..page(Some("12345 67890 01234 56789 00042 99999"), Vec::new())
        },
    );
    assert_snapshot(
        "user_recovery_requested_with_key",
        &UserPage {
            request: Some(RequestView {
                ip: None,
                ..request
            }),
            can_approve: false,
            ..page(Some("12345 67890 01234 56789 00042 99999"), Vec::new())
        },
    );
    assert_snapshot(
        "user_keys_reset",
        &UserPage {
            keys_reset: true,
            ..page(None, Vec::new())
        },
    );

    let directory = |is_self, disabled, admin: bool| UserPage {
        nav: nav("users"),
        id: id(4),
        username: "dana".into(),
        status: if disabled { "Disabled" } else { "Active" },
        source: "LDAP",
        directory: true,
        disabled,
        disabled_by_directory: disabled,
        gone: false,
        admin_from_directory: admin,
        is_self,
        is_admin: admin,
        admin_group: "cn=halo-admins,ou=groups,dc=halo,dc=test".into(),
        created: "2023-11-14 22:13 UTC".into(),
        vaults: Vec::new(),
        fingerprint: None,
        recovery_badge: None,
        last_holder: false,
        keys_reset: false,
        request: None,
        can_approve: true,
    };
    assert_snapshot("user_directory", &directory(false, false, false));
    assert_snapshot(
        "user_directory_admin_disabled",
        &directory(false, true, true),
    );
    assert_snapshot("user_directory_self", &directory(true, false, true));
}

#[test]
fn recovery() {
    use crate::admin::{RecoveryKeySummary, RecoveryStatus};
    use crate::store::recovery::{HolderRow, HolderState};

    let holder = |n: u8, name: &str, state| HolderRow {
        user_id: id(n),
        username: name.into(),
        state,
        public: None,
        key_id: None,
    };
    assert_snapshot(
        "recovery_not_set_up",
        &RecoveryPage::new(
            nav("settings"),
            RecoveryStatus {
                key: None,
                holders: vec![holder(1, "ada", HolderState::Waiting)],
                consider_replacing: false,
                previous_key_vaults: 0,
            },
        ),
    );
    let key = RecoveryKeySummary {
        fingerprint: "12345 67890 01234 56789 00042 99999".into(),
        created_by: Some("ada".into()),
        created_at: 1_700_000_000,
    };
    assert_snapshot(
        "recovery_with_holders",
        &RecoveryPage::new(
            nav("settings"),
            RecoveryStatus {
                key: Some(key.clone()),
                holders: vec![
                    holder(1, "ada", HolderState::Confirmed),
                    holder(2, "bob<script>", HolderState::Waiting),
                ],
                consider_replacing: true,
                previous_key_vaults: 2,
            },
        ),
    );
    assert_snapshot(
        "recovery_only_break_glass",
        &RecoveryPage::new(
            nav("settings"),
            RecoveryStatus {
                key: Some(RecoveryKeySummary {
                    created_by: None,
                    ..key
                }),
                holders: Vec::new(),
                consider_replacing: false,
                previous_key_vaults: 1,
            },
        ),
    );
}

#[test]
fn settings() {
    assert_snapshot(
        "settings",
        &SettingsPage {
            nav: nav("settings"),
            access_ttl_minutes: "60".into(),
            idle_limit_days: "30".into(),
            passphrase_every_days: String::new(),
            directory_sync_minutes: "60".into(),
            audit_retention_days: "365".into(),
            backup: Some(BackupView {
                name: "halo-20231115-030000.db".into(),
                size: "96.0 KiB".into(),
                when: "2023-11-15 03:00 UTC".into(),
            }),
            backup_hour: "03".into(),
            backup_keep: 7,
        },
    );
    let mut error = nav("settings");
    error.error = Some("The re-check interval must be between 5 minutes and 24 hours.".into());
    assert_snapshot(
        "settings_error",
        &SettingsPage {
            nav: error,
            access_ttl_minutes: "4".into(),
            idle_limit_days: String::new(),
            passphrase_every_days: "14".into(),
            directory_sync_minutes: "3".into(),
            audit_retention_days: String::new(),
            backup: None,
            backup_hour: "03".into(),
            backup_keep: 7,
        },
    );
}

fn ldap_form() -> FormView {
    let s =
        halo_server_ldap::LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
    FormView::from_settings(&s)
}

fn filled_form() -> FormView {
    FormView {
        enabled: true,
        urls: "ldaps://dc1.example.com\nldaps://dc2.example.com".into(),
        bind_dn: "cn=halo,ou=service,dc=example,dc=com".into(),
        user_base: "ou=people,dc=example,dc=com".into(),
        group_base: "ou=groups,dc=example,dc=com".into(),
        required_group: "cn=halo-users,ou=groups,dc=example,dc=com".into(),
        admin_group: "cn=halo-admins,ou=groups,dc=example,dc=com".into(),
        ..ldap_form()
    }
}

fn ldap_page(form: FormView) -> LdapPage {
    LdapPage {
        nav: nav("ldap"),
        unencrypted: false,
        form,
        test_username: String::new(),
        password_stored: false,
        password_from_env: false,
        target_changed: false,
        report: None,
        sync: None,
        directory_enabled: false,
    }
}

fn step(
    symbol: &'static str,
    class: &'static str,
    name: &str,
    millis: u64,
    detail: &str,
) -> StepView {
    StepView {
        symbol,
        class,
        name: name.into(),
        millis,
        detail: detail.into(),
    }
}

fn sync_view(outcome: &'static str, message: Option<&str>) -> SyncView {
    SyncView {
        outcome,
        class: if outcome == "Ok" {
            "step-ok"
        } else {
            "step-failed"
        },
        finished: "2023-11-15 03:00 UTC".into(),
        checked: 120,
        disabled: 2,
        enabled: 1,
        gone: 3,
        pending: 0,
        removed: 0,
        message: message.map(str::to_string),
        pause: None,
    }
}

#[test]
fn ldap_empty() {
    assert_snapshot("ldap_empty", &ldap_page(ldap_form()));
}

#[test]
fn ldap_filled() {
    let mut page = ldap_page(filled_form());
    page.password_stored = true;
    page.directory_enabled = true;
    page.sync = Some(sync_view("Ok", None));
    assert_snapshot("ldap_filled", &page);
}

#[test]
fn ldap_env_password_and_plain_banner() {
    let mut page = ldap_page(FormView {
        urls: "ldap://dc1.example.com".into(),
        allow_unencrypted: true,
        ..filled_form()
    });
    page.password_from_env = true;
    page.unencrypted = true;
    page.sync = Some(sync_view("Ok", Some("The last admin was kept enabled.")));
    assert_snapshot("ldap_env_password", &page);
}

#[test]
fn ldap_test_report() {
    let mut page = ldap_page(filled_form());
    page.test_username = "dana".into();
    page.report = Some(ReportView {
        passed: true,
        steps: vec![
            step(
                "\u{2713}",
                "step-ok",
                "Connect and TLS",
                31,
                "ldaps://dc1.example.com",
            ),
            step(
                "\u{2713}",
                "step-ok",
                "Service bind",
                12,
                "bound as the service account",
            ),
            step(
                "\u{2713}",
                "step-ok",
                "User base readable",
                8,
                "found 120 entries",
            ),
            step("\u{2713}", "step-ok", "Test user", 9, "found dana"),
            step("\u{2713}", "step-ok", "Group search", 11, "3 groups"),
        ],
        certificate: Some(CertView {
            subject: "CN=dc1.example.com".into(),
            issuer: "CN=Example CA".into(),
            not_after: "2027-01-01T00:00:00Z".into(),
        }),
        test_user: Some(TestUserView {
            username: "dana".into(),
            dn: "cn=dana,ou=people,dc=example,dc=com".into(),
            allowed: true,
            admin: false,
            disabled: false,
            groups: 3,
        }),
    });
    assert_snapshot("ldap_test_pass", &page);

    let mut page = ldap_page(filled_form());
    page.nav.error = Some(
        "The connection test failed, so the directory was not enabled. Nothing was saved.".into(),
    );
    page.report = Some(ReportView {
        passed: false,
        steps: vec![
            step(
                "\u{2713}",
                "step-ok",
                "Connect and TLS",
                31,
                "ldaps://dc1.example.com",
            ),
            step(
                "\u{2717}",
                "step-failed",
                "Service bind",
                14,
                "invalid credentials",
            ),
            step(
                "\u{2013}",
                "step-skipped",
                "User base readable",
                0,
                "Skipped",
            ),
            step(
                "\u{2013}",
                "step-skipped",
                "Test user",
                0,
                "No test user given",
            ),
            step("\u{2013}", "step-skipped", "Group search", 0, "Skipped"),
        ],
        certificate: None,
        test_user: None,
    });
    assert_snapshot("ldap_test_fail", &page);
}

fn paused_sync(gone: u32, disabled: u32) -> SyncView {
    SyncView {
        gone,
        disabled,
        enabled: 0,
        pause: Some(Uuid::nil()),
        message: Some(format!(
            "{} users would be removed from Halo ({gone} gone from the directory, \
             {disabled} disabled or outside the required group).",
            gone + disabled
        )),
        ..sync_view("Paused", None)
    }
}

#[test]
fn ldap_sync_paused() {
    let mut page = ldap_page(filled_form());
    page.directory_enabled = true;
    page.password_stored = true;
    page.sync = Some(paused_sync(40, 5));
    assert_snapshot("ldap_sync_paused", &page);
    page.sync = Some(paused_sync(0, 2));
    let html = page.render().unwrap();
    assert!(html.contains("Gone from the directory: 0. Disabled or outside the required group: 2."));
    assert!(!html.contains("mark users gone"));
    let failed = crate::store::SyncStatus {
        started_at: None,
        finished_at: Some(1_700_017_200),
        outcome: crate::store::SyncOutcome::Failed,
        counts: crate::store::SyncCounts::default(),
        error: Some("directory unreachable".into()),
        paused_gone: None,
    };
    page.sync = Some(SyncView::new(&failed, None));
    assert_snapshot("ldap_sync_failed", &page);
}

fn audit_rows() -> Vec<EventRow> {
    vec![
        EventRow {
            seq: 12,
            time: "2023-11-16 22:13 UTC".into(),
            event: "vault.created".into(),
            actor: "user ada".into(),
            target: "vault".into(),
            vault: "00000001".into(),
            ip: String::new(),
            details: "{}".into(),
            hash: "ab".repeat(32),
        },
        EventRow {
            seq: 11,
            time: "2023-11-15 09:00 UTC".into(),
            event: "user.created".into(),
            actor: "admin root".into(),
            target: "user Zed, \"the\" <Great>".into(),
            vault: String::new(),
            ip: "10.0.0.7".into(),
            details: "{\n  \"is_admin\": false\n}".into(),
            hash: "cd".repeat(32),
        },
        EventRow {
            seq: 10,
            time: "2023-11-14 22:13 UTC".into(),
            event: "signin.ok".into(),
            actor: "user ada".into(),
            target: "–".into(),
            vault: String::new(),
            ip: "10.0.0.8".into(),
            details: "{}".into(),
            hash: "ef".repeat(32),
        },
    ]
}

fn groups(selected: &str) -> Vec<GroupOption> {
    EVENT_GROUPS
        .iter()
        .map(|value| GroupOption {
            value,
            selected: *value == selected,
        })
        .collect()
}

#[test]
fn audit() {
    assert_snapshot(
        "audit",
        &AuditPage {
            nav: nav("audit"),
            from: String::new(),
            to: String::new(),
            groups: groups(""),
            user: String::new(),
            vault: String::new(),
            rows: audit_rows(),
            older: Some("?before=10".into()),
            export_query: String::new(),
        },
    );
    let from = "2023-11-14";
    let to = "2023-11-16";
    let event = "user.";
    let user = id(1);
    assert_snapshot(
        "audit_filtered",
        &AuditPage {
            nav: nav("audit"),
            from: from.into(),
            to: to.into(),
            groups: groups(event),
            user: user.to_string(),
            vault: String::new(),
            rows: audit_rows()[1..2].to_vec(),
            older: None,
            export_query: super::audit::snapshot_export_query(from, to, event, user),
        },
    );
    assert_snapshot(
        "audit_empty",
        &AuditPage {
            nav: nav("audit"),
            from: String::new(),
            to: String::new(),
            groups: groups(""),
            user: String::new(),
            vault: String::new(),
            rows: Vec::new(),
            older: None,
            export_query: String::new(),
        },
    );
}
