//! RFB 3.8 wire formats (RFC 6143), big-endian. Encoders for both directions,
//! so the client and the test server share one definition.

pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_CURSOR: i32 = -239;
pub const ENC_DESKTOP_SIZE: i32 = -223;
pub const ENC_EXTENDED_DESKTOP_SIZE: i32 = -308;
/// Apple's 8×8 tiles, Screen Sharing's "Adaptive quality" (undocumented;
/// decoded by `crate::adaptive`).
pub const ENC_APPLE_ADAPTIVE: i32 = 1011;

/// What the client asks for, in preference order.
pub const CLIENT_ENCODINGS: [i32; 6] = [
    ENC_ZRLE,
    ENC_COPYRECT,
    ENC_RAW,
    ENC_CURSOR,
    ENC_DESKTOP_SIZE,
    ENC_EXTENDED_DESKTOP_SIZE,
];

/// Apple's cursor shapes: a u32 cache id, a u32 length and that many bytes
/// of zlib, or a length of 0 to show a shape stored earlier.
pub const ENC_APPLE_CURSOR: i32 = 1104;

/// Apple's display layout: a u16 length and that many bytes. It clears
/// pushed updates' arming.
pub const ENC_APPLE_LAYOUT: i32 = 1105;

/// What a Mac is asked for in Adaptive quality. Like Apple's viewer, this
/// puts the tiles first, then ZRLE (the lossless codec the Mac remembers),
/// and leaves out CopyRect. A Mac sends only the first codec it knows.
pub const ADAPTIVE_ENCODINGS: [i32; 8] = [
    ENC_APPLE_ADAPTIVE,
    ENC_ZRLE,
    ENC_RAW,
    ENC_CURSOR,
    ENC_DESKTOP_SIZE,
    ENC_EXTENDED_DESKTOP_SIZE,
    ENC_APPLE_CURSOR,
    ENC_APPLE_LAYOUT,
];

pub const SEC_NONE: u8 = 1;
pub const SEC_VNC: u8 = 2;
pub const SEC_ARD: u8 = 30;

// Client → server message types.
pub const C_SET_PIXEL_FORMAT: u8 = 0;
pub const C_SET_ENCODINGS: u8 = 2;
pub const C_UPDATE_REQUEST: u8 = 3;
pub const C_KEY: u8 = 4;
pub const C_POINTER: u8 = 5;
pub const C_CUT_TEXT: u8 = 6;
pub const C_SET_DESKTOP_SIZE: u8 = 251;

// Server → client message types.
pub const S_UPDATE: u8 = 0;
pub const S_COLOUR_MAP: u8 = 1;
pub const S_BELL: u8 = 2;
pub const S_CUT_TEXT: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// 32 bpp, depth 24, little-endian, R at bits 16–23: bytes in memory are
    /// B, G, R, X — the framebuffer's BGRA layout. ZRLE then sends 3-byte
    /// CPIXELs (B, G, R).
    pub const BGRX: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_colour: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.bits_per_pixel;
        b[1] = self.depth;
        b[2] = self.big_endian as u8;
        b[3] = self.true_colour as u8;
        b[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        b[10] = self.red_shift;
        b[11] = self.green_shift;
        b[12] = self.blue_shift;
        b
    }

    pub fn from_bytes(b: &[u8; 16]) -> PixelFormat {
        PixelFormat {
            bits_per_pixel: b[0],
            depth: b[1],
            big_endian: b[2] != 0,
            true_colour: b[3] != 0,
            red_max: u16::from_be_bytes([b[4], b[5]]),
            green_max: u16::from_be_bytes([b[6], b[7]]),
            blue_max: u16::from_be_bytes([b[8], b[9]]),
            red_shift: b[10],
            green_shift: b[11],
            blue_shift: b[12],
        }
    }
}

/// RFB text is Latin-1; anything else becomes `?`.
pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

pub fn from_latin1(bytes: &[u8]) -> String {
    from_latin1_limited(bytes, usize::MAX)
        .expect("Latin-1 expands to at most two bytes per character")
}

pub(crate) fn from_latin1_limited(bytes: &[u8], limit: usize) -> Option<String> {
    // The event queue charges capacity, so avoid geometric growth even for
    // text that fits the limit exactly.
    let len = bytes.len() + bytes.iter().filter(|b| !b.is_ascii()).count();
    if len > limit {
        return None;
    }
    let mut text = String::with_capacity(len);
    text.extend(bytes.iter().copied().map(char::from));
    Some(text)
}

// ---------- client → server ----------

pub fn set_pixel_format(pf: &PixelFormat) -> Vec<u8> {
    let mut m = vec![C_SET_PIXEL_FORMAT, 0, 0, 0];
    m.extend_from_slice(&pf.to_bytes());
    m
}

pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut m = vec![C_SET_ENCODINGS, 0];
    m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

pub fn update_request(incremental: bool, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
    let mut m = vec![C_UPDATE_REQUEST, incremental as u8];
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m
}

pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut m = vec![C_KEY, down as u8, 0, 0];
    m.extend_from_slice(&keysym.to_be_bytes());
    m
}

pub fn pointer_event(mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut m = vec![C_POINTER, mask];
    m.extend_from_slice(&x.to_be_bytes());
    m.extend_from_slice(&y.to_be_bytes());
    m
}

pub fn client_cut_text(text: &str) -> Vec<u8> {
    let bytes = to_latin1(text);
    let mut m = vec![C_CUT_TEXT, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

/// SetDesktopSize with one screen covering the whole desktop.
pub fn set_desktop_size(w: u16, h: u16, screen_id: u32, flags: u32) -> Vec<u8> {
    let mut m = vec![C_SET_DESKTOP_SIZE, 0];
    m.extend_from_slice(&w.to_be_bytes());
    m.extend_from_slice(&h.to_be_bytes());
    m.extend_from_slice(&[1, 0]);
    m.extend_from_slice(&screen(screen_id, 0, 0, w, h, flags));
    m
}

/// One ExtendedDesktopSize screen entry: id, x, y, w, h, flags.
pub fn screen(id: u32, x: u16, y: u16, w: u16, h: u16, flags: u32) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[0..4].copy_from_slice(&id.to_be_bytes());
    s[4..6].copy_from_slice(&x.to_be_bytes());
    s[6..8].copy_from_slice(&y.to_be_bytes());
    s[8..10].copy_from_slice(&w.to_be_bytes());
    s[10..12].copy_from_slice(&h.to_be_bytes());
    s[12..16].copy_from_slice(&flags.to_be_bytes());
    s
}

// ---------- server → client ----------

pub fn update_header(rects: u16) -> Vec<u8> {
    let mut m = vec![S_UPDATE, 0];
    m.extend_from_slice(&rects.to_be_bytes());
    m
}

pub fn rect_header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut m = Vec::with_capacity(12);
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m.extend_from_slice(&encoding.to_be_bytes());
    m
}

pub fn server_cut_text(text: &str) -> Vec<u8> {
    let bytes = to_latin1(text);
    let mut m = vec![S_CUT_TEXT, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

/// ServerInit: size, pixel format, name.
pub fn server_init(w: u16, h: u16, pf: &PixelFormat, name: &str) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&w.to_be_bytes());
    m.extend_from_slice(&h.to_be_bytes());
    m.extend_from_slice(&pf.to_bytes());
    m.extend_from_slice(&(name.len() as u32).to_be_bytes());
    m.extend_from_slice(name.as_bytes());
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_format_round_trips_and_bgrx_is_little_endian_r16() {
        let b = PixelFormat::BGRX.to_bytes();
        assert_eq!(&b[..4], &[32, 24, 0, 1]);
        assert_eq!(&b[10..13], &[16, 8, 0]);
        assert_eq!(PixelFormat::from_bytes(&b), PixelFormat::BGRX);
    }

    #[test]
    fn client_messages_match_rfc_6143() {
        assert_eq!(
            update_request(true, 1, 2, 640, 480),
            vec![3, 1, 0, 1, 0, 2, 0x02, 0x80, 0x01, 0xE0]
        );
        assert_eq!(key_event(true, 0xff0d), vec![4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(pointer_event(0b101, 300, 7), vec![5, 5, 1, 44, 0, 7]);
        assert_eq!(
            set_encodings(&[16, -239]),
            vec![2, 0, 0, 2, 0, 0, 0, 16, 0xff, 0xff, 0xff, 0x11]
        );
        let m = set_desktop_size(1280, 720, 7, 0);
        assert_eq!(&m[..8], &[251, 0, 0x05, 0x00, 0x02, 0xD0, 1, 0]);
        assert_eq!(&m[8..12], &[0, 0, 0, 7]);
        assert_eq!(m.len(), 24);
    }

    #[test]
    fn text_is_latin_1() {
        assert_eq!(
            client_cut_text("é→a"),
            vec![6, 0, 0, 0, 0, 0, 0, 3, 0xE9, b'?', b'a']
        );
        assert_eq!(from_latin1(&[0x63, 0x61, 0x66, 0xE9]), "café");
    }
}
