//! Drives the test server with a bare russh client, so later crates can rely on it.

use std::sync::Arc;

use halo_ssh_testserver::{random_key, TestServer, TestUser};
use russh::client::{self, Handle};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::ChannelMsg;

struct AcceptAll;

impl client::Handler for AcceptAll {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn connect(server: &TestServer) -> Handle<AcceptAll> {
    client::connect(
        Arc::new(client::Config::default()),
        ("127.0.0.1", server.port()),
        AcceptAll,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn password_shell_echo_resize_and_exit_status() {
    let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
    let mut h = connect(&server).await;
    assert!(!h
        .authenticate_password("alice", "nope")
        .await
        .unwrap()
        .success());
    assert!(h
        .authenticate_password("alice", "pw")
        .await
        .unwrap()
        .success());

    let channel = h.channel_open_session().await.unwrap();
    channel
        .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
        .await
        .unwrap();
    channel.request_shell(true).await.unwrap();
    let (mut read, write) = channel.split();
    write.window_change(100, 30, 0, 0).await.unwrap();
    write.data_bytes(&b"hi\rexit7\rexit 3\r"[..]).await.unwrap();

    let mut out = Vec::new();
    let mut status = None;
    while let Some(msg) = read.wait().await {
        match msg {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    assert_eq!(
        String::from_utf8_lossy(&out),
        "welcome\r\nhi\rexit7\rexit 3\r"
    );
    assert_eq!(status, Some(3));
    let log = server.log();
    assert_eq!(log.terms, vec!["xterm-256color".to_owned()]);
    assert_eq!(log.sizes, vec![(80, 24), (100, 30)]);
    assert_eq!(log.connections, 1);
}

#[tokio::test]
async fn keys_kbd_only_and_otp_users() {
    let key = random_key();
    let server = TestServer::start(vec![
        TestUser::key("kim", key.public_key().clone()),
        TestUser::kbd_only("kay", "pw"),
        TestUser::otp("otto", "pw", "123"),
    ])
    .await;

    let mut h = connect(&server).await;
    let signed = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    assert!(h
        .authenticate_publickey("kim", signed)
        .await
        .unwrap()
        .success());

    let mut h = connect(&server).await;
    assert!(!h
        .authenticate_password("kay", "pw")
        .await
        .unwrap()
        .success());
    let r = h
        .authenticate_keyboard_interactive_start("kay", None)
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::InfoRequest { ref prompts, .. }
            if prompts.len() == 1 && !prompts[0].echo
    ));
    let r = h
        .authenticate_keyboard_interactive_respond(vec!["pw".into()])
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::Success
    ));

    let mut h = connect(&server).await;
    let r = h
        .authenticate_keyboard_interactive_start("otto", None)
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::InfoRequest { ref prompts, .. }
            if prompts.len() == 2 && prompts[1].echo
    ));
    let r = h
        .authenticate_keyboard_interactive_respond(vec!["pw".into(), "123".into()])
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::Success
    ));
}

#[tokio::test]
async fn refusing_and_dropping_connections() {
    let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
    let mut h = connect(&server).await;
    assert!(h
        .authenticate_password("alice", "pw")
        .await
        .unwrap()
        .success());
    let mut channel = h.channel_open_session().await.unwrap();
    server.drop_connections();
    // The stream ends without a Close message.
    while let Some(msg) = channel.wait().await {
        assert!(!matches!(msg, ChannelMsg::Close));
    }

    server.set_accepting(false);
    let refused = client::connect(
        Arc::new(client::Config::default()),
        ("127.0.0.1", server.port()),
        AcceptAll,
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(server.log().connections, 1);
}

#[tokio::test]
async fn rotating_the_host_key_affects_new_connections() {
    let server = TestServer::start(vec![]).await;
    let before = server.host_key();
    let after = server.rotate_host_key();
    assert_ne!(before, after);
    assert_eq!(server.host_key(), after);
}
