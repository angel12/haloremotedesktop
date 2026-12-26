//! Server settings: Sessions (re-check interval, idle limit, passphrase
//! interval), Audit (how long events are kept) and Backups (the last one,
//! and "Back up now").

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;

use super::flash::Flash;
use super::format::{size, when};
use super::session::{AdminAuth, AdminPost, NoFields};
use super::{error_text, redirect_with, render, Flashes, Nav};
use crate::admin;
use crate::api::extract::ClientIp;
use crate::backup::BackupInfo;
use crate::store::ServerSettings;
use crate::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackupView {
    pub name: String,
    pub size: String,
    pub when: String,
}

impl BackupView {
    fn new(info: &BackupInfo) -> BackupView {
        BackupView {
            name: info
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: size(info.size),
            when: when(info.created_at),
        }
    }
}

#[derive(Template)]
#[template(path = "settings.html")]
pub(crate) struct SettingsPage {
    pub nav: Nav,
    pub access_ttl_minutes: String,
    /// Empty for never.
    pub idle_limit_days: String,
    /// Empty for off.
    pub passphrase_every_days: String,
    pub directory_sync_minutes: String,
    /// Empty for Forever.
    pub audit_retention_days: String,
    pub backup: Option<BackupView>,
    /// `03`.
    pub backup_hour: String,
    pub backup_keep: u32,
}

/// The form's fields as typed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SessionsForm {
    access_ttl_minutes: String,
    idle_limit_days: String,
    passphrase_every_days: String,
    /// Empty (a form without the field) keeps the current interval.
    directory_sync_minutes: String,
}

impl SessionsForm {
    fn from_settings(settings: &ServerSettings) -> SessionsForm {
        let days = |d: Option<u32>| d.map(|d| d.to_string()).unwrap_or_default();
        SessionsForm {
            access_ttl_minutes: (settings.access_ttl_secs / 60).to_string(),
            idle_limit_days: days(settings.idle_limit_days),
            passphrase_every_days: days(settings.passphrase_every_days),
            directory_sync_minutes: (settings.directory_sync_secs / 60).to_string(),
        }
    }

    /// The typed values a rejected form left in the flash, if any.
    fn from_flash(flash: &Flash) -> Option<SessionsForm> {
        let ttl = flash.field("access_ttl_minutes")?;
        Some(SessionsForm {
            access_ttl_minutes: ttl.to_string(),
            idle_limit_days: flash
                .field("idle_limit_days")
                .unwrap_or_default()
                .to_string(),
            passphrase_every_days: flash
                .field("passphrase_every_days")
                .unwrap_or_default()
                .to_string(),
            directory_sync_minutes: flash
                .field("directory_sync_minutes")
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// The fields as name/value pairs, for a flash.
    fn into_fields(self) -> Vec<(String, String)> {
        vec![
            ("access_ttl_minutes".into(), self.access_ttl_minutes),
            ("idle_limit_days".into(), self.idle_limit_days),
            ("passphrase_every_days".into(), self.passphrase_every_days),
            ("directory_sync_minutes".into(), self.directory_sync_minutes),
        ]
    }

    /// Parses the fields; ranges are checked by `ServerSettings::validate`.
    fn parse(&self) -> Result<impl FnOnce(&mut ServerSettings) + 'static, String> {
        let minutes: i64 =
            self.access_ttl_minutes.trim().parse().map_err(|_| {
                "The re-check interval must be a whole number of minutes.".to_string()
            })?;
        let days = |text: &str, what: &str| -> Result<Option<u32>, String> {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            text.parse()
                .map(Some)
                .map_err(|_| format!("The {what} must be a whole number of days, or empty."))
        };
        let sync_minutes = self.directory_sync_minutes.trim();
        let directory_sync_secs = if sync_minutes.is_empty() {
            None
        } else {
            let minutes: i64 = sync_minutes.parse().map_err(|_| {
                "The directory sync interval must be a whole number of minutes.".to_string()
            })?;
            Some(minutes.saturating_mul(60))
        };
        let idle = days(&self.idle_limit_days, "idle limit")?;
        let passphrase = days(&self.passphrase_every_days, "passphrase interval")?;
        Ok(move |settings: &mut ServerSettings| {
            settings.access_ttl_secs = minutes.saturating_mul(60);
            settings.idle_limit_days = idle;
            settings.passphrase_every_days = passphrase;
            if let Some(interval) = directory_sync_secs {
                settings.directory_sync_secs = interval;
            }
        })
    }
}

/// The Audit form's field as typed.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuditForm {
    #[serde(default)]
    audit_retention_days: String,
}

impl AuditForm {
    /// Empty is Forever; anything else must be a whole number of days (the
    /// range is checked by `ServerSettings::validate`).
    fn parse(&self) -> Result<impl FnOnce(&mut ServerSettings) + 'static, String> {
        let text = self.audit_retention_days.trim();
        let audit_retention_days = if text.is_empty() {
            None
        } else {
            Some(text.parse().map_err(|_| {
                "Keep events for must be a whole number of days, or empty for Forever.".to_string()
            })?)
        };
        Ok(move |settings: &mut ServerSettings| {
            settings.audit_retention_days = audit_retention_days
        })
    }
}

const SETTINGS: &str = "/admin/settings";

/// `GET /admin/settings`, with the session's flash (and the typed values of
/// a rejected Sessions form).
pub async fn page(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (mut nav, flash) = Nav::with_flash(&state, &flashes, &auth, "settings");
    let settings = match admin::get_settings(&state).await {
        Ok(settings) => settings,
        Err(err) => return super::service_error_page(&err),
    };
    let form =
        SessionsForm::from_flash(&flash).unwrap_or_else(|| SessionsForm::from_settings(&settings));
    let audit_retention_days = flash
        .field("audit_retention_days")
        .map(str::to_string)
        .or_else(|| settings.audit_retention_days.map(|days| days.to_string()))
        .unwrap_or_default();
    let backup = match admin::last_backup(&state).await {
        Ok(backup) => backup.as_ref().map(BackupView::new),
        Err(err) => {
            nav.error.get_or_insert_with(|| error_text(&err));
            None
        }
    };
    let config = state.config();
    render(
        StatusCode::OK,
        &SettingsPage {
            nav,
            access_ttl_minutes: form.access_ttl_minutes,
            idle_limit_days: form.idle_limit_days,
            passphrase_every_days: form.passphrase_every_days,
            directory_sync_minutes: form.directory_sync_minutes,
            audit_retention_days,
            backup,
            backup_hour: format!("{:02}", config.backup_hour),
            backup_keep: config.backup_keep,
        },
    )
}

/// `POST /admin/settings/sessions`: validates and saves (new values apply
/// to the next token issued), then back to the settings page; a rejected
/// form comes back filled in as typed.
pub async fn save_sessions(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<SessionsForm>,
) -> Response {
    let saved = match form.parse() {
        Ok(edit) => admin::update_settings(&state, &auth.actor(ip), edit)
            .await
            .map_err(|err| error_text(&err)),
        Err(error) => Err(error),
    };
    let flash = match saved {
        Ok(()) => {
            tracing::info!(admin = %auth.user.username, "session settings changed");
            Flash::notice("Saved.")
        }
        Err(error) => Flash {
            error: Some(error),
            form: form.into_fields(),
            ..Flash::default()
        },
    };
    redirect_with(&state, &flashes, &auth, SETTINGS, flash)
}

/// `POST /admin/settings/audit`: validates and saves how long audit events
/// are kept, then back to the settings page; a rejected value comes back as
/// typed.
pub async fn save_audit(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<AuditForm>,
) -> Response {
    let saved = match form.parse() {
        Ok(edit) => admin::update_settings(&state, &auth.actor(ip), edit)
            .await
            .map_err(|err| error_text(&err)),
        Err(error) => Err(error),
    };
    let flash = match saved {
        Ok(()) => {
            tracing::info!(admin = %auth.user.username, "audit retention changed");
            Flash::notice("Saved.")
        }
        Err(error) => Flash {
            error: Some(error),
            form: vec![("audit_retention_days".into(), form.audit_retention_days)],
            ..Flash::default()
        },
    };
    redirect_with(&state, &flashes, &auth, SETTINGS, flash)
}

/// `POST /admin/settings/backup`: "Back up now", then back to the settings page.
pub async fn backup_now(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let flash = match admin::backup_now(&state, &auth.actor(ip)).await {
        Ok(info) => Flash::notice(format!("Backed up {}.", size(info.size))),
        Err(err) => Flash::error(error_text(&err)),
    };
    redirect_with(&state, &flashes, &auth, SETTINGS, flash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audit::AuditActor, testing::TestServer};

    #[tokio::test]
    async fn independently_submitted_forms_preserve_each_others_fields() {
        let server = TestServer::start().await;
        let actor = AuditActor::system();
        let sessions = SessionsForm {
            access_ttl_minutes: "15".into(),
            ..Default::default()
        }
        .parse()
        .unwrap();
        let audit = AuditForm {
            audit_retention_days: "90".into(),
        }
        .parse()
        .unwrap();
        admin::update_settings(&server.state, &actor, |s| s.directory_sync_secs = 7200)
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            admin::update_settings(&server.state, &actor, sessions),
            admin::update_settings(&server.state, &actor, audit),
        );
        a.unwrap();
        b.unwrap();
        let saved = admin::get_settings(&server.state).await.unwrap();
        assert_eq!(saved.access_ttl_secs, 900);
        assert_eq!(saved.audit_retention_days, Some(90));
        assert_eq!(saved.directory_sync_secs, 7200);
    }
}
