//! The Directory page (`/admin/ldap`): the LDAP / Active Directory settings
//! form, "Test connection", preset defaults, and the sync panel (spec §6).
//!
//! The bind password is never rendered back: the field is always empty, an
//! empty submission keeps the stored password, and `HALO_LDAP_BIND_PASSWORD`
//! (when set) overrides it and disables the field. Test connection, preset
//! fill and a refused save re-render the page with the unsaved form values
//! (no redirect); a successful save and the sync buttons redirect.

use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use halo_server_ldap::{
    test_connection, LdapSettings, Preset, Provisioning, StepStatus, TestReport,
};
use serde::Deserialize;

use super::flash::Flash;
use super::format::when_opt;
use super::session::{same_secret, AdminAuth, AdminPost, NoFields};
use super::{error_text, redirect_with, render, Flashes, Nav};
use crate::admin::{self, AdminError};
use crate::api::extract::ClientIp;
use crate::audit::{self, AuditEvent};
use crate::store::{self, SyncOutcome, SyncStatus};
use crate::AppState;

const LDAP: &str = "/admin/ldap";

/// Bounds "Test connection" and the test before enabling, so the page can't
/// hang: the client times out each connect at 5 s and each operation at 10 s,
/// and a test makes a handful of operations per URL.
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The form's fields as typed.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LdapForm {
    #[serde(default)]
    enabled: Option<String>,
    #[serde(default)]
    urls: String,
    #[serde(default)]
    allow_unencrypted: Option<String>,
    #[serde(default)]
    custom_ca_pem: String,
    #[serde(default)]
    custom_ca_only: Option<String>,
    #[serde(default)]
    bind_dn: String,
    #[serde(default)]
    bind_password: String,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    user_base: String,
    #[serde(default)]
    user_filter: String,
    #[serde(default)]
    username_attr: String,
    #[serde(default)]
    id_attr: String,
    #[serde(default)]
    disabled_filter: String,
    #[serde(default)]
    group_base: String,
    #[serde(default)]
    membership_filter: String,
    #[serde(default)]
    group_name_attr: String,
    #[serde(default)]
    required_group: String,
    #[serde(default)]
    admin_group: String,
    #[serde(default)]
    provisioning: String,
    #[serde(default)]
    require_totp: Option<String>,
    #[serde(default)]
    test_username: String,
    /// The preset button pressed (`/admin/ldap/preset`).
    #[serde(default)]
    fill: String,
}

fn preset_from(text: &str) -> Preset {
    if text == "generic" {
        Preset::Generic
    } else {
        Preset::ActiveDirectory
    }
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

impl LdapForm {
    /// The settings the form describes. The password is left empty here
    /// ([`Self::bind_password`] is applied by the caller).
    fn to_settings(&self) -> LdapSettings {
        let mut settings = LdapSettings::preset_defaults(preset_from(&self.preset));
        settings.enabled = self.enabled.is_some();
        settings.urls = self
            .urls
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        settings.allow_unencrypted = self.allow_unencrypted.is_some();
        settings.custom_ca_pem = non_empty(&self.custom_ca_pem);
        settings.custom_ca_only = self.custom_ca_only.is_some();
        settings.bind_dn = self.bind_dn.trim().to_string();
        settings.user_base = self.user_base.trim().to_string();
        settings.user_filter = self.user_filter.trim().to_string();
        settings.username_attr = self.username_attr.trim().to_string();
        settings.id_attr = self.id_attr.trim().to_string();
        settings.disabled_filter = self.disabled_filter.trim().to_string();
        settings.group_base = self.group_base.trim().to_string();
        settings.membership_filter = self.membership_filter.trim().to_string();
        settings.group_name_attr = self.group_name_attr.trim().to_string();
        settings.required_group = non_empty(&self.required_group);
        settings.admin_group = non_empty(&self.admin_group);
        settings.provisioning = if self.provisioning == "admin_added" {
            Provisioning::AdminAdded
        } else {
            Provisioning::Automatic
        };
        settings.require_totp = self.require_totp.is_some();
        settings
    }

    fn test_user(&self) -> Option<String> {
        non_empty(&self.test_username)
    }
}

/// The form fields as the template shows them. Never holds the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormView {
    pub enabled: bool,
    /// One per line.
    pub urls: String,
    pub allow_unencrypted: bool,
    pub custom_ca_pem: String,
    pub custom_ca_only: bool,
    pub bind_dn: String,
    /// `active_directory` or `generic`.
    pub preset: &'static str,
    pub user_base: String,
    pub user_filter: String,
    pub username_attr: String,
    pub id_attr: String,
    pub disabled_filter: String,
    pub group_base: String,
    pub membership_filter: String,
    pub group_name_attr: String,
    pub required_group: String,
    pub admin_group: String,
    /// `automatic` or `admin_added`.
    pub provisioning: &'static str,
    pub require_totp: bool,
}

impl FormView {
    pub(crate) fn from_settings(s: &LdapSettings) -> FormView {
        FormView {
            enabled: s.enabled,
            urls: s.urls.join("\n"),
            allow_unencrypted: s.allow_unencrypted,
            custom_ca_pem: s.custom_ca_pem.clone().unwrap_or_default(),
            custom_ca_only: s.custom_ca_only,
            bind_dn: s.bind_dn.clone(),
            preset: match s.preset {
                Preset::ActiveDirectory => "active_directory",
                Preset::Generic => "generic",
            },
            user_base: s.user_base.clone(),
            user_filter: s.user_filter.clone(),
            username_attr: s.username_attr.clone(),
            id_attr: s.id_attr.clone(),
            disabled_filter: s.disabled_filter.clone(),
            group_base: s.group_base.clone(),
            membership_filter: s.membership_filter.clone(),
            group_name_attr: s.group_name_attr.clone(),
            required_group: s.required_group.clone().unwrap_or_default(),
            admin_group: s.admin_group.clone().unwrap_or_default(),
            provisioning: match s.provisioning {
                Provisioning::Automatic => "automatic",
                Provisioning::AdminAdded => "admin_added",
            },
            require_totp: s.require_totp,
        }
    }

    /// Whether to show the red "plain LDAP" banner.
    fn unencrypted(&self) -> bool {
        self.allow_unencrypted
            && self
                .urls
                .lines()
                .any(|l| l.trim().to_ascii_lowercase().starts_with("ldap://"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepView {
    pub symbol: &'static str,
    pub class: &'static str,
    pub name: String,
    pub millis: u64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertView {
    pub subject: String,
    pub issuer: String,
    pub not_after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestUserView {
    pub username: String,
    pub dn: String,
    pub allowed: bool,
    pub admin: bool,
    pub disabled: bool,
    pub groups: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReportView {
    pub passed: bool,
    pub steps: Vec<StepView>,
    pub certificate: Option<CertView>,
    pub test_user: Option<TestUserView>,
}

impl ReportView {
    /// `secret` (the bind password) is scrubbed from every detail text.
    pub(crate) fn new(report: &TestReport, secret: &str) -> ReportView {
        let scrub = |text: &str| {
            if secret.is_empty() {
                text.to_string()
            } else {
                text.replace(secret, "***")
            }
        };
        ReportView {
            passed: report.passed(),
            steps: report
                .steps
                .iter()
                .map(|s| StepView {
                    symbol: match s.status {
                        StepStatus::Ok => "\u{2713}",
                        StepStatus::Failed => "\u{2717}",
                        StepStatus::Skipped => "\u{2013}",
                    },
                    class: match s.status {
                        StepStatus::Ok => "step-ok",
                        StepStatus::Failed => "step-failed",
                        StepStatus::Skipped => "step-skipped",
                    },
                    name: s.name.to_string(),
                    millis: s.millis,
                    detail: scrub(&s.detail),
                })
                .collect(),
            certificate: report.certificate.as_ref().map(|c| CertView {
                subject: scrub(&c.subject),
                issuer: scrub(&c.issuer),
                not_after: c.not_after.clone(),
            }),
            test_user: report.test_user.as_ref().map(|t| TestUserView {
                username: scrub(&t.user.username),
                dn: scrub(&t.user.dn),
                allowed: t.allowed,
                admin: t.admin,
                disabled: t.user.disabled,
                groups: t.user.groups.len(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncView {
    /// `Ok`, `Failed` or `Paused`.
    pub outcome: &'static str,
    pub class: &'static str,
    pub finished: String,
    pub checked: u32,
    pub disabled: u32,
    pub enabled: u32,
    pub gone: u32,
    pub pending: u32,
    pub removed: u32,
    /// Failed: the reason. Paused: what would change. Ok: a warning, if any.
    pub message: Option<String>,
    pub paused: bool,
}

impl SyncView {
    pub(crate) fn new(status: &SyncStatus) -> SyncView {
        let (outcome, class) = match status.outcome {
            SyncOutcome::Ok => ("Ok", "step-ok"),
            SyncOutcome::Failed => ("Failed", "step-failed"),
            SyncOutcome::Paused => ("Paused", "step-failed"),
        };
        SyncView {
            outcome,
            class,
            finished: when_opt(status.finished_at.or(status.started_at), "never"),
            checked: status.counts.checked,
            disabled: status.counts.disabled,
            enabled: status.counts.enabled,
            gone: status.counts.gone,
            pending: status.counts.pending,
            removed: status.counts.removed,
            message: status.error.clone().filter(|e| !e.is_empty()),
            paused: status.outcome == SyncOutcome::Paused,
        }
    }
}

#[derive(Template)]
#[template(path = "ldap.html")]
pub(crate) struct LdapPage {
    pub nav: Nav,
    pub form: FormView,
    /// The typed test user name.
    pub test_username: String,
    /// A password is stored (the field stays empty).
    pub password_stored: bool,
    /// `HALO_LDAP_BIND_PASSWORD` is set: the field is disabled.
    pub password_from_env: bool,
    /// The shown form points at a different server or account than the
    /// stored one, so the password must be typed again.
    pub target_changed: bool,
    pub unencrypted: bool,
    pub report: Option<ReportView>,
    pub sync: Option<SyncView>,
    /// The saved settings have the directory enabled (sync buttons show).
    pub directory_enabled: bool,
}

fn env_password() -> Option<String> {
    std::env::var("HALO_LDAP_BIND_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty())
}

struct Stored {
    settings: Option<LdapSettings>,
    sync: Option<SyncStatus>,
}

async fn load(state: &AppState) -> Result<Stored, AdminError> {
    state
        .db()
        .run(|conn| {
            Ok::<_, AdminError>(Stored {
                settings: store::get_ldap_settings(conn)?,
                sync: store::get_sync_status(conn)?,
            })
        })
        .await
}

/// Builds the page. `form` is `None` to show the stored settings (or the
/// Active Directory defaults when nothing was saved).
fn build_page(
    stored: &Stored,
    nav: Nav,
    form: Option<&LdapSettings>,
    test_username: String,
    report: Option<ReportView>,
) -> LdapPage {
    let default = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    let shown = form.or(stored.settings.as_ref()).unwrap_or(&default);
    let form = FormView::from_settings(shown);
    LdapPage {
        nav,
        unencrypted: form.unencrypted(),
        form,
        test_username,
        password_stored: stored
            .settings
            .as_ref()
            .is_some_and(|s| !s.bind_password.is_empty()),
        password_from_env: env_password().is_some(),
        target_changed: credentials_target_changed(shown, stored.settings.as_ref()),
        report,
        sync: stored.sync.as_ref().map(SyncView::new),
        directory_enabled: stored.settings.as_ref().is_some_and(|s| s.enabled),
    }
}

/// `GET /admin/ldap`.
pub async fn page(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "ldap");
    let stored = match load(&state).await {
        Ok(stored) => stored,
        Err(err) => return super::service_error_page(&err),
    };
    render(
        StatusCode::OK,
        &build_page(&stored, nav, None, String::new(), None),
    )
}

const REENTER: &str = "Re-enter the service account password to use a different server or account.";

/// Whether the form points the service account at a different place than
/// the stored settings (URLs, bind DN, TLS policy or CA). The stored (or
/// environment) password must never be sent to such a target: only a password
/// typed in the same request may be.
pub(crate) fn credentials_target_changed(
    form: &LdapSettings,
    stored: Option<&LdapSettings>,
) -> bool {
    let Some(stored) = stored else {
        return true;
    };
    let ca = |s: &LdapSettings| {
        s.custom_ca_pem
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string)
    };
    form.urls != stored.urls
        || form.bind_dn != stored.bind_dn
        || form.allow_unencrypted != stored.allow_unencrypted
        || ca(form) != ca(stored)
        || form.custom_ca_only != stored.custom_ca_only
}

/// The password a test or an enabling save may send: unchanged target, the
/// environment's else the typed else the stored one; changed target, only a
/// typed one (which must equal the environment's, if that is set).
fn password_to_send(form: &LdapForm, stored: &Stored) -> Result<String, &'static str> {
    let changed = credentials_target_changed(&form.to_settings(), stored.settings.as_ref());
    let env = env_password();
    if !changed {
        return Ok(env
            .or_else(|| (!form.bind_password.is_empty()).then(|| form.bind_password.clone()))
            .or_else(|| stored.settings.as_ref().map(|s| s.bind_password.clone()))
            .unwrap_or_default());
    }
    if form.bind_password.is_empty() {
        return Err(REENTER);
    }
    if let Some(env) = env {
        if !same_secret(&form.bind_password, &env) {
            return Err(REENTER);
        }
    }
    Ok(form.bind_password.clone())
}

/// The password to store with a save: never the environment's; the typed
/// one; or the stored one while the target is unchanged.
fn password_to_store(form: &LdapForm, stored: &Stored) -> String {
    let changed = credentials_target_changed(&form.to_settings(), stored.settings.as_ref());
    let kept = || {
        if changed {
            String::new()
        } else {
            stored
                .settings
                .as_ref()
                .map(|s| s.bind_password.clone())
                .unwrap_or_default()
        }
    };
    if env_password().is_some() || form.bind_password.is_empty() {
        kept()
    } else {
        form.bind_password.clone()
    }
}

async fn run_test(settings: &LdapSettings, test_user: Option<&str>) -> Result<TestReport, String> {
    let mut report = tokio::time::timeout(TEST_TIMEOUT, test_connection(settings, test_user))
        .await
        .map_err(|_| "The connection test took too long and was stopped.".to_string())?;
    // A directory name Halo can't hold never signs in (spec §4.1).
    let invalid = report
        .test_user
        .as_ref()
        .is_some_and(|t| crate::store::validate_username(&t.user.username).is_err());
    if invalid {
        if let Some(step) = report.steps.iter_mut().find(|s| s.name == "Test user") {
            step.status = StepStatus::Failed;
            step.detail = "Can't sign in: the directory username isn't valid in Halo".to_string();
        }
    }
    Ok(report)
}

/// What a re-rendered page shows besides the form.
#[derive(Default)]
struct Msgs {
    error: Option<String>,
    notice: Option<String>,
    report: Option<ReportView>,
}

impl Msgs {
    fn error(text: impl Into<String>) -> Msgs {
        Msgs {
            error: Some(text.into()),
            ..Msgs::default()
        }
    }
}

/// Re-renders the page with the typed values (never the password).
fn rerender(
    status: StatusCode,
    stored: &Stored,
    mut nav: Nav,
    settings: &LdapSettings,
    form: &LdapForm,
    msgs: Msgs,
) -> Response {
    nav.error = msgs.error;
    nav.notice = msgs.notice;
    render(
        status,
        &build_page(
            stored,
            nav,
            Some(settings),
            form.test_username.clone(),
            msgs.report,
        ),
    )
}

/// `POST /admin/ldap/test`: runs the connection test against the typed
/// values. Nothing is saved.
pub async fn test(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<LdapForm>,
) -> Response {
    let stored = match load(&state).await {
        Ok(stored) => stored,
        Err(err) => return super::service_error_page(&err),
    };
    let nav = Nav::new(&auth, "ldap");
    let shown = form.to_settings();
    // Incomplete settings can't be tested; say what is missing.
    if let Err(err) = shown.check_for_test() {
        return rerender(
            StatusCode::BAD_REQUEST,
            &stored,
            nav,
            &shown,
            &form,
            Msgs::error(err),
        );
    }
    let password = match password_to_send(&form, &stored) {
        Ok(password) => password,
        Err(text) => {
            return rerender(
                StatusCode::BAD_REQUEST,
                &stored,
                nav,
                &shown,
                &form,
                Msgs::error(text),
            );
        }
    };
    let settings = LdapSettings {
        bind_password: password,
        ..shown.clone()
    };
    let outcome = run_test(&settings, form.test_user().as_deref()).await;
    let passed = outcome.as_ref().is_ok_and(|report| report.passed());
    let event = AuditEvent::new(auth.actor(ip), audit::admin::LDAP_TESTED).detail("passed", passed);
    if let Err(err) = audit::record(&state, event).await {
        tracing::error!("writing the audit event failed: {err}");
    }
    match outcome {
        Ok(report) => {
            let view = ReportView::new(&report, &settings.bind_password);
            let (notice, error) = if view.passed {
                (
                    Some("The connection test passed. Nothing was saved.".to_string()),
                    None,
                )
            } else {
                (
                    None,
                    Some("The connection test failed. Nothing was saved.".to_string()),
                )
            };
            let msgs = Msgs {
                error,
                notice,
                report: Some(view),
            };
            rerender(StatusCode::OK, &stored, nav, &shown, &form, msgs)
        }
        Err(error) => rerender(
            StatusCode::OK,
            &stored,
            nav,
            &shown,
            &form,
            Msgs::error(error),
        ),
    }
}

/// `POST /admin/ldap/preset`: fills the preset's attribute names and
/// filters into the typed values and shows them again, unsaved.
pub async fn preset(
    State(state): State<AppState>,
    AdminPost { auth, form }: AdminPost<LdapForm>,
) -> Response {
    let stored = match load(&state).await {
        Ok(stored) => stored,
        Err(err) => return super::service_error_page(&err),
    };
    let mut settings = form.to_settings();
    let defaults = LdapSettings::preset_defaults(preset_from(&form.fill));
    settings.preset = defaults.preset;
    settings.user_filter = defaults.user_filter;
    settings.username_attr = defaults.username_attr;
    settings.id_attr = defaults.id_attr;
    settings.disabled_filter = defaults.disabled_filter;
    settings.membership_filter = defaults.membership_filter;
    settings.group_name_attr = defaults.group_name_attr;
    rerender(
        StatusCode::OK,
        &stored,
        Nav::new(&auth, "ldap"),
        &settings,
        &form,
        Msgs {
            notice: Some("Preset filled in. Nothing is saved until you press Save.".to_string()),
            ..Msgs::default()
        },
    )
}

/// `POST /admin/ldap`: validates and saves. With Enabled on, the connection
/// test must pass first. Then the directory handle is rebuilt and a sync
/// requested.
pub async fn save(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<LdapForm>,
) -> Response {
    let stored = match load(&state).await {
        Ok(stored) => stored,
        Err(err) => return super::service_error_page(&err),
    };
    let nav = Nav::new(&auth, "ldap");
    let mut settings = form.to_settings();
    settings.bind_password = password_to_store(&form, &stored);
    let shown = LdapSettings {
        bind_password: String::new(),
        ..settings.clone()
    };
    if let Err(err) = settings.validate() {
        let text = format!("{}.", capitalise(&err.to_string()));
        return rerender(
            StatusCode::BAD_REQUEST,
            &stored,
            nav,
            &shown,
            &form,
            Msgs::error(text),
        );
    }
    // With the environment password set, any new target (enabled or not)
    // needs the password typed again, so a later test or enable with an empty
    // field can never send it to a target nobody confirmed.
    if env_password().is_some() {
        if let Err(text) = password_to_send(&form, &stored) {
            return rerender(
                StatusCode::UNPROCESSABLE_ENTITY,
                &stored,
                nav,
                &shown,
                &form,
                Msgs::error(text),
            );
        }
    }
    if settings.enabled {
        let password = match password_to_send(&form, &stored) {
            Ok(password) => password,
            Err(text) => {
                return rerender(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &stored,
                    nav,
                    &shown,
                    &form,
                    Msgs::error(text),
                );
            }
        };
        let effective = LdapSettings {
            bind_password: password,
            ..settings.clone()
        };
        match run_test(&effective, form.test_user().as_deref()).await {
            Ok(report) if report.passed() => {}
            Ok(report) => {
                let view = ReportView::new(&report, &effective.bind_password);
                return rerender(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &stored,
                    nav,
                    &shown,
                    &form,
                    Msgs {
                        report: Some(view),
                        ..Msgs::error("The connection test failed, so the directory was not enabled. Nothing was saved.")
                    },
                );
            }
            Err(error) => {
                return rerender(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &stored,
                    nav,
                    &shown,
                    &form,
                    Msgs::error(error),
                );
            }
        }
    }
    let to_store = settings.clone();
    let saved = admin::put_ldap_settings(&state, &auth.actor(ip), to_store).await;
    if let Err(err) = saved {
        return rerender(
            StatusCode::INTERNAL_SERVER_ERROR,
            &stored,
            nav,
            &shown,
            &form,
            Msgs::error(error_text(&err)),
        );
    }
    let reloaded = state.reload_directory().await;
    state.request_directory_sync(false);
    tracing::info!(admin = %auth.user.username, enabled = settings.enabled, "LDAP settings saved");
    if let Err(err) = reloaded {
        tracing::error!("reloading the directory failed: {err}");
        return redirect_with(
            &state,
            &flashes,
            &auth,
            LDAP,
            Flash::error(
                "Saved, but the directory connection could not be rebuilt, so the change is not in effect yet. See the server log.",
            ),
        );
    }
    let notice = if settings.enabled {
        "Saved. The directory is on and a sync was requested."
    } else {
        "Saved. The directory is off."
    };
    redirect_with(&state, &flashes, &auth, LDAP, Flash::notice(notice))
}

/// `POST /admin/ldap/sync`: "Sync now".
pub async fn sync_now(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    record(&state, &auth, ip, audit::admin::LDAP_SYNC_REQUESTED).await;
    state.request_directory_sync(false);
    redirect_with(
        &state,
        &flashes,
        &auth,
        LDAP,
        Flash::notice("Sync requested. Reload this page in a moment to see the result."),
    )
}

/// `POST /admin/ldap/sync/apply`: "Apply anyway" for a paused sync.
pub async fn sync_apply(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    record(&state, &auth, ip, audit::admin::LDAP_BRAKE_APPLIED).await;
    state.request_directory_sync(true);
    tracing::info!(admin = %auth.user.username, "paused directory sync applied anyway");
    redirect_with(
        &state,
        &flashes,
        &auth,
        LDAP,
        Flash::notice("Applying the paused sync. Reload this page in a moment to see the result."),
    )
}

/// `POST /admin/ldap/sync/keep`: "Keep paused": nothing changes, but the
/// decision is recorded.
pub async fn sync_keep(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    record(&state, &auth, ip, audit::admin::LDAP_BRAKE_KEPT).await;
    redirect_with(
        &state,
        &flashes,
        &auth,
        LDAP,
        Flash::notice("The sync stays paused. Nothing was changed."),
    )
}

/// Appends an event with no target; a failed write is logged, not shown.
async fn record(state: &AppState, auth: &AdminAuth, ip: std::net::IpAddr, event: &'static str) {
    if let Err(err) = audit::record(state, AuditEvent::new(auth.actor(ip), event)).await {
        tracing::error!("writing the audit event failed: {err}");
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What "Test connection" needs before it can run.
trait CheckForTest {
    fn check_for_test(&self) -> Result<(), String>;
}

impl CheckForTest for LdapSettings {
    fn check_for_test(&self) -> Result<(), String> {
        let mut complete = self.clone();
        complete.enabled = true;
        complete
            .validate()
            .map_err(|err| format!("{}.", capitalise(&err.to_string())))
    }
}
