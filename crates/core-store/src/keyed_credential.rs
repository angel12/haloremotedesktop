//! Framing of a credential row sealed under its own Credential Key (CK).
//!
//! The stored envelope bytes of a keyed credential (schema
//! `CREDENTIAL_KEYED_SCHEMA_VERSION`) are:
//!
//! ```text
//! cak_key_id (u32 LE) | wrapped_ck_len (u16 LE) | wrapped_ck | inner envelope
//! ```
//!
//! `wrapped_ck` is the CK wrapped under the Credentials-All Key named by
//! `cak_key_id`. The inner envelope is the usual sealed payload, encrypted with
//! the CK; its AAD is unchanged (record id, record type, schema).

use halo_core_vault::{unwrap_credential_key, VaultError, VaultKey};
use uuid::Uuid;

const PREFIX_LEN: usize = 4 + 2;

/// The parts of a keyed credential's stored bytes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KeyedFrame<'a> {
    pub cak_key_id: u32,
    pub wrapped_ck: &'a [u8],
    pub inner: &'a [u8],
}

impl<'a> KeyedFrame<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, VaultError> {
        let prefix = bytes.get(..PREFIX_LEN).ok_or(VaultError::Malformed)?;
        let cak_key_id = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
        let wrapped_len = usize::from(u16::from_le_bytes([prefix[4], prefix[5]]));
        let rest = &bytes[PREFIX_LEN..];
        if rest.len() < wrapped_len {
            return Err(VaultError::Malformed);
        }
        let (wrapped_ck, inner) = rest.split_at(wrapped_len);
        Ok(Self {
            cak_key_id,
            wrapped_ck,
            inner,
        })
    }
}

/// The Credential Key in a keyed credential's stored bytes (as the server
/// serves them), unwrapped with `cak`, the CAK of generation `cak_key_id`.
/// Needs no repository: a recovery holder re-seals a member's credential
/// keys with nothing but the vault's escrowed CAK and the server's records.
/// [`VaultError::CredentialKeyUnavailable`] when the frame names another
/// CAK generation, [`VaultError::Malformed`] when the bytes aren't a frame;
/// a wrong CAK or credential id fails to decrypt.
pub fn credential_key_from_envelope(
    envelope: &[u8],
    credential_id: Uuid,
    cak_key_id: u32,
    cak: &VaultKey,
) -> Result<VaultKey, VaultError> {
    let frame = KeyedFrame::parse(envelope)?;
    if frame.cak_key_id != cak_key_id {
        return Err(VaultError::CredentialKeyUnavailable(frame.cak_key_id));
    }
    unwrap_credential_key(cak, cak_key_id, credential_id, frame.wrapped_ck)
}

pub(crate) fn encode(
    cak_key_id: u32,
    wrapped_ck: &[u8],
    inner: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let wrapped_len = u16::try_from(wrapped_ck.len()).map_err(|_| VaultError::Malformed)?;
    let mut out = Vec::with_capacity(PREFIX_LEN + wrapped_ck.len() + inner.len());
    out.extend_from_slice(&cak_key_id.to_le_bytes());
    out.extend_from_slice(&wrapped_len.to_le_bytes());
    out.extend_from_slice(wrapped_ck);
    out.extend_from_slice(inner);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_reject_truncation() {
        let bytes = encode(7, b"wrapped", b"inner").unwrap();
        let frame = KeyedFrame::parse(&bytes).unwrap();
        assert_eq!(
            frame,
            KeyedFrame {
                cak_key_id: 7,
                wrapped_ck: b"wrapped",
                inner: b"inner"
            }
        );
        assert_eq!(KeyedFrame::parse(&bytes[..5]), Err(VaultError::Malformed));
        assert_eq!(KeyedFrame::parse(&bytes[..8]), Err(VaultError::Malformed));
    }
}
