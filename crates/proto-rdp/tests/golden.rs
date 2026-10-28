//! Golden frames: recordings of real Windows sessions (spec §10), replayed
//! into the decoder. Each `tests/fixtures/<name>.hrdpcap` has a
//! `<name>.sha256` with the replayed image's hash.

use std::path::Path;

use halo_proto_rdp::capture::{image_hash, replay};

#[test]
fn recordings_replay_to_their_golden_hashes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return; // No recordings yet.
    };
    let mut checked = 0;
    for entry in entries {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "hrdpcap") {
            continue;
        }
        let want = std::fs::read_to_string(path.with_extension("sha256"))
            .unwrap_or_else(|_| panic!("{} has no .sha256", path.display()));
        let (_, _, px) = replay(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(image_hash(&px), want.trim(), "{}", path.display());
        checked += 1;
    }
    eprintln!("{checked} golden recordings checked");
}
