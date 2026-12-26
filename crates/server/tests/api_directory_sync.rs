//! The directory sync task (spec §4.4), against `halo-ldap-testserver`.

mod common;

use std::time::Duration;

use common::client;
use common::directory::{env, save};
use common::shared::{next_event, open_stream};
use halo_ldap_testserver::SEED_PASSWORD;
use halo_server::directory_sync::{self, RunResult, Timing};
use halo_server::store::{self, DirectoryState, SyncOutcome, SyncStatus};
use halo_server::testing::TestServer;
use halo_server_api::{DeviceInfo, SignInRequest, SignInResponse, SignOutReason, StreamEvent};
use halo_server_ldap::LdapSettings;

async fn sign_in(server: &TestServer, username: &str) -> SignInResponse {
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&SignInRequest {
            username: username.into(),
            password: SEED_PASSWORD.into(),
            totp: String::new(),
            device: DeviceInfo {
                name: "Test Mac".into(),
                platform: "macOS".into(),
            },
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    resp.json().await.unwrap()
}

async fn user_named(server: &TestServer, name: &str) -> store::User {
    let name = name.to_string();
    server
        .state
        .db()
        .run(move |conn| store::find_user_by_name(conn, &name))
        .await
        .unwrap()
        .unwrap()
}

async fn status(server: &TestServer) -> Option<SyncStatus> {
    server
        .state
        .db()
        .run(|conn| store::get_sync_status(conn))
        .await
        .unwrap()
}

async fn sync(server: &TestServer, apply_anyway: bool) -> SyncStatus {
    match directory_sync::run_once(&server.state, apply_anyway)
        .await
        .unwrap()
    {
        RunResult::Finished(status) => status,
        other => panic!("expected a finished run, got {other:?}"),
    }
}

/// Polls until `done` holds (the scheduler runs on its own task).
async fn eventually<F: std::future::Future<Output = bool>>(mut done: impl FnMut() -> F) {
    for _ in 0..200 {
        if done().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not reached");
}

#[tokio::test]
async fn a_sync_finds_every_outcome_and_stores_counts() {
    let e = env(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        sign_in(&e.server, name).await;
    }
    // dana disabled, eli deleted (1 of 3 gone: under the brake), fay fine.
    e.dir.set_disabled("dana", true);
    e.dir.delete_user("eli");
    let st = sync(&e.server, false).await;
    assert_eq!(st.outcome, SyncOutcome::Ok);
    assert_eq!(st.counts.checked, 3);
    assert_eq!(st.counts.disabled, 2);
    assert_eq!(st.counts.gone, 1);
    assert_eq!(st.error, None);
    assert_eq!(status(&e.server).await, Some(st));
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.disabled);
    assert_eq!(dana.directory_state, Some(DirectoryState::Disabled));
    let eli = user_named(&e.server, "eli").await;
    assert!(eli.disabled);
    assert_eq!(eli.directory_state, Some(DirectoryState::Gone));
    assert!(!user_named(&e.server, "fay").await.disabled);
}

#[tokio::test]
async fn disabling_signs_streams_out_and_revokes_devices() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana").await;
    let mut stream = open_stream(&e.server, &session).await;
    e.dir.set_disabled("dana", true);
    sync(&e.server, false).await;
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Disabled
        })
    );
    let device = e
        .server
        .state
        .db()
        .run(move |conn| store::get_device(conn, session.device_id))
        .await
        .unwrap()
        .unwrap();
    assert!(device.revoked_at.is_some());
}

#[tokio::test]
async fn re_enable_only_undoes_a_directory_disable() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    sign_in(&e.server, "eli").await;
    let eli_id = user_named(&e.server, "eli").await.id;
    e.dir.set_disabled("dana", true);
    sync(&e.server, false).await;
    // An admin disables eli by hand.
    e.server
        .state
        .db()
        .run(move |conn| store::set_user_disabled(conn, eli_id, true, store::DisabledBy::Admin))
        .await
        .unwrap();
    e.dir.set_disabled("dana", false);
    let st = sync(&e.server, false).await;
    assert_eq!(st.counts.enabled, 1);
    assert!(!user_named(&e.server, "dana").await.disabled);
    let eli = user_named(&e.server, "eli").await;
    assert!(eli.disabled);
    assert_eq!(eli.disabled_by, Some(store::DisabledBy::Admin));
}

#[tokio::test]
async fn admin_group_membership_is_followed_both_ways() {
    let e = env(|s, d| {
        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
    })
    .await;
    e.server.add_admin("root", "password-1").await;
    sign_in(&e.server, "dana").await;
    let dana_dn = e.dir.user("dana").unwrap().dn;
    e.dir.add_member("halo-admins", &dana_dn);
    sync(&e.server, false).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.is_admin && dana.admin_from_directory);
    e.dir.remove_member("halo-admins", &dana_dn);
    sync(&e.server, false).await;
    assert!(!user_named(&e.server, "dana").await.is_admin);
}

#[tokio::test]
async fn the_last_admin_is_kept_with_a_warning_in_the_status() {
    let e = env(|s, d| {
        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
    })
    .await;
    // fay is in the admin group, so she signs in as the only admin.
    sign_in(&e.server, "fay").await;
    sync(&e.server, false).await;
    assert!(user_named(&e.server, "fay").await.is_admin);
    let fay_dn = e.dir.user("fay").unwrap().dn;
    e.dir.remove_member("halo-admins", &fay_dn);
    e.dir.set_disabled("fay", true);
    let st = sync(&e.server, false).await;
    assert_eq!(st.outcome, SyncOutcome::Ok);
    let warning = st.error.expect("a warning");
    assert!(warning.contains("last enabled admin"), "{warning}");
    let fay = user_named(&e.server, "fay").await;
    assert!(fay.is_admin && !fay.disabled);
}

#[tokio::test]
async fn the_brake_pauses_and_apply_anyway_applies() {
    let e = env(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        sign_in(&e.server, name).await;
    }
    for name in ["dana", "eli", "fay"] {
        e.dir.delete_user(name);
    }
    let st = sync(&e.server, false).await;
    assert_eq!(st.outcome, SyncOutcome::Paused);
    assert_eq!(st.paused_gone, Some(3));
    for name in ["dana", "eli", "fay"] {
        let u = user_named(&e.server, name).await;
        assert!(!u.disabled, "{name} untouched while paused");
    }
    // "Keep paused" is just not applying: another normal run pauses again.
    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Paused);
    let st = sync(&e.server, true).await;
    assert_eq!(st.outcome, SyncOutcome::Ok);
    assert_eq!(st.counts.gone, 3);
    assert_eq!(st.paused_gone, None);
    for name in ["dana", "eli", "fay"] {
        let u = user_named(&e.server, name).await;
        assert!(u.disabled);
        assert_eq!(u.directory_state, Some(DirectoryState::Gone));
    }
    // Already-gone users no longer count towards the brake.
    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
}

#[tokio::test]
async fn a_directory_error_applies_nothing() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    sign_in(&e.server, "eli").await;
    e.dir.set_disabled("dana", true);
    e.dir.delete_user("eli");
    e.ldap.set_unreachable(true);
    let st = sync(&e.server, false).await;
    assert_eq!(st.outcome, SyncOutcome::Failed);
    assert!(st.error.is_some());
    assert_eq!(st.counts, Default::default());
    for name in ["dana", "eli"] {
        let u = user_named(&e.server, name).await;
        assert!(!u.disabled, "{name}");
        assert_eq!(u.directory_state, Some(DirectoryState::Active));
    }
    e.ldap.set_unreachable(false);
    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
    assert!(user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn a_run_over_its_time_limit_is_abandoned() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    e.dir.set_disabled("dana", true);
    let result = directory_sync::run_with_timeout(&e.server.state, false, Duration::ZERO)
        .await
        .unwrap();
    let RunResult::Finished(st) = result else {
        panic!("{result:?}")
    };
    assert_eq!(st.outcome, SyncOutcome::Failed);
    assert!(st.error.unwrap().contains("abandoned"));
    assert!(!user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn runs_never_overlap() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    let (a, b) = tokio::join!(
        directory_sync::run_once(&e.server.state, false),
        directory_sync::run_once(&e.server.state, false),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(matches!(a, RunResult::Finished(_)), "{a:?}");
    assert_eq!(b, RunResult::AlreadyRunning);
}

#[tokio::test]
async fn nothing_runs_without_a_directory() {
    let e = env(|s, _| s.enabled = false).await;
    assert_eq!(
        directory_sync::run_once(&e.server.state, false)
            .await
            .unwrap(),
        RunResult::NoDirectory
    );
    assert_eq!(status(&e.server).await, None);
}

#[tokio::test]
async fn the_scheduler_runs_first_then_on_request_and_apply_anyway() {
    let e = env(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        sign_in(&e.server, name).await;
    }
    let task = tokio::spawn(directory_sync::scheduler(
        e.server.state.clone(),
        Timing {
            first_delay: Duration::from_millis(50),
            interval: Some(Duration::from_secs(3600)),
        },
    ));
    eventually(|| async { status(&e.server).await.is_some() }).await;
    assert_eq!(status(&e.server).await.unwrap().outcome, SyncOutcome::Ok);

    // Sync now picks up a change long before the interval.
    e.dir.set_disabled("dana", true);
    e.server.state.request_directory_sync(false);
    eventually(|| async { user_named(&e.server, "dana").await.disabled }).await;

    // A brake pause, then "Apply anyway".
    for name in ["eli", "fay"] {
        e.dir.delete_user(name);
    }
    e.dir.delete_user("dana");
    e.server.state.request_directory_sync(false);
    eventually(|| async {
        status(&e.server).await.map(|s| s.outcome) == Some(SyncOutcome::Paused)
    })
    .await;
    assert!(!user_named(&e.server, "eli").await.disabled);
    e.server.state.request_directory_sync(true);
    eventually(|| async { user_named(&e.server, "eli").await.disabled }).await;
    assert_eq!(status(&e.server).await.unwrap().outcome, SyncOutcome::Ok);
    task.abort();
}

#[tokio::test]
async fn the_scheduler_leaves_the_status_alone_while_the_source_is_off() {
    let e = env(|s, _| s.enabled = false).await;
    let task = tokio::spawn(directory_sync::scheduler(
        e.server.state.clone(),
        Timing {
            first_delay: Duration::from_millis(20),
            interval: Some(Duration::from_millis(20)),
        },
    ));
    e.server.state.request_directory_sync(false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(status(&e.server).await, None);

    // The same scheduler must start producing results when LDAP is enabled.
    let mut settings = store_settings(&e.server).await;
    settings.enabled = true;
    save(&e.server, &settings).await;
    eventually(|| async { status(&e.server).await.is_some() }).await;
    assert_eq!(status(&e.server).await.unwrap().outcome, SyncOutcome::Ok);
    task.abort();
}

#[tokio::test]
async fn a_panicking_run_is_recorded_and_the_caller_survives() {
    let e = env(|_, _| {}).await;
    directory_sync::run_guarded(&e.server.state, false, |state, apply| async move {
        directory_sync::run_hooked(&state, apply, directory_sync::RUN_TIMEOUT, async {
            panic!("boom");
        })
        .await
    })
    .await;
    let st = status(&e.server).await.expect("a status");
    assert_eq!(st.outcome, SyncOutcome::Failed);
    assert_eq!(st.error.as_deref(), Some("sync run panicked"));
    // The guard is free again.
    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
}

#[tokio::test]
async fn settings_reloaded_mid_run_discard_the_run() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    e.dir.set_disabled("dana", true);
    let mut s = store_settings(&e.server).await;
    s.required_group = None;
    let result =
        directory_sync::run_hooked(&e.server.state, false, directory_sync::RUN_TIMEOUT, async {
            save(&e.server, &s).await
        })
        .await
        .unwrap();
    assert_eq!(result, RunResult::Discarded);
    assert_eq!(status(&e.server).await, None);
    assert!(!user_named(&e.server, "dana").await.disabled);
    // The next run, under the new settings, applies.
    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
    assert!(user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn stale_failures_and_pauses_leave_the_previous_result_intact() {
    let e = env(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        sign_in(&e.server, name).await;
    }
    let previous = sync(&e.server, false).await;
    for name in ["dana", "eli", "fay"] {
        e.dir.delete_user(name);
    }
    let state = &e.server.state;
    for unreachable in [false, true] {
        e.ldap.set_unreachable(unreachable);
        let result = directory_sync::run_hooked(state, false, directory_sync::RUN_TIMEOUT, async {
            state.reload_directory().await.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(result, RunResult::Discarded);
        assert_eq!(status(&e.server).await.as_ref(), Some(&previous));
    }
}

#[tokio::test]
async fn queued_and_discarded_approvals_do_not_survive_reload() {
    for queued in [true, false] {
        let e = env(|_, _| {}).await;
        for name in ["dana", "eli", "fay"] {
            sign_in(&e.server, name).await;
            e.dir.delete_user(name);
        }
        let state = &e.server.state;
        if queued {
            state.request_directory_sync(true);
            state.reload_directory().await.unwrap();
            state.request_directory_sync(false);
        } else {
            let result =
                directory_sync::run_hooked(state, true, directory_sync::RUN_TIMEOUT, async {
                    state.reload_directory().await.unwrap();
                })
                .await
                .unwrap();
            assert_eq!(result, RunResult::Discarded);
        }
        let task = tokio::spawn(directory_sync::scheduler(
            state.clone(),
            Timing::production(),
        ));
        eventually(|| async { status(&e.server).await.is_some() }).await;
        task.abort();
        assert_eq!(
            status(&e.server).await.unwrap().outcome,
            SyncOutcome::Paused
        );
        assert!(!user_named(&e.server, "dana").await.disabled);
    }
}

#[tokio::test]
async fn a_user_rechecked_mid_run_keeps_the_newer_answer() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    e.dir.set_disabled("dana", true);
    let result =
        directory_sync::run_hooked(&e.server.state, false, directory_sync::RUN_TIMEOUT, async {
            // The directory changed and a sign-in re-checked dana after the
            // lookup began.
            e.dir.set_disabled("dana", false);
            // Both checks happen in the same second.
            sign_in(&e.server, "dana").await;
        })
        .await
        .unwrap();
    let RunResult::Finished(st) = result else {
        panic!("{result:?}")
    };
    assert_eq!(st.counts.disabled, 0);
    assert_eq!(st.counts.checked, 0);
    assert!(!user_named(&e.server, "dana").await.disabled);
}

async fn store_settings(server: &TestServer) -> LdapSettings {
    server
        .state
        .db()
        .run(|conn| store::get_ldap_settings(conn))
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_user_deleted_mid_run_is_skipped_and_the_others_applied() {
    let e = env(|_, _| {}).await;
    sign_in(&e.server, "dana").await;
    sign_in(&e.server, "eli").await;
    let eli = user_named(&e.server, "eli").await.id;
    e.dir.set_disabled("dana", true);
    let result =
        directory_sync::run_hooked(&e.server.state, false, directory_sync::RUN_TIMEOUT, async {
            e.server
                .state
                .db()
                .run(move |conn| store::delete_user(conn, eli))
                .await
                .unwrap();
        })
        .await
        .unwrap();
    let RunResult::Finished(st) = result else {
        panic!("{result:?}")
    };
    assert_eq!(st.outcome, SyncOutcome::Ok);
    assert_eq!(st.counts.checked, 1);
    assert_eq!(st.counts.disabled, 1);
    assert!(user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn a_wrong_required_group_is_braked_like_a_wrong_user_base() {
    let e = env(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        sign_in(&e.server, name).await;
    }
    let mut s = store_settings(&e.server).await;
    s.required_group = Some(format!("cn=no-such-group,ou=groups,{}", e.dir.base_dn()));
    save(&e.server, &s).await;
    let st = sync(&e.server, false).await;
    assert_eq!(st.outcome, SyncOutcome::Paused);
    assert_eq!(st.paused_gone, Some(0));
    assert_eq!(st.counts.disabled, 3);
    let message = st.error.unwrap();
    assert!(
        message.contains("0 gone") && message.contains("3 disabled"),
        "{message}"
    );
    for name in ["dana", "eli", "fay"] {
        assert!(!user_named(&e.server, name).await.disabled, "{name}");
    }
    let st = sync(&e.server, true).await;
    assert_eq!(st.outcome, SyncOutcome::Ok);
    assert_eq!(st.counts.disabled, 3);
}

#[tokio::test]
async fn cancelling_the_scheduler_drops_the_active_lookup() {
    let server = TestServer::start().await;
    let state = server.state.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (keep_alive, dropped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        directory_sync::run_guarded(&state, false, move |_, _| async move {
            let _guard = keep_alive;
            started.send(()).unwrap();
            std::future::pending().await
        })
        .await;
    });
    ready.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(3), dropped)
        .await
        .expect("the lookup was detached")
        .unwrap_err();
}
