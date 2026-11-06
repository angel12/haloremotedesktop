//! What the `capture` example recorded from a real KVM parses with the
//! shipping parsers, and its video decodes. Passes, with a note, for every
//! file not recorded yet.

mod common;

use std::path::PathBuf;

#[test]
fn every_recorded_fixture_checks_out() {
    common::check_all(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
}
