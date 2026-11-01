//! A recording replays to the frame the live session showed. Its own test
//! binary, since recording is switched on by an environment variable.
#![cfg(feature = "capture")]

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::capture::{image_hash, replay};
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::{connect, ConnectParams, RdpCredential};
use halo_rdp_testserver::{pattern, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use zeroize::Zeroizing;

#[tokio::test]
async fn a_recording_replays_to_the_same_frame() {
    let dir = std::env::temp_dir().join(format!("halo-capture-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.hrdpcap");
    std::env::set_var("HALO_RDP_CAPTURE", &path);

    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let mut params = ConnectParams::new("127.0.0.1", server.port());
    params.desktop = DisplayRequest::fit(320, 200, 100);
    let credential = RdpCredential::new(USER, "", Zeroizing::new(PASSWORD.into()));
    let connected = connect(&params)
        .await
        .unwrap()
        .sign_in(Some(&credential))
        .await
        .unwrap();
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (reader, writer) = connected.start(fb.clone());
    let want = pattern(320, 200);
    let shows = || {
        fb.size() == (320, 200)
            && fb.write(|px| {
                (0..200).all(|y| {
                    (0..320).all(|x| {
                        let i = (y * 320 + x) as usize * 4;
                        px.pixel(x, y)[..3] == want[i..i + 3]
                    })
                })
            })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !shows() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pattern never showed");
    writer.close().await;
    drop(reader);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (w, h, px) = replay(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!((w, h), (320, 200));
    let opaque: Vec<u8> = want
        .chunks(4)
        .flat_map(|p| [p[0], p[1], p[2], 0xff])
        .collect();
    let replayed: Vec<u8> = px
        .chunks(4)
        .flat_map(|p| [p[0], p[1], p[2], 0xff])
        .collect();
    assert_eq!(image_hash(&replayed), image_hash(&opaque));
    std::fs::remove_dir_all(&dir).unwrap();
}
