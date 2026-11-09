//! RFC 6238 TOTP: HMAC-SHA1, 6 digits, 30-second steps, ±1 step accepted.

use std::fmt;

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha1::Sha1;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::AuthError;

pub const TOTP_STEP_SECS: u64 = 30;
pub const TOTP_DIGITS: u32 = 6;
/// 160 bits, the RFC 4226 recommendation for HMAC-SHA1.
pub const TOTP_SECRET_BYTES: usize = 20;

/// A TOTP shared secret. Never logged; wiped on drop.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct TotpSecret(Vec<u8>);

impl TotpSecret {
    pub fn generate() -> Self {
        let mut bytes = vec![0u8; TOTP_SECRET_BYTES];
        OsRng.fill_bytes(&mut bytes);
        TotpSecret(bytes)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, AuthError> {
        if bytes.len() < 10 || bytes.len() > 64 {
            return Err(AuthError::InvalidSecret);
        }
        Ok(TotpSecret(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Unpadded base32, the form authenticator apps take.
    pub fn to_base32(&self) -> String {
        BASE32_NOPAD.encode(&self.0)
    }

    /// Accepts lower case, spaces and padding, as people type them.
    pub fn from_base32(text: &str) -> Result<Self, AuthError> {
        let cleaned: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '=')
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let bytes = BASE32_NOPAD
            .decode(cleaned.as_bytes())
            .map_err(|_| AuthError::InvalidSecret)?;
        TotpSecret::from_bytes(bytes)
    }
}

impl fmt::Debug for TotpSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TotpSecret(<redacted>)")
    }
}

/// RFC 4226 HOTP with HMAC-SHA1, truncated to `digits` (≤ 9) decimal digits.
pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> u32 {
    // HMAC accepts keys of any length, so this never fails.
    let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(secret) else {
        return 0;
    };
    mac.update(&counter.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = usize::from(hash[19] & 0x0f);
    let binary = u32::from_be_bytes([
        hash[offset] & 0x7f,
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    binary % 10u32.pow(digits.min(9))
}

/// The 6-digit code for the step containing `unix_secs`.
pub fn totp_at(secret: &[u8], unix_secs: u64) -> u32 {
    hotp(secret, unix_secs / TOTP_STEP_SECS, TOTP_DIGITS)
}

/// The step (`unix_secs / 30`) that `code` (6 ASCII digits, surrounding
/// spaces ignored) matches: the current step or the one before or after it,
/// the newest if several do. `None` if none does.
///
/// Callers store the step of the last accepted code and refuse a code whose
/// step isn't newer (RFC 6238 §5.2: a code works once).
pub fn verify_totp(secret: &[u8], code: &str, unix_secs: u64) -> Option<u64> {
    let code = code.trim();
    if code.len() != TOTP_DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let wanted = code.parse::<u32>().ok()?;
    let step = unix_secs / TOTP_STEP_SECS;
    let mut matched = None;
    for candidate in [step.wrapping_sub(1), step, step + 1] {
        // Check every window so timing doesn't reveal which one matched.
        if hotp(secret, candidate, TOTP_DIGITS) == wanted {
            matched = Some(candidate);
        }
    }
    matched
}

/// `otpauth://totp/Issuer:account?secret=…&issuer=…&algorithm=SHA1&digits=6&period=30`,
/// the text of the enrolment QR code.
pub fn otpauth_uri(issuer: &str, account: &str, secret: &TotpSecret) -> String {
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_STEP_SECS}",
        percent_encode(issuer),
        percent_encode(account),
        secret.to_base32(),
        percent_encode(issuer),
    )
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn rfc6238_sha1_vectors() {
        // RFC 6238 Appendix B, SHA-1 column (8 digits).
        let vectors = [
            (59u64, 94_287_082u32),
            (1_111_111_109, 7_081_804),
            (1_111_111_111, 14_050_471),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
            (20_000_000_000, 65_353_130),
        ];
        for (time, code) in vectors {
            assert_eq!(hotp(RFC_SECRET, time / 30, 8), code, "T={time}");
            assert_eq!(totp_at(RFC_SECRET, time), code % 1_000_000, "T={time}");
        }
    }

    #[test]
    fn rfc4226_hotp_vectors() {
        let expected = [755_224, 287_082, 359_152, 969_429, 338_314];
        for (counter, code) in expected.into_iter().enumerate() {
            assert_eq!(hotp(RFC_SECRET, counter as u64, 6), code);
        }
    }

    #[test]
    fn accepts_one_step_either_side_only() {
        let now = 1_111_111_111;
        let step = now / 30;
        let code = |t: u64| format!("{:06}", totp_at(RFC_SECRET, t));
        assert_eq!(verify_totp(RFC_SECRET, &code(now), now), Some(step));
        assert_eq!(
            verify_totp(RFC_SECRET, &code(now - 30), now),
            Some(step - 1)
        );
        assert_eq!(
            verify_totp(RFC_SECRET, &code(now + 30), now),
            Some(step + 1)
        );
        assert_eq!(verify_totp(RFC_SECRET, &code(now - 60), now), None);
        assert_eq!(verify_totp(RFC_SECRET, &code(now + 60), now), None);
        assert_eq!(
            verify_totp(RFC_SECRET, &format!(" {} ", code(now)), now),
            Some(step)
        );
    }

    #[test]
    fn malformed_codes_fail() {
        let now = 59;
        assert_eq!(verify_totp(RFC_SECRET, "", now), None);
        assert_eq!(verify_totp(RFC_SECRET, "28708", now), None);
        assert_eq!(verify_totp(RFC_SECRET, "2870821", now), None);
        assert_eq!(verify_totp(RFC_SECRET, "+87082", now), None);
        assert_eq!(verify_totp(RFC_SECRET, "abcdef", now), None);
    }

    #[test]
    fn leading_zero_codes_need_all_six_digits() {
        // T=1111111109 → 081804 in 6 digits.
        assert!(verify_totp(RFC_SECRET, "081804", 1_111_111_109).is_some());
        assert_eq!(verify_totp(RFC_SECRET, "81804", 1_111_111_109), None);
    }

    #[test]
    fn secrets_round_trip_through_base32() {
        let secret = TotpSecret::generate();
        assert_eq!(secret.as_bytes().len(), TOTP_SECRET_BYTES);
        let text = secret.to_base32();
        assert_eq!(text.len(), 32);
        let typed = text.to_lowercase().replace("", " ");
        assert_eq!(TotpSecret::from_base32(&typed).unwrap(), secret);
        assert_eq!(TotpSecret::from_base32("!!"), Err(AuthError::InvalidSecret));
        assert_eq!(
            TotpSecret::from_bytes(vec![1; 4]),
            Err(AuthError::InvalidSecret)
        );
        assert_eq!(format!("{secret:?}"), "TotpSecret(<redacted>)");
    }

    #[test]
    fn otpauth_uri_is_escaped() {
        let secret = TotpSecret::from_bytes(RFC_SECRET.to_vec()).unwrap();
        assert_eq!(
            otpauth_uri("Halo (home)", "ada@lab", &secret),
            "otpauth://totp/Halo%20%28home%29:ada%40lab?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ\
             &issuer=Halo%20%28home%29&algorithm=SHA1&digits=6&period=30"
        );
    }
}
