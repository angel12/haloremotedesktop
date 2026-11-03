//! Real Proxmox replies recorded by the `capture` example parse with the
//! matching parser. Skips when no fixture has been recorded yet.

use std::fs;
use std::path::PathBuf;

use halo_proto_proxmox::model::{
    parse_resources, parse_status, parse_task, parse_upid, parse_vncproxy,
};

#[test]
fn every_recorded_fixture_parses() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut checked = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        // `qemu-status.json` and `lxc-status.json` are both a status reply.
        let reply = name.rsplit('-').next().unwrap_or(&name);
        let body = fs::read(&path).unwrap();
        let outcome = match reply {
            "status" => parse_status(&body).map(drop),
            "guests" => parse_resources(&body).map(drop),
            "vncproxy" => parse_vncproxy(&body).map(drop),
            "task" => parse_task(&body).map(drop),
            "upid" => parse_upid(&body).map(drop),
            // Not a Proxmox reply (the VNC handshake summary).
            _ => continue,
        };
        assert!(outcome.is_ok(), "{name}.json: {outcome:?}");
        checked += 1;
    }
    println!("{checked} fixture(s) checked");
}
