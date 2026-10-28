//! Prints the hash a recording replays to, for its `.sha256` file:
//! `cargo run -p halo-proto-rdp --example replay -- <file.hrdpcap>`.

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: replay <file.hrdpcap>");
    let bytes = std::fs::read(&path).expect("read the recording");
    let (w, h, px) = halo_proto_rdp::capture::replay(&bytes).expect("replay");
    println!("{}", halo_proto_rdp::capture::image_hash(&px));
    eprintln!("{w}x{h}, {} bytes recorded", bytes.len());
}
