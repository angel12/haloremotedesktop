use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{VaultError, VaultKey};

pub const ENVELOPE_VERSION: u8 = 1;
const HEADER_LEN: usize = 1 + 4 + 24;
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub version: u8,
    pub key_id: u32,
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}

/// Identity of the record an envelope belongs to; bound into the AEAD.
#[derive(Debug, Clone, Copy)]
pub struct RecordAad<'a> {
    pub record_id: Uuid,
    pub record_type: &'a str,
    pub schema_version: u32,
}

fn aad_bytes(version: u8, key_id: u32, aad: &RecordAad<'_>) -> Result<Vec<u8>, VaultError> {
    let type_len =
        u16::try_from(aad.record_type.len()).map_err(|_| VaultError::RecordTypeTooLong)?;
    let mut out = Vec::with_capacity(1 + 4 + 16 + 2 + aad.record_type.len() + 4);
    out.push(version);
    out.extend_from_slice(&key_id.to_be_bytes());
    out.extend_from_slice(aad.record_id.as_bytes());
    out.extend_from_slice(&type_len.to_be_bytes());
    out.extend_from_slice(aad.record_type.as_bytes());
    out.extend_from_slice(&aad.schema_version.to_be_bytes());
    Ok(out)
}

fn cipher(key: &VaultKey) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(Key::from_slice(key.as_bytes()))
}

pub fn seal(
    key: &VaultKey,
    key_id: u32,
    aad: &RecordAad<'_>,
    plaintext: &[u8],
) -> Result<Envelope, VaultError> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ad = aad_bytes(ENVELOPE_VERSION, key_id, aad)?;
    let ciphertext = cipher(key)
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &ad,
            },
        )
        .map_err(|_| VaultError::Encrypt)?;
    let mut nonce_bytes = [0u8; 24];
    nonce_bytes.copy_from_slice(nonce.as_slice());
    Ok(Envelope {
        version: ENVELOPE_VERSION,
        key_id,
        nonce: nonce_bytes,
        ciphertext,
    })
}

pub fn open(
    key: &VaultKey,
    expected_key_id: u32,
    aad: &RecordAad<'_>,
    env: &Envelope,
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if env.version != ENVELOPE_VERSION {
        return Err(VaultError::UnsupportedVersion(env.version));
    }
    if env.key_id != expected_key_id {
        return Err(VaultError::WrongKeyId {
            found: env.key_id,
            expected: expected_key_id,
        });
    }
    let ad = aad_bytes(env.version, env.key_id, aad)?;
    cipher(key)
        .decrypt(
            XNonce::from_slice(&env.nonce),
            Payload {
                msg: &env.ciphertext,
                aad: &ad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Decrypt)
}

impl Envelope {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.ciphertext.len());
        out.push(self.version);
        out.extend_from_slice(&self.key_id.to_be_bytes());
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.ciphertext);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() < HEADER_LEN + TAG_LEN {
            return Err(VaultError::Malformed);
        }
        let mut key_id = [0u8; 4];
        key_id.copy_from_slice(&bytes[1..5]);
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&bytes[5..HEADER_LEN]);
        Ok(Self {
            version: bytes[0],
            key_id: u32::from_be_bytes(key_id),
            nonce,
            ciphertext: bytes[HEADER_LEN..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aad(id: Uuid) -> RecordAad<'static> {
        RecordAad {
            record_id: id,
            record_type: "node",
            schema_version: 1,
        }
    }

    #[test]
    fn record_type_length_is_checked_in_utf8_bytes() {
        let key = VaultKey::generate();
        for record_type in [String::new(), "x".repeat(65535), "é".repeat(32767) + "x"] {
            let aad = RecordAad {
                record_type: &record_type,
                ..aad(Uuid::nil())
            };
            let env = seal(&key, 1, &aad, b"synthetic").unwrap();
            assert_eq!(open(&key, 1, &aad, &env).unwrap().as_slice(), b"synthetic");
        }
        let env = seal(&key, 1, &aad(Uuid::nil()), b"synthetic").unwrap();
        for record_type in ["x".repeat(65536), "é".repeat(32768)] {
            let aad = RecordAad {
                record_type: &record_type,
                ..aad(Uuid::nil())
            };
            assert_eq!(
                seal(&key, 1, &aad, b"synthetic").unwrap_err(),
                VaultError::RecordTypeTooLong
            );
            assert_eq!(
                open(&key, 1, &aad, &env).unwrap_err(),
                VaultError::RecordTypeTooLong
            );
        }
        assert_eq!(
            VaultError::RecordTypeTooLong.to_string(),
            "record type exceeds 65535 UTF-8 bytes"
        );
    }

    #[test]
    fn legacy_aad_encoding_is_unchanged() {
        let aad = aad(Uuid::nil());
        let expected = [
            1, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, b'n', b'o', b'd',
            b'e', 0, 0, 0, 1,
        ];
        assert_eq!(aad_bytes(1, 7, &aad).unwrap(), expected);
        let key = VaultKey::from_bytes([42; 32]);
        let nonce = [24; 24];
        // Fixed synthetic ciphertext using the pre-check AAD representation.
        let ciphertext = vec![
            6, 240, 247, 63, 169, 120, 237, 142, 189, 238, 206, 39, 40, 105, 255, 132, 70, 18, 105,
            112, 16, 37, 94, 26, 252, 170, 85, 158, 227, 207, 88, 104, 151, 40, 237, 119, 103, 205,
            126,
        ];
        let env = Envelope {
            version: 1,
            key_id: 7,
            nonce,
            ciphertext,
        };
        assert_eq!(
            open(&key, 7, &aad, &env).unwrap().as_slice(),
            b"synthetic legacy record"
        );
    }

    #[test]
    fn seal_open_roundtrip() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();
        assert_eq!(open(&k, 1, &aad(id), &env).unwrap().as_slice(), b"hello");
    }

    #[test]
    fn nonces_are_unique() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let a = seal(&k, 1, &aad(id), b"x").unwrap();
        let b = seal(&k, 1, &aad(id), b"x").unwrap();
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ciphertext, b.ciphertext);
    }

    #[test]
    fn tampering_is_detected() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();

        let mut flipped = env.clone();
        flipped.ciphertext[0] ^= 0x01;
        assert_eq!(
            open(&k, 1, &aad(id), &flipped).unwrap_err(),
            VaultError::Decrypt
        );

        // Same ciphertext presented as a different record.
        assert_eq!(
            open(&k, 1, &aad(Uuid::new_v4()), &env).unwrap_err(),
            VaultError::Decrypt
        );
        let other_type = RecordAad {
            record_type: "credential",
            ..aad(id)
        };
        assert_eq!(
            open(&k, 1, &other_type, &env).unwrap_err(),
            VaultError::Decrypt
        );
        let other_schema = RecordAad {
            schema_version: 2,
            ..aad(id)
        };
        assert_eq!(
            open(&k, 1, &other_schema, &env).unwrap_err(),
            VaultError::Decrypt
        );

        // Wrong key.
        assert_eq!(
            open(&VaultKey::generate(), 1, &aad(id), &env).unwrap_err(),
            VaultError::Decrypt
        );
    }

    #[test]
    fn key_id_and_version_are_checked() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();
        assert_eq!(
            open(&k, 2, &aad(id), &env).unwrap_err(),
            VaultError::WrongKeyId {
                found: 1,
                expected: 2
            }
        );
        let mut v = env.clone();
        v.version = 9;
        assert_eq!(
            open(&k, 1, &aad(id), &v).unwrap_err(),
            VaultError::UnsupportedVersion(9)
        );
    }

    #[test]
    fn bytes_roundtrip_and_reject_short_input() {
        let k = VaultKey::generate();
        let env = seal(&k, 7, &aad(Uuid::new_v4()), b"payload").unwrap();
        let bytes = env.to_bytes();
        assert_eq!(bytes[0], ENVELOPE_VERSION);
        assert_eq!(Envelope::from_bytes(&bytes).unwrap(), env);
        assert_eq!(
            Envelope::from_bytes(&bytes[..20]).unwrap_err(),
            VaultError::Malformed
        );
    }

    #[test]
    fn key_debug_is_redacted() {
        assert_eq!(format!("{:?}", VaultKey::generate()), "VaultKey(***)");
    }
}
