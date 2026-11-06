use halo_core_model::{Credential, CredentialSecret, SecretText};
use halo_proto_ssh::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{clean, parse_id};

/// A key credential's public half, for `authorized_keys`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SshPublicKeyInfo {
    /// `ssh-ed25519 AAAA… name`
    pub line: String,
    /// `SHA256:…`
    pub fingerprint: String,
    /// e.g. `ssh-ed25519`
    pub key_type: String,
}

impl HaloCore {
    /// Copies zeroizing material under the lock, then runs slow work without it.
    fn with_ssh_key_snapshot<R>(
        &self,
        id: Uuid,
        work: impl FnOnce(&str, &str, Option<&str>) -> Result<R, HaloError>,
    ) -> Result<R, HaloError> {
        let (name, private_key, passphrase) = self.read(|_, credentials| {
            let c = credentials.get(&id).ok_or_else(HaloError::not_found)?;
            let CredentialSecret::SshKey {
                private_key,
                passphrase,
            } = &c.secret
            else {
                return Err(HaloError::invalid(
                    "Only SSH key credentials have a public key.",
                ));
            };
            Ok((
                c.name.clone(),
                Zeroizing::new(private_key.expose().to_owned()),
                passphrase
                    .as_ref()
                    .map(|p| Zeroizing::new(p.expose().to_owned())),
            ))
        })?;
        let result = work(
            &name,
            &private_key,
            passphrase.as_deref().map(String::as_str),
        )?;
        self.read(|_, credentials| {
            let c = credentials.get(&id).ok_or_else(HaloError::not_found)?;
            match &c.secret {
                CredentialSecret::SshKey {
                    private_key: current,
                    passphrase: current_pass,
                } if c.name == name
                    && current.expose() == private_key.as_str()
                    && current_pass.as_ref().map(|p| p.expose())
                        == passphrase.as_deref().map(String::as_str) =>
                {
                    Ok(result)
                }
                _ => Err(HaloError::invalid(
                    "The credential changed. Load its public key again.",
                )),
            }
        })
    }

    fn add_key_credential(
        &self,
        name: &str,
        username: &str,
        private_key: Zeroizing<String>,
        passphrase: Option<Zeroizing<String>>,
    ) -> Result<String, HaloError> {
        let credential = Credential {
            id: Uuid::new_v4(),
            name: clean(name, "Enter a name.")?,
            username: username.trim().to_owned(),
            domain: None,
            secret: CredentialSecret::SshKey {
                private_key: SecretText::new(private_key.as_str()),
                passphrase: passphrase.map(|p| SecretText::new(p.as_str())),
            },
        };
        self.write(move |repo, _, credentials, now| {
            repo.save_credential(&credential, now)
                .map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            Ok((
                id.to_string(),
                ChangeSet {
                    credentials: true,
                    ..ChangeSet::default()
                },
            ))
        })
    }
}

#[uniffi::export]
impl HaloCore {
    /// Creates a new Ed25519 key credential. The vault encrypts it, so it has
    /// no passphrase of its own. Returns the credential id.
    pub fn generate_ssh_key(&self, name: String, username: String) -> Result<String, HaloError> {
        let name = clean(&name, "Enter a name.")?;
        let key = generate_ed25519(&name);
        self.add_key_credential(&name, &username, key, None)
    }

    /// Imports an OpenSSH or PEM private key file. An encrypted key needs its
    /// `passphrase`, which is checked and kept only if `save_passphrase`.
    /// Returns the credential id.
    pub fn import_ssh_key(
        &self,
        name: String,
        username: String,
        key: Vec<u8>,
        passphrase: Option<String>,
        save_passphrase: bool,
    ) -> Result<String, HaloError> {
        let text = Zeroizing::new(
            String::from_utf8(key).map_err(|_| HaloError::from_key(KeyError::Invalid))?,
        );
        let passphrase = passphrase.map(Zeroizing::new);
        let encrypted = matches!(
            parse_private_key(&text, None),
            Err(KeyError::NeedsPassphrase)
        );
        parse_private_key(&text, passphrase.as_deref().map(String::as_str))
            .map_err(HaloError::from_key)?;
        let keep = passphrase.filter(|_| encrypted && save_passphrase);
        self.add_key_credential(&name, &username, text, keep)
    }

    /// The public key of an SSH key credential. Run on a blocking worker: an
    /// encrypted key can require an expensive KDF. The zeroizing snapshot is
    /// owned by the worker; edits or locking reject its result. Only public data returns.
    pub fn ssh_public_key(&self, credential_id: String) -> Result<SshPublicKeyInfo, HaloError> {
        let id = parse_id(&credential_id)?;
        self.with_ssh_key_snapshot(id, |name, private_key, passphrase| {
            let public = public_key_of(private_key, passphrase).map_err(HaloError::from_key)?;
            Ok(SshPublicKeyInfo {
                line: public_line(&public, name),
                fingerprint: fingerprint(&public),
                key_type: key_type(&public),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::CredKindTag;
    use crate::error::ErrorKind;
    use crate::halo_core::unlocked_test_core;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../proto-ssh/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn fixture_fingerprint(name: &str) -> String {
        let public = String::from_utf8(fixture(&format!("{name}.pub"))).unwrap();
        let key = halo_proto_ssh::PublicKey::from_openssh(public.trim()).unwrap();
        fingerprint(&key)
    }

    fn stored_passphrase(core: &HaloCore, id: &str) -> Option<String> {
        let id: Uuid = id.parse().unwrap();
        core.read(|_, creds| match &creds[&id].secret {
            CredentialSecret::SshKey { passphrase, .. } => {
                Ok(passphrase.as_ref().map(|p| p.expose().to_owned()))
            }
            CredentialSecret::Password { .. } => panic!("not a key"),
        })
        .unwrap()
    }

    #[test]
    fn key_processing_does_not_hold_the_core_lock() {
        let (_dir, core) = unlocked_test_core();
        let id = core
            .import_ssh_key(
                "encrypted".into(),
                "u".into(),
                fixture("ed25519_enc"),
                Some("fixture-pass".into()),
                true,
            )
            .unwrap();
        let (started, processing) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel();
        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            worker_core
                .with_ssh_key_snapshot(id.parse().unwrap(), |_, key, pass| {
                    started.send(()).unwrap();
                    resumed.recv().unwrap();
                    public_key_of(key, pass).map_err(HaloError::from_key)
                })
                .unwrap()
        });
        processing.recv().unwrap();
        // Slow processing is paused; another reader must acquire the lock now.
        let (read_done, read_result) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let _ = read_done.send(core.credentials());
        });
        let responsive = read_result
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok();
        resume.send(()).unwrap();
        let public = worker.join().unwrap();
        reader.join().unwrap();
        assert!(responsive, "key processing held the global core lock");
        assert_eq!(fingerprint(&public), fixture_fingerprint("ed25519_enc"));
    }

    #[test]
    fn key_snapshot_rejects_lock_and_credential_changes() {
        for lock in [false, true] {
            let (_dir, core) = unlocked_test_core();
            let id = core.generate_ssh_key("key".into(), "u".into()).unwrap();
            let result = core.with_ssh_key_snapshot(id.parse().unwrap(), |_, _, _| {
                if lock {
                    core.lock();
                } else {
                    core.delete_credential(id.clone()).unwrap();
                }
                Ok("stale public key")
            });
            assert!(result.is_err(), "must not return a stale public key");
        }
    }

    #[test]
    fn generated_keys_become_credentials_with_a_public_key() {
        let (_d, core) = unlocked_test_core();
        let id = core
            .generate_ssh_key("Laptop".into(), " spencer ".into())
            .unwrap();
        let rows = core.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::SshKey);
        assert_eq!(rows[0].username, "spencer");
        let info = core.ssh_public_key(id).unwrap();
        assert_eq!(info.key_type, "ssh-ed25519");
        assert!(info.line.starts_with("ssh-ed25519 AAAA"));
        assert!(info.line.ends_with(" Laptop"));
        assert!(info.fingerprint.starts_with("SHA256:"));
        assert_eq!(
            core.generate_ssh_key("  ".into(), "x".into())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn importing_checks_the_key_and_its_passphrase() {
        let (_d, core) = unlocked_test_core();
        let kind = |r: Result<String, HaloError>| r.err().unwrap().kind();
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), b"nope".to_vec(), None, false)),
            ErrorKind::InvalidKey
        );
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), vec![0xff, 0xfe], None, false)),
            ErrorKind::InvalidKey
        );
        let enc = fixture("ed25519_enc");
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), enc.clone(), None, false)),
            ErrorKind::WrongKeyPassphrase
        );
        assert_eq!(
            kind(core.import_ssh_key(
                "k".into(),
                "u".into(),
                enc.clone(),
                Some("wrong".into()),
                true
            )),
            ErrorKind::WrongKeyPassphrase
        );
        assert!(core.credentials().unwrap().is_empty());

        let kept = core
            .import_ssh_key(
                "kept".into(),
                "u".into(),
                enc.clone(),
                Some("fixture-pass".into()),
                true,
            )
            .unwrap();
        assert_eq!(
            stored_passphrase(&core, &kept).as_deref(),
            Some("fixture-pass")
        );
        let unsaved = core
            .import_ssh_key(
                "unsaved".into(),
                "u".into(),
                enc,
                Some("fixture-pass".into()),
                false,
            )
            .unwrap();
        assert_eq!(stored_passphrase(&core, &unsaved), None);
        // A passphrase given for a plain key is never stored.
        let plain = core
            .import_ssh_key(
                "plain".into(),
                "u".into(),
                fixture("rsa_pkcs8"),
                Some("unused".into()),
                true,
            )
            .unwrap();
        assert_eq!(stored_passphrase(&core, &plain), None);
        assert_eq!(core.credentials().unwrap().len(), 3);
    }

    #[test]
    fn public_keys_match_ssh_keygen() {
        let (_d, core) = unlocked_test_core();
        for (name, pass) in [("ecdsa", None), ("ed25519_enc", Some("fixture-pass"))] {
            let id = core
                .import_ssh_key(
                    name.into(),
                    "u".into(),
                    fixture(name),
                    pass.map(Into::into),
                    false,
                )
                .unwrap();
            // The encrypted OpenSSH key's public half needs no passphrase.
            let info = core.ssh_public_key(id).unwrap();
            assert_eq!(info.fingerprint, fixture_fingerprint(name), "{name}");
        }

        let pem = core
            .import_ssh_key(
                "pem".into(),
                "u".into(),
                fixture("rsa_pkcs1_enc"),
                Some("fixture-pass".into()),
                false,
            )
            .unwrap();
        assert_eq!(
            core.ssh_public_key(pem).err().unwrap().kind(),
            ErrorKind::WrongKeyPassphrase
        );

        let pw = core
            .create_credential(crate::credentials::CredentialInput {
                name: "pw".into(),
                username: "u".into(),
                domain: None,
                secret: crate::credentials::SecretInput::Password {
                    password: "x".into(),
                },
            })
            .unwrap();
        assert_eq!(
            core.ssh_public_key(pw).err().unwrap().kind(),
            ErrorKind::Invalid
        );
    }
}
