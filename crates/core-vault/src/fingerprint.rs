//! Fingerprints for verifying a member's public keys out of band
//! (spec 2026-11-09 §4.4).
//!
//! The fingerprint is SHA-256(x25519 ‖ ed25519). People compare it as six
//! groups of five digits, or scan it as a QR payload that also names the user.

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::UserPublicKeys;

const QR_PREFIX: &str = "halo-fp:";
const RECOVERY_QR_PREFIX: &str = "halo-recovery-fp:";

/// SHA-256 of a user's two public keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Fingerprint(pub [u8; 32]);

/// The fingerprint of `keys`: SHA-256(x25519 ‖ ed25519).
pub fn fingerprint(keys: &UserPublicKeys) -> Fingerprint {
    let mut hasher = Sha256::new();
    hasher.update(keys.x25519);
    hasher.update(keys.ed25519);
    Fingerprint(hasher.finalize().into())
}

impl Fingerprint {
    /// Six groups of five digits: group `i` is the big-endian integer of
    /// bytes `5i..5i+5` (40 bits) modulo 100000, zero-padded.
    pub fn digit_groups(&self) -> [String; 6] {
        std::array::from_fn(|i| {
            let mut wide = [0u8; 8];
            wide[3..].copy_from_slice(&self.0[5 * i..5 * i + 5]);
            format!("{:05}", u64::from_be_bytes(wide) % 100_000)
        })
    }

    /// The digit groups joined by single spaces, e.g. `"12345 67890 ..."`.
    pub fn display(&self) -> String {
        self.digit_groups().join(" ")
    }

    /// `"halo-fp:<user id, hyphenated lowercase>:<64 lowercase hex digits>"`.
    pub fn qr_payload(&self, user_id: Uuid) -> String {
        format!(
            "{QR_PREFIX}{}:{}",
            user_id.hyphenated(),
            HEXLOWER.encode(&self.0)
        )
    }

    /// Reverses [`Self::qr_payload`]; anything not in exactly that form is `None`.
    pub fn parse_qr(payload: &str) -> Option<(Uuid, Fingerprint)> {
        let rest = payload.strip_prefix(QR_PREFIX)?;
        let (id, hex) = rest.split_once(':')?;
        let user_id = Uuid::parse_str(id).ok()?;
        if user_id.hyphenated().to_string() != id {
            return None;
        }
        let bytes = HEXLOWER.decode(hex.as_bytes()).ok()?;
        let digest: [u8; 32] = bytes.try_into().ok()?;
        Some((user_id, Fingerprint(digest)))
    }

    /// `"halo-recovery-fp:<64 lowercase hex digits>"`: the recovery key's
    /// fingerprint, which names no user.
    pub fn recovery_qr_payload(&self) -> String {
        format!("{RECOVERY_QR_PREFIX}{}", HEXLOWER.encode(&self.0))
    }

    /// Reverses [`Self::recovery_qr_payload`]; anything not in exactly that
    /// form is `None`.
    pub fn parse_recovery_qr(payload: &str) -> Option<Fingerprint> {
        let hex = payload.strip_prefix(RECOVERY_QR_PREFIX)?;
        let bytes = HEXLOWER.decode(hex.as_bytes()).ok()?;
        let digest: [u8; 32] = bytes.try_into().ok()?;
        Some(Fingerprint(digest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(x: u8, e: u8) -> UserPublicKeys {
        UserPublicKeys {
            x25519: [x; 32],
            ed25519: [e; 32],
        }
    }

    #[test]
    fn digits_match_the_definition() {
        let k = UserPublicKeys {
            x25519: std::array::from_fn(|i| i as u8),
            ed25519: std::array::from_fn(|i| 255 - i as u8),
        };
        // Independent computation from the definition.
        let mut input = Vec::new();
        input.extend_from_slice(&k.x25519);
        input.extend_from_slice(&k.ed25519);
        let digest = Sha256::digest(&input);
        let expected: Vec<String> = (0..6)
            .map(|i| {
                let mut n: u64 = 0;
                for b in &digest[5 * i..5 * i + 5] {
                    n = (n << 8) | u64::from(*b);
                }
                format!("{:05}", n % 100_000)
            })
            .collect();
        let fp = fingerprint(&k);
        assert_eq!(fp.0[..], digest[..]);
        assert_eq!(fp.digit_groups().to_vec(), expected);
        assert_eq!(fp.display(), expected.join(" "));
    }

    #[test]
    fn a_fixed_key_pair_has_a_fixed_display() {
        assert_eq!(
            fingerprint(&keys(0, 0)).display(),
            "25873 60152 08055 20003 97610 98233"
        );
    }

    #[test]
    fn either_key_changes_the_fingerprint() {
        let base = fingerprint(&keys(1, 2));
        assert_ne!(base, fingerprint(&keys(3, 2)));
        assert_ne!(base, fingerprint(&keys(1, 3)));
        assert_ne!(fingerprint(&keys(1, 2)), fingerprint(&keys(2, 1)));
    }

    #[test]
    fn groups_are_five_digits() {
        let fp = Fingerprint([0; 32]);
        assert_eq!(fp.display(), "00000 00000 00000 00000 00000 00000");
        for g in fingerprint(&keys(9, 9)).digit_groups() {
            assert_eq!(g.len(), 5);
            assert!(g.bytes().all(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn qr_payload_round_trips() {
        let fp = fingerprint(&keys(4, 5));
        let user = Uuid::from_u128(0xAB);
        let payload = fp.qr_payload(user);
        assert_eq!(
            payload,
            format!(
                "halo-fp:00000000-0000-0000-0000-0000000000ab:{}",
                HEXLOWER.encode(&fp.0)
            )
        );
        assert_eq!(Fingerprint::parse_qr(&payload), Some((user, fp)));
    }

    #[test]
    fn bad_qr_payloads_are_none() {
        let fp = fingerprint(&keys(4, 5));
        let user = Uuid::from_u128(0xAB);
        let good = fp.qr_payload(user);
        let hex = HEXLOWER.encode(&fp.0);
        let id = user.hyphenated().to_string();
        let bad = [
            String::new(),
            "halo-fp:".to_string(),
            good.replacen("halo-fp:", "halo-fq:", 1),
            good[..good.len() - 1].to_string(),
            format!("{good}0"),
            format!("{good}:"),
            good.to_uppercase(),
            format!("halo-fp:{}:{hex}", id.to_uppercase()),
            format!("halo-fp:{}:{hex}", user.simple()),
            format!("halo-fp:not-a-uuid:{hex}"),
            format!("halo-fp:{id}:{}", hex.to_uppercase()),
            format!("halo-fp:{id}:{}zz", &hex[..62]),
            format!("halo-fp:{id}"),
            format!(" {good}"),
        ];
        for payload in bad {
            assert_eq!(Fingerprint::parse_qr(&payload), None, "{payload:?}");
        }
    }

    #[test]
    fn recovery_qr_payload_round_trips() {
        let fp = fingerprint(&keys(4, 5));
        let payload = fp.recovery_qr_payload();
        assert_eq!(
            payload,
            format!("halo-recovery-fp:{}", HEXLOWER.encode(&fp.0))
        );
        assert_eq!(Fingerprint::parse_recovery_qr(&payload), Some(fp));
    }

    #[test]
    fn bad_recovery_qr_payloads_are_none() {
        let fp = fingerprint(&keys(4, 5));
        let hex = HEXLOWER.encode(&fp.0);
        let user = fp.qr_payload(Uuid::from_u128(0xAB));
        let bad = [
            user,
            format!("halo-recovery-fp:{}", hex.to_uppercase()),
            format!("halo-recovery-fp:{}", &hex[..62]),
            format!("halo-recovery-fp:{hex}0"),
            format!(" halo-recovery-fp:{hex}"),
            String::new(),
        ];
        for payload in bad {
            assert_eq!(
                Fingerprint::parse_recovery_qr(&payload),
                None,
                "{payload:?}"
            );
        }
    }
}
