//! Devices: every device that has signed in, and revoking one.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use uuid::Uuid;

use super::flash::Flash;
use super::format::when;
use super::session::{AdminAuth, AdminPost, NoFields};
use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError, DeviceSummary};
use crate::api::extract::ClientIp;
use crate::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceRow {
    pub id: Uuid,
    pub username: String,
    pub name: String,
    pub platform: String,
    pub created: String,
    pub last_seen: String,
    pub last_ip: String,
    pub revoked: Option<String>,
}

impl DeviceRow {
    fn new(summary: &DeviceSummary) -> DeviceRow {
        let device = &summary.device;
        DeviceRow {
            id: device.id,
            username: summary.username.clone(),
            name: device.name.clone(),
            platform: device.platform.clone(),
            created: when(device.created_at),
            last_seen: when(device.last_seen_at),
            last_ip: device.last_ip.clone().unwrap_or_else(|| "–".into()),
            revoked: device.revoked_at.map(when),
        }
    }
}

#[derive(Template)]
#[template(path = "devices.html")]
pub(crate) struct DevicesPage {
    pub nav: Nav,
    pub rows: Vec<DeviceRow>,
}

/// `GET /admin/devices`, with the session's flash.
pub async fn list(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "devices");
    match admin::list_devices(&state).await {
        Ok(devices) => render(
            StatusCode::OK,
            &DevicesPage {
                nav,
                rows: devices.iter().map(DeviceRow::new).collect(),
            },
        ),
        Err(err) => service_error_page(&err),
    }
}

/// `POST /admin/devices/{id}/revoke`: signs the device out at once, then
/// back to the Devices page.
pub async fn revoke(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let result = async {
        let id = Uuid::parse_str(&id).map_err(|_| AdminError::NoSuchDevice)?;
        admin::revoke_device(&state, &auth.actor(ip), id).await
    }
    .await;
    let flash = match result {
        Ok(()) => Flash::notice("Device revoked."),
        Err(err) => Flash::error(error_text(&err)),
    };
    redirect_with(&state, &flashes, &auth, "/admin/devices", flash)
}
