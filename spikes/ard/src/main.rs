// Throwaway spike 2: probe macOS Screen Sharing / Remote Management RFB auth.
// Connects to the user's own Mac (HALO_ARD_* from ~/.config/halo-spikes/.env),
// does the RFB 3.x handshake, logs the offered security types, tries ARD
// security type 30 (DH + AES-128), falls back to VNC type 2 (DES), then reads
// one framebuffer update and saves frame.png.
//
// Credentials are read into memory and used to build the auth messages only.
// They are NEVER printed, logged, or written to disk.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use cipher::generic_array::GenericArray;
use des::Des;
use flate2::{Decompress, FlushDecompress, Status};
use md5::{Digest, Md5};
use num_bigint::BigUint;
use num_traits::Zero;
use rand::RngCore;

const IO_TIMEOUT: Duration = Duration::from_secs(15);

// ---- RFB encodings we advertise ----
const ENC_RAW: i32 = 0;
const ENC_COPYRECT: i32 = 1;
const ENC_ZRLE: i32 = 16;

fn main() {
    if let Err(e) = run() {
        eprintln!("[FAIL] {e}");
        std::process::exit(1);
    }
}

struct Creds {
    host: String,
    port: u16,
    user: String,
    password: String,     // ARD password
    vnc_password: String, // VNC-auth fallback password
}

fn load_creds() -> io::Result<Creds> {
    // Load ~/.config/halo-spikes/.env without a dotenv crate. We never echo values.
    let home = env::var("HOME").map_err(|_| err("HOME not set"))?;
    let path = format!("{home}/.config/halo-spikes/.env");
    let text = fs::read_to_string(&path)
        .map_err(|e| err(&format!("cannot read {path}: {e}")))?;
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches('"').trim_matches('\'');
            map.insert(k.trim().to_string(), v.to_string());
        }
    }
    let get = |k: &str| -> io::Result<String> {
        match map.get(k) {
            Some(v) if !v.is_empty() => Ok(v.clone()),
            _ => Err(err(&format!("{k} is empty or missing in .env"))),
        }
    };
    Ok(Creds {
        host: get("HALO_ARD_HOST")?,
        port: get("HALO_ARD_PORT")?.parse().map_err(|_| err("bad HALO_ARD_PORT"))?,
        user: get("HALO_ARD_USER")?,
        password: get("HALO_ARD_PASSWORD")?,
        vnc_password: get("HALO_VNC_PASSWORD")?,
    })
}

fn run() -> io::Result<()> {
    let creds = load_creds()?;
    println!("[*] connecting to {}:{} ...", creds.host, creds.port);
    let mut s = TcpStream::connect((creds.host.as_str(), creds.port))?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    s.set_nodelay(true)?;

    // ---- ProtocolVersion handshake ----
    let mut ver = [0u8; 12];
    s.read_exact(&mut ver)?;
    let server_ver = String::from_utf8_lossy(&ver);
    println!("[*] server version: {:?}", server_ver.trim_end());
    // Reply 003.008 to use the type-list security negotiation (works against
    // Apple's non-standard 003.889 banner too).
    s.write_all(b"RFB 003.008\n")?;

    // ---- Security types ----
    let n = read_u8(&mut s)?;
    if n == 0 {
        let reason = read_string(&mut s)?;
        return Err(err(&format!("server refused at security negotiation: {reason}")));
    }
    let mut types = vec![0u8; n as usize];
    s.read_exact(&mut types)?;
    println!("[*] offered security types ({n}): {:?}", types);
    for t in &types {
        println!("      - {t} = {}", sectype_name(*t));
    }

    // Choose: prefer 30 (ARD), else 2 (VNC).
    let chosen = if types.contains(&30) {
        30
    } else if types.contains(&2) {
        2
    } else {
        return Err(err(&format!(
            "neither type 30 nor type 2 offered; got {types:?}"
        )));
    };
    println!("[*] choosing security type {chosen} ({})", sectype_name(chosen));
    s.write_all(&[chosen])?;

    match chosen {
        30 => ard_auth(&mut s, &creds)?,
        2 => vnc_auth(&mut s, &creds.vnc_password)?,
        _ => unreachable!(),
    }

    // ---- SecurityResult ----
    let result = read_u32(&mut s)?;
    if result != 0 {
        // RFB 3.8 appends a reason string on failure.
        let reason = read_string(&mut s).unwrap_or_else(|_| "<no reason>".into());
        return Err(err(&format!(
            "[AUTH FAILED] type {chosen}: SecurityResult={result} reason={reason}"
        )));
    }
    println!("[PASS] authentication OK via security type {chosen}");

    // ---- ClientInit / ServerInit ----
    s.write_all(&[1])?; // shared = 1
    let si = read_server_init(&mut s)?;
    println!(
        "[*] ServerInit: {}x{}, name={:?}",
        si.width, si.height, si.name
    );
    println!(
        "[*] pixel format: bpp={} depth={} big_endian={} true_color={} \
         max(r,g,b)=({},{},{}) shift(r,g,b)=({},{},{})",
        si.pf.bpp, si.pf.depth, si.pf.big_endian, si.pf.true_color,
        si.pf.red_max, si.pf.green_max, si.pf.blue_max,
        si.pf.red_shift, si.pf.green_shift, si.pf.blue_shift
    );

    // ---- Force a known 32bpp little-endian BGRX format (CPIXEL = 3 bytes) ----
    set_pixel_format(&mut s)?;

    // ---- Advertise encodings (ZRLE preferred, Raw as safe fallback) ----
    set_encodings(&mut s, &[ENC_ZRLE, ENC_COPYRECT, ENC_RAW])?;

    // ---- Request one full framebuffer update ----
    framebuffer_update_request(&mut s, false, 0, 0, si.width, si.height)?;

    let mut fb = Framebuffer::new(si.width as usize, si.height as usize);
    let used = read_one_update(&mut s, &mut fb)?;
    println!("[*] encodings seen in update: {:?}", used);

    fb.save_png("frame.png")?;
    println!("[PASS] decoded a frame and wrote frame.png ({}x{})", fb.w, fb.h);
    Ok(())
}

// ===================== Security type 30: ARD (DH + AES-128) =====================

fn ard_auth(s: &mut TcpStream, creds: &Creds) -> io::Result<()> {
    // Server DH parameters: g(2) keyLen(2) prime[keyLen] serverPub[keyLen]
    let g = read_u16(s)?;
    let key_len = read_u16(s)? as usize;
    let mut prime = vec![0u8; key_len];
    s.read_exact(&mut prime)?;
    let mut server_pub = vec![0u8; key_len];
    s.read_exact(&mut server_pub)?;
    println!("[*] ARD DH: generator={g} keyLen={key_len} bytes");

    let p = BigUint::from_bytes_be(&prime);
    if p.is_zero() {
        return Err(err("ARD prime modulus is zero"));
    }
    let g_big = BigUint::from(g);

    // Private key: key_len random bytes.
    let mut priv_bytes = vec![0u8; key_len];
    rand::thread_rng().fill_bytes(&mut priv_bytes);
    let priv_key = BigUint::from_bytes_be(&priv_bytes);

    // Public: g^priv mod p ; Shared: serverPub^priv mod p
    let client_pub = g_big.modpow(&priv_key, &p);
    let server_pub_big = BigUint::from_bytes_be(&server_pub);
    let secret = server_pub_big.modpow(&priv_key, &p);

    // MD5 of the shared secret, serialized to exactly key_len big-endian bytes.
    let secret_bytes = left_pad_be(&secret.to_bytes_be(), key_len);
    let aes_key = Md5::digest(&secret_bytes); // 16 bytes

    // Credentials block: username[64] + password[64], each NUL-terminated and
    // padded with random bytes, then AES-128-ECB encrypted (8 blocks).
    let mut cred = [0u8; 128];
    rand::thread_rng().fill_bytes(&mut cred);
    write_field(&mut cred[0..64], &creds.user);
    write_field(&mut cred[64..128], &creds.password);
    aes128_ecb_encrypt(&aes_key, &mut cred);

    // Client public, serialized to key_len big-endian bytes.
    let client_pub_bytes = left_pad_be(&client_pub.to_bytes_be(), key_len);

    let mut out = Vec::with_capacity(128 + key_len);
    out.extend_from_slice(&cred);
    out.extend_from_slice(&client_pub_bytes);
    s.write_all(&out)?;
    // Scrub plaintext credential block from memory.
    cred.iter_mut().for_each(|b| *b = 0);
    Ok(())
}

fn write_field(dst: &mut [u8], value: &str) {
    // value bytes (truncated to 63), then a NUL; rest keeps the random fill.
    let bytes = value.as_bytes();
    let n = bytes.len().min(63);
    dst[..n].copy_from_slice(&bytes[..n]);
    dst[n] = 0;
}

fn left_pad_be(bytes: &[u8], len: usize) -> Vec<u8> {
    if bytes.len() >= len {
        bytes[bytes.len() - len..].to_vec()
    } else {
        let mut v = vec![0u8; len - bytes.len()];
        v.extend_from_slice(bytes);
        v
    }
}

fn aes128_ecb_encrypt(key: &[u8], data: &mut [u8]) {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    for block in data.chunks_mut(16) {
        let b = GenericArray::from_mut_slice(block);
        cipher.encrypt_block(b);
    }
}

// ===================== Security type 2: VNC auth (DES) =====================

fn vnc_auth(s: &mut TcpStream, password: &str) -> io::Result<()> {
    let mut challenge = [0u8; 16];
    s.read_exact(&mut challenge)?;

    // Key = first 8 bytes of password (NUL-padded), each byte bit-reversed.
    let mut key = [0u8; 8];
    let pw = password.as_bytes();
    for i in 0..8 {
        let byte = if i < pw.len() { pw[i] } else { 0 };
        key[i] = byte.reverse_bits();
    }
    let cipher = Des::new(GenericArray::from_slice(&key));
    for block in challenge.chunks_mut(8) {
        let b = GenericArray::from_mut_slice(block);
        cipher.encrypt_block(b);
    }
    s.write_all(&challenge)?;
    Ok(())
}

// ===================== ServerInit / pixel format =====================

#[derive(Clone)]
struct PixelFormat {
    bpp: u8,
    depth: u8,
    big_endian: u8,
    true_color: u8,
    red_max: u16,
    green_max: u16,
    blue_max: u16,
    red_shift: u8,
    green_shift: u8,
    blue_shift: u8,
}

struct ServerInit {
    width: u16,
    height: u16,
    pf: PixelFormat,
    name: String,
}

fn read_server_init(s: &mut TcpStream) -> io::Result<ServerInit> {
    let width = read_u16(s)?;
    let height = read_u16(s)?;
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf)?;
    let pf = PixelFormat {
        bpp: pf[0],
        depth: pf[1],
        big_endian: pf[2],
        true_color: pf[3],
        red_max: u16::from_be_bytes([pf[4], pf[5]]),
        green_max: u16::from_be_bytes([pf[6], pf[7]]),
        blue_max: u16::from_be_bytes([pf[8], pf[9]]),
        red_shift: pf[10],
        green_shift: pf[11],
        blue_shift: pf[12],
    };
    let name = read_string(s)?;
    Ok(ServerInit { width, height, pf, name })
}

fn set_pixel_format(s: &mut TcpStream) -> io::Result<()> {
    // msg type 0, 3 pad, then 16-byte pixel format.
    // 32bpp, depth 24, little-endian, true-colour, shifts R16 G8 B0 => bytes B,G,R,X.
    let msg: [u8; 20] = [
        0, 0, 0, 0, // type + padding
        32, 24, 0, 1, // bpp, depth, big_endian=0, true_color=1
        0, 255, 0, 255, 0, 255, // red_max, green_max, blue_max (be u16 each)
        16, 8, 0, // red_shift, green_shift, blue_shift
        0, 0, 0, // padding
    ];
    s.write_all(&msg)?;
    Ok(())
}

fn set_encodings(s: &mut TcpStream, encs: &[i32]) -> io::Result<()> {
    let mut msg = vec![2u8, 0]; // type, padding
    msg.extend_from_slice(&(encs.len() as u16).to_be_bytes());
    for e in encs {
        msg.extend_from_slice(&e.to_be_bytes());
    }
    s.write_all(&msg)?;
    Ok(())
}

fn framebuffer_update_request(
    s: &mut TcpStream,
    incremental: bool,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
) -> io::Result<()> {
    let mut msg = vec![3u8, if incremental { 1 } else { 0 }];
    msg.extend_from_slice(&x.to_be_bytes());
    msg.extend_from_slice(&y.to_be_bytes());
    msg.extend_from_slice(&w.to_be_bytes());
    msg.extend_from_slice(&h.to_be_bytes());
    s.write_all(&msg)?;
    Ok(())
}

// ===================== Framebuffer + decoders =====================

struct Framebuffer {
    w: usize,
    h: usize,
    px: Vec<u8>, // BGRA, 4 bytes/pixel
}

impl Framebuffer {
    fn new(w: usize, h: usize) -> Self {
        Framebuffer { w, h, px: vec![0u8; w * h * 4] }
    }

    fn put(&mut self, x: usize, y: usize, bgr: [u8; 3]) {
        if x >= self.w || y >= self.h {
            return;
        }
        let i = (y * self.w + x) * 4;
        self.px[i] = bgr[0];
        self.px[i + 1] = bgr[1];
        self.px[i + 2] = bgr[2];
        self.px[i + 3] = 255;
    }

    fn save_png(&self, path: &str) -> io::Result<()> {
        // Convert BGRA -> RGBA for PNG.
        let mut rgba = vec![0u8; self.w * self.h * 4];
        for i in 0..(self.w * self.h) {
            rgba[i * 4] = self.px[i * 4 + 2];
            rgba[i * 4 + 1] = self.px[i * 4 + 1];
            rgba[i * 4 + 2] = self.px[i * 4];
            rgba[i * 4 + 3] = 255;
        }
        let file = fs::File::create(path)?;
        let w = io::BufWriter::new(file);
        let mut enc = png::Encoder::new(w, self.w as u32, self.h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(to_io)?;
        writer.write_image_data(&rgba).map_err(to_io)?;
        Ok(())
    }
}

struct Rect {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    enc: i32,
}

fn read_one_update(s: &mut TcpStream, fb: &mut Framebuffer) -> io::Result<Vec<String>> {
    // One ZLIB stream is shared across the whole session for ZRLE.
    let mut zlib = Decompress::new(true);
    let mut seen = Vec::new();

    loop {
        let msg_type = read_u8(s)?;
        match msg_type {
            0 => {
                let _pad = read_u8(s)?;
                let nrects = read_u16(s)?;
                println!("[*] FramebufferUpdate: {nrects} rectangle(s)");
                for _ in 0..nrects {
                    let r = Rect {
                        x: read_u16(s)?,
                        y: read_u16(s)?,
                        w: read_u16(s)?,
                        h: read_u16(s)?,
                        enc: read_i32(s)?,
                    };
                    let label = enc_name(r.enc);
                    if !seen.contains(&label) {
                        seen.push(label.clone());
                    }
                    match r.enc {
                        ENC_RAW => decode_raw(s, fb, &r)?,
                        ENC_COPYRECT => decode_copyrect(s, fb, &r)?,
                        ENC_ZRLE => decode_zrle(s, fb, &r, &mut zlib)?,
                        -223 => { /* DesktopSize pseudo-encoding: no data */ }
                        -239 | -240 => { /* cursor pseudo-encodings */ consume_cursor(s, &r)?; }
                        other => {
                            return Err(err(&format!(
                                "unsupported encoding {other} ({}) for a real rect",
                                enc_name(other)
                            )));
                        }
                    }
                }
                // We asked for one full update; one FramebufferUpdate is enough.
                return Ok(seen);
            }
            2 => { /* Bell */ }
            3 => {
                // ServerCutText: type already read; 3 pad + u32 len + text
                let mut pad = [0u8; 3];
                s.read_exact(&mut pad)?;
                let _ = read_string(s)?;
            }
            other => {
                return Err(err(&format!("unexpected server message type {other}")));
            }
        }
    }
}

fn decode_raw(s: &mut TcpStream, fb: &mut Framebuffer, r: &Rect) -> io::Result<()> {
    let n = r.w as usize * r.h as usize * 4;
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)?;
    for row in 0..r.h as usize {
        for col in 0..r.w as usize {
            let i = (row * r.w as usize + col) * 4;
            // bytes are B,G,R,X (little-endian, shifts B0 G8 R16)
            fb.put(r.x as usize + col, r.y as usize + row, [buf[i], buf[i + 1], buf[i + 2]]);
        }
    }
    Ok(())
}

fn decode_copyrect(s: &mut TcpStream, fb: &mut Framebuffer, r: &Rect) -> io::Result<()> {
    let src_x = read_u16(s)? as usize;
    let src_y = read_u16(s)? as usize;
    // Copy row by row; snapshot source to avoid overlap issues.
    let mut tmp = vec![0u8; r.w as usize * r.h as usize * 4];
    for row in 0..r.h as usize {
        for col in 0..r.w as usize {
            let sx = src_x + col;
            let sy = src_y + row;
            if sx < fb.w && sy < fb.h {
                let si = (sy * fb.w + sx) * 4;
                let ti = (row * r.w as usize + col) * 4;
                tmp[ti..ti + 4].copy_from_slice(&fb.px[si..si + 4]);
            }
        }
    }
    for row in 0..r.h as usize {
        for col in 0..r.w as usize {
            let ti = (row * r.w as usize + col) * 4;
            fb.put(
                r.x as usize + col,
                r.y as usize + row,
                [tmp[ti], tmp[ti + 1], tmp[ti + 2]],
            );
        }
    }
    Ok(())
}

// ---- ZRLE ----

fn decode_zrle(
    s: &mut TcpStream,
    fb: &mut Framebuffer,
    r: &Rect,
    zlib: &mut Decompress,
) -> io::Result<()> {
    let clen = read_u32(s)? as usize;
    let mut comp = vec![0u8; clen];
    s.read_exact(&mut comp)?;
    let data = inflate(zlib, &comp)?;
    let mut cur = Cursor::new(&data);

    // Tiles are 64x64, row-major across the rectangle.
    let mut ty = 0usize;
    while ty < r.h as usize {
        let th = (r.h as usize - ty).min(64);
        let mut tx = 0usize;
        while tx < r.w as usize {
            let tw = (r.w as usize - tx).min(64);
            decode_zrle_tile(&mut cur, fb, r.x as usize + tx, r.y as usize + ty, tw, th)?;
            tx += 64;
        }
        ty += 64;
    }
    Ok(())
}

fn decode_zrle_tile(
    cur: &mut Cursor,
    fb: &mut Framebuffer,
    ox: usize,
    oy: usize,
    tw: usize,
    th: usize,
) -> io::Result<()> {
    let sub = cur.u8()?;
    let rle = sub & 0x80 != 0;
    let palette_size = (sub & 0x7f) as usize;

    if !rle && palette_size == 0 {
        // Raw CPIXELs
        for row in 0..th {
            for col in 0..tw {
                let p = cur.cpixel()?;
                fb.put(ox + col, oy + row, p);
            }
        }
        return Ok(());
    }
    if !rle && palette_size == 1 {
        // Solid tile
        let p = cur.cpixel()?;
        for row in 0..th {
            for col in 0..tw {
                fb.put(ox + col, oy + row, p);
            }
        }
        return Ok(());
    }
    if !rle && palette_size >= 2 {
        // Packed palette
        let palette = read_palette(cur, palette_size)?;
        let bits = if palette_size <= 2 {
            1
        } else if palette_size <= 4 {
            2
        } else {
            4
        };
        for row in 0..th {
            let mut bitbuf = 0u32;
            let mut nbits = 0u32;
            for col in 0..tw {
                if nbits == 0 {
                    bitbuf = cur.u8()? as u32;
                    nbits = 8;
                }
                nbits -= bits as u32;
                let idx = ((bitbuf >> nbits) & ((1 << bits) - 1)) as usize;
                let p = *palette.get(idx).unwrap_or(&[0, 0, 0]);
                fb.put(ox + col, oy + row, p);
            }
            // rows are byte-aligned; leftover bits in bitbuf are discarded
        }
        return Ok(());
    }
    if rle && palette_size == 0 {
        // Plain RLE
        let mut count = 0usize;
        let total = tw * th;
        while count < total {
            let p = cur.cpixel()?;
            let run = cur.run_length()?;
            for _ in 0..run {
                if count >= total {
                    break;
                }
                let (col, row) = (count % tw, count / tw);
                fb.put(ox + col, oy + row, p);
                count += 1;
            }
        }
        return Ok(());
    }
    // rle && palette_size >= 2 : palette RLE
    let palette = read_palette(cur, palette_size)?;
    let mut count = 0usize;
    let total = tw * th;
    while count < total {
        let b = cur.u8()? as usize;
        let idx = b & 0x7f;
        let run = if b & 0x80 != 0 { cur.run_length()? } else { 1 };
        let p = *palette.get(idx).unwrap_or(&[0, 0, 0]);
        for _ in 0..run {
            if count >= total {
                break;
            }
            let (col, row) = (count % tw, count / tw);
            fb.put(ox + col, oy + row, p);
            count += 1;
        }
    }
    Ok(())
}

fn read_palette(cur: &mut Cursor, size: usize) -> io::Result<Vec<[u8; 3]>> {
    let mut v = Vec::with_capacity(size);
    for _ in 0..size {
        v.push(cur.cpixel()?);
    }
    Ok(v)
}

/// Inflate `input` through the persistent ZRLE stream, returning all output
/// bytes produced (servers flush with Z_SYNC_FLUSH after each rectangle).
fn inflate(zlib: &mut Decompress, input: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 4);
    let mut buf = [0u8; 16384];
    let mut in_off = 0usize;
    loop {
        let in_before = zlib.total_in();
        let out_before = zlib.total_out();
        let status = zlib
            .decompress(&input[in_off..], &mut buf, FlushDecompress::Sync)
            .map_err(to_io)?;
        let consumed = (zlib.total_in() - in_before) as usize;
        let produced = (zlib.total_out() - out_before) as usize;
        in_off += consumed;
        out.extend_from_slice(&buf[..produced]);
        match status {
            Status::StreamEnd => break,
            _ => {
                // Done when all input is consumed and this flush produced less
                // than a full buffer (no more pending output).
                if in_off >= input.len() && produced < buf.len() {
                    break;
                }
                if consumed == 0 && produced == 0 {
                    break;
                }
            }
        }
    }
    Ok(out)
}

fn consume_cursor(s: &mut TcpStream, r: &Rect) -> io::Result<()> {
    // Rich cursor / cursor-with-alpha: pixels + bitmask. Just drain the bytes.
    let w = r.w as usize;
    let h = r.h as usize;
    let pixels = w * h * 4; // our bpp is 32
    let mask = ((w + 7) / 8) * h;
    let mut buf = vec![0u8; pixels + mask];
    s.read_exact(&mut buf)?;
    Ok(())
}

// ===================== small byte cursor over decompressed data =====================

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Cursor { data, pos: 0 }
    }
    fn u8(&mut self) -> io::Result<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or_else(|| err("ZRLE stream underrun"))?;
        self.pos += 1;
        Ok(b)
    }
    /// CPIXEL for our 32bpp depth-24 format = 3 bytes, least-significant first:
    /// bytes are B, G, R (shifts B0 G8 R16).
    fn cpixel(&mut self) -> io::Result<[u8; 3]> {
        let b = self.u8()?;
        let g = self.u8()?;
        let r = self.u8()?;
        Ok([b, g, r])
    }
    fn run_length(&mut self) -> io::Result<usize> {
        // length-1 encoded as a sequence of bytes; 255 means "continue".
        let mut len = 1usize;
        loop {
            let b = self.u8()?;
            len += b as usize;
            if b != 255 {
                break;
            }
        }
        Ok(len)
    }
}

// ===================== byte helpers =====================

fn read_u8(s: &mut TcpStream) -> io::Result<u8> {
    let mut b = [0u8; 1];
    s.read_exact(&mut b)?;
    Ok(b[0])
}
fn read_u16(s: &mut TcpStream) -> io::Result<u16> {
    let mut b = [0u8; 2];
    s.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
fn read_u32(s: &mut TcpStream) -> io::Result<u32> {
    let mut b = [0u8; 4];
    s.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn read_i32(s: &mut TcpStream) -> io::Result<i32> {
    Ok(read_u32(s)? as i32)
}
fn read_string(s: &mut TcpStream) -> io::Result<String> {
    let len = read_u32(s)? as usize;
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn sectype_name(t: u8) -> &'static str {
    match t {
        0 => "Invalid",
        1 => "None",
        2 => "VNC Authentication (DES)",
        5 => "RA2",
        6 => "RA2ne",
        16 => "Tight",
        18 => "TLS",
        19 => "VeNCrypt",
        20 => "SASL",
        30 => "Apple ARD (Diffie-Hellman + AES-128)",
        33 => "Apple (type 33, undocumented)",
        35 => "Apple (type 35, undocumented)",
        36 => "Apple (type 36, undocumented)",
        _ => "unknown",
    }
}

fn enc_name(e: i32) -> String {
    match e {
        0 => "Raw".into(),
        1 => "CopyRect".into(),
        2 => "RRE".into(),
        5 => "Hextile".into(),
        16 => "ZRLE".into(),
        7 => "Tight".into(),
        -223 => "DesktopSize(pseudo)".into(),
        -239 => "Cursor(pseudo)".into(),
        -240 => "XCursor(pseudo)".into(),
        other => format!("enc({other})"),
    }
}

fn err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Other, msg.to_string())
}
fn to_io<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.to_string())
}
