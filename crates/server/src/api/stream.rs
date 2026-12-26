//! `GET /stream`: one WebSocket per device for all of a user's vaults.
//!
//! The client sends `{ "access": token }` first (within
//! [`AUTH_TIMEOUT`]); the server answers `{ "ready": true }` and then
//! forwards hub events. It pings every `ping_interval`, drops a client that
//! has sent nothing (not even a pong) for three intervals, and at each ping
//! checks the access token again: once it has expired (or the device or
//! account stopped), the stream gets `signed_out: invalid_token` and closes;
//! the client refreshes and reconnects.
//!
//! Clients never need to send more than the auth message and control
//! frames, so messages are capped at [`MAX_MESSAGE_BYTES`], and at most
//! [`crate::hub::MAX_UNAUTHENTICATED`] sockets may be waiting to authenticate.

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use halo_server_api::{ErrorCode, SignOutReason, StreamAuth, StreamEvent};
use tokio::time::{interval, timeout_at, Instant, MissedTickBehavior};

use super::extract::authenticate_access;
use super::Failure;
use crate::hub::{HubMessage, Unauthenticated};
use crate::AppState;

pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// Production ping interval (spec §3.4).
pub const PING_INTERVAL: Duration = Duration::from_secs(30);
/// Largest message (and frame) a client may send.
pub const MAX_MESSAGE_BYTES: usize = 4096;

pub async fn stream(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    let Some(waiting) = state.hub().begin_unauthenticated() else {
        return Failure::new(ErrorCode::Unavailable, "too many connections; try again")
            .into_response();
    };
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| run(state, socket, waiting))
}

async fn send_event(socket: &mut WebSocket, event: &StreamEvent) -> bool {
    let Ok(text) = serde_json::to_string(event) else {
        return false;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

async fn sign_out(mut socket: WebSocket, reason: SignOutReason) {
    let _ = send_event(&mut socket, &StreamEvent::SignedOut { signed_out: reason }).await;
    let _ = socket.send(Message::Close(None)).await;
}

/// Reads the first text message as `StreamAuth`.
async fn read_auth(socket: &mut WebSocket) -> Option<String> {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    while Instant::now() < deadline {
        match timeout_at(deadline, socket.recv()).await {
            Ok(Some(Ok(Message::Text(text)))) if Instant::now() < deadline => {
                return serde_json::from_str::<StreamAuth>(text.as_str())
                    .ok()
                    .map(|a| a.access);
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => return None,
        }
    }
    None
}

async fn run(state: AppState, mut socket: WebSocket, waiting: Unauthenticated) {
    let Some(token) = read_auth(&mut socket).await else {
        drop(waiting);
        return sign_out(socket, SignOutReason::InvalidToken).await;
    };
    let Ok(Some(auth)) = authenticate_access(&state, &token).await else {
        drop(waiting);
        return sign_out(socket, SignOutReason::InvalidToken).await;
    };
    drop(waiting);
    let mut sub = state.hub().subscribe(auth.user_id, auth.device_id);
    // A revoke between the check and the subscription would be missed: check again.
    if !matches!(authenticate_access(&state, &token).await, Ok(Some(_))) {
        return sign_out(socket, SignOutReason::Revoked).await;
    }
    if !send_event(&mut socket, &StreamEvent::Ready { ready: true }).await {
        return;
    }
    let every = state.ping_interval();
    let mut ping = interval(every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping.tick().await;
    let mut last_heard = Instant::now();
    loop {
        tokio::select! {
            message = sub.next() => match message {
                Some(HubMessage::Event(event)) => {
                    if !send_event(&mut socket, &event).await {
                        return;
                    }
                }
                Some(HubMessage::SignOut(reason)) => return sign_out(socket, reason).await,
                // Dropped by the hub as a slow reader: close; the client reconnects.
                None => {
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                }
            },
            _ = ping.tick() => {
                if last_heard.elapsed() > every * 3 {
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                }
                if let Ok(None) = authenticate_access(&state, &token).await {
                    return sign_out(socket, SignOutReason::InvalidToken).await;
                }
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => last_heard = Instant::now(),
            },
        }
    }
}
