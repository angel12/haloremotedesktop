use rand::RngCore;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{HashAlg, PrivateKey, PublicKey};
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("not a private key Halo can read")]
    Invalid,
    #[error("the key is encrypted; a passphrase is needed")]
    NeedsPassphrase,
    #[error("wrong passphrase for the key")]
    WrongPassphrase,
    #[error("unsupported key type {0}")]
    Unsupported(String),
}

/// Parses an OpenSSH or PEM (PKCS#1, PKCS#8, SEC1) private key.
///
/// The passphrase is only used when the key is encrypted: some PEM parsers
/// reject a passphrase on a plain key, so the key is tried without one first.
pub fn parse_private_key(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, KeyError> {
    match russh::keys::decode_secret_key(text, None) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => match passphrase {
            None | Some("") => Err(KeyError::NeedsPassphrase),
            // Each format reports a wrong passphrase differently (a crypto,
            // padding or DER error), so any failure here counts as one.
            Some(p) => {
                russh::keys::decode_secret_key(text, Some(p)).map_err(|_| KeyError::WrongPassphrase)
            }
        },
        Err(e) => Err(classify(e)),
    }
}

fn classify(e: russh::keys::Error) -> KeyError {
    match e {
        russh::keys::Error::UnsupportedKeyType {
            key_type_string, ..
        } => KeyError::Unsupported(key_type_string),
        russh::keys::Error::UnknownAlgorithm(oid) => KeyError::Unsupported(oid.to_string()),
        russh::keys::Error::SshKey(russh::keys::ssh_key::Error::AlgorithmUnknown) => {
            KeyError::Unsupported("unknown".into())
        }
        _ => KeyError::Invalid,
    }
}

/// The public half of a stored key. An encrypted OpenSSH key carries its
/// public key in the clear, so it needs no passphrase.
pub fn public_key_of(text: &str, passphrase: Option<&str>) -> Result<PublicKey, KeyError> {
    match parse_private_key(text, passphrase) {
        Ok(key) => Ok(key.public_key().clone()),
        Err(KeyError::NeedsPassphrase | KeyError::WrongPassphrase) => {
            PrivateKey::from_openssh(text)
                .map(|k| k.public_key().clone())
                .map_err(|_| KeyError::NeedsPassphrase)
        }
        Err(e) => Err(e),
    }
}

/// A new Ed25519 key as unencrypted OpenSSH text. The vault encrypts it at rest.
pub fn generate_ed25519(comment: &str) -> Zeroizing<String> {
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.set_comment(comment);
    key.to_openssh(LineEnding::LF)
        .expect("an Ed25519 key always encodes")
}

/// `ssh-ed25519 AAAA… comment`, for pasting into `authorized_keys`.
pub fn public_line(key: &PublicKey, comment: &str) -> String {
    let mut key = key.clone();
    key.set_comment(comment);
    key.to_openssh()
        .expect("a parsed public key always encodes")
}

/// `SHA256:<base64>`, matching `ssh-keygen -l`.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// The SSH algorithm name, e.g. `ssh-ed25519` or `ecdsa-sha2-nistp256`.
pub fn key_type(key: &PublicKey) -> String {
    key.algorithm().as_str().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("../tests/fixtures/fingerprints.rs");

    const PASS: &str = "fixture-pass";

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn parses_every_fixture_with_the_right_fingerprint() {
        let fixtures: &[(&str, Option<&str>, &str, &str)] = &[
            ("ed25519", None, "ssh-ed25519", FP_ED25519),
            ("ed25519_enc", Some(PASS), "ssh-ed25519", FP_ED25519_ENC),
            ("ecdsa", None, "ecdsa-sha2-nistp256", FP_ECDSA),
            ("rsa", None, "ssh-rsa", FP_RSA),
            ("rsa_pkcs1", None, "ssh-rsa", FP_RSA_PKCS1),
            ("rsa_pkcs8", None, "ssh-rsa", FP_RSA_PKCS8),
            ("ecdsa_sec1", None, "ecdsa-sha2-nistp256", FP_ECDSA_SEC1),
            ("rsa_pkcs1_enc", Some(PASS), "ssh-rsa", FP_RSA_PKCS1_ENC),
        ];
        for (name, pass, ktype, fp) in fixtures {
            let key =
                parse_private_key(&fixture(name), *pass).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(fingerprint(key.public_key()), *fp, "{name}");
            assert_eq!(key_type(key.public_key()), *ktype, "{name}");
        }
    }

    #[test]
    fn a_passphrase_on_a_plain_key_is_ignored() {
        for name in ["ed25519", "rsa_pkcs8", "ecdsa_sec1"] {
            assert!(
                parse_private_key(&fixture(name), Some("unused")).is_ok(),
                "{name}"
            );
        }
    }

    #[test]
    fn encrypted_keys_need_the_right_passphrase() {
        for name in ["ed25519_enc", "rsa_pkcs1_enc"] {
            let text = fixture(name);
            assert_eq!(
                parse_private_key(&text, None).err(),
                Some(KeyError::NeedsPassphrase)
            );
            assert_eq!(
                parse_private_key(&text, Some("")).err(),
                Some(KeyError::NeedsPassphrase)
            );
            assert_eq!(
                parse_private_key(&text, Some("wrong")).err(),
                Some(KeyError::WrongPassphrase)
            );
        }
    }

    #[test]
    fn garbage_is_invalid() {
        assert_eq!(
            parse_private_key("hello", None).err(),
            Some(KeyError::Invalid)
        );
        let truncated =
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n";
        assert_eq!(
            parse_private_key(truncated, None).err(),
            Some(KeyError::Invalid)
        );
    }

    #[test]
    fn unsupported_algorithms_are_named() {
        let e = russh::keys::Error::UnsupportedKeyType {
            key_type_string: "ssh-dss".into(),
            key_type_raw: b"ssh-dss".to_vec(),
        };
        assert_eq!(classify(e), KeyError::Unsupported("ssh-dss".into()));
    }

    #[test]
    fn public_key_of_an_encrypted_openssh_key_needs_no_passphrase() {
        let public = public_key_of(&fixture("ed25519_enc"), None).unwrap();
        assert_eq!(fingerprint(&public), FP_ED25519_ENC);
        // PEM keeps the public key inside the encrypted part.
        assert_eq!(
            public_key_of(&fixture("rsa_pkcs1_enc"), None).err(),
            Some(KeyError::NeedsPassphrase)
        );
        let public = public_key_of(&fixture("rsa_pkcs1_enc"), Some(PASS)).unwrap();
        assert_eq!(fingerprint(&public), FP_RSA_PKCS1_ENC);
    }

    #[test]
    fn generated_keys_roundtrip() {
        let text = generate_ed25519("me@halo");
        assert!(text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        let key = parse_private_key(&text, None).unwrap();
        assert_eq!(key_type(key.public_key()), "ssh-ed25519");
        let line = public_line(key.public_key(), "laptop");
        assert!(line.starts_with("ssh-ed25519 AAAA"), "{line}");
        assert!(line.ends_with(" laptop"), "{line}");
        assert!(fingerprint(key.public_key()).starts_with("SHA256:"));
        assert_ne!(
            *generate_ed25519("x"),
            *generate_ed25519("x"),
            "keys are random"
        );
    }
}
