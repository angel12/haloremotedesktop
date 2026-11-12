//! Signed recovery statements: a recovery-key successor and a user key reset.
//! The byte layout is in the crate documentation.

use ed25519_dalek::{Signature, VerifyingKey};
use uuid::Uuid;

use crate::types::PublicKeys;
use crate::LogError;

/// Domain separation prefix of a [`SuccessorStatement`] signature.
pub const SUCCESSOR_CONTEXT: &[u8] = b"halo recovery successor v1";
/// Domain separation prefix of a [`KeyResetStatement`] signature.
pub const KEY_RESET_CONTEXT: &[u8] = b"halo key reset v1";

const SIGNATURE_LEN: usize = 64;
const KEYS_LEN: usize = 64;

fn put_keys(w: &mut Vec<u8>, keys: &PublicKeys) {
    w.extend_from_slice(&keys.x25519);
    w.extend_from_slice(&keys.ed25519);
}

fn keys_at(b: &[u8]) -> PublicKeys {
    let mut x25519 = [0; 32];
    let mut ed25519 = [0; 32];
    x25519.copy_from_slice(&b[..32]);
    ed25519.copy_from_slice(&b[32..KEYS_LEN]);
    PublicKeys { x25519, ed25519 }
}

fn uuid_at(b: &[u8]) -> Uuid {
    let mut a = [0; 16];
    a.copy_from_slice(&b[..16]);
    Uuid::from_bytes(a)
}

fn time_at(b: &[u8]) -> u64 {
    let mut a = [0; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

fn signature_at(b: &[u8]) -> [u8; 64] {
    let mut a = [0; SIGNATURE_LEN];
    a.copy_from_slice(&b[..SIGNATURE_LEN]);
    a
}

/// Strict verification of `signature` over `message`, as for log entries.
fn verify_strict(key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<(), LogError> {
    let key = VerifyingKey::from_bytes(key).map_err(|_| LogError::BadSignature)?;
    key.verify_strict(message, &Signature::from_bytes(signature))
        .map_err(|_| LogError::BadSignature)
}

/// The recovery key moving from `old` to `new`, signed by `old`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuccessorStatement {
    /// The retiring recovery keys.
    pub old: PublicKeys,
    /// The new recovery keys.
    pub new: PublicKeys,
    /// Unix time in seconds, as claimed by the signer.
    pub time: u64,
}

impl SuccessorStatement {
    /// `SUCCESSOR_CONTEXT ‖ old.x25519 ‖ old.ed25519 ‖ new.x25519 ‖ new.ed25519 ‖ time u64 BE`.
    pub fn signing_message(&self) -> Vec<u8> {
        let mut w = Vec::with_capacity(SUCCESSOR_CONTEXT.len() + 2 * KEYS_LEN + 8);
        w.extend_from_slice(SUCCESSOR_CONTEXT);
        put_keys(&mut w, &self.old);
        put_keys(&mut w, &self.new);
        w.extend_from_slice(&self.time.to_be_bytes());
        w
    }

    /// Attaches a signature made over [`signing_message`](Self::signing_message).
    /// The signature is not verified here.
    pub fn into_signed(self, signature: [u8; 64]) -> SignedSuccessor {
        SignedSuccessor {
            statement: self,
            signature,
        }
    }
}

/// A user's keys reset from `old` to `new` by an approved request, signed by
/// the recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyResetStatement {
    /// The approved reset request.
    pub request_id: Uuid,
    /// The user whose keys are reset.
    pub user_id: Uuid,
    /// The user's previous keys.
    pub old: PublicKeys,
    /// The user's new keys.
    pub new: PublicKeys,
    /// Unix time in seconds, as claimed by the signer.
    pub time: u64,
}

impl KeyResetStatement {
    /// `KEY_RESET_CONTEXT ‖ request_id ‖ user_id ‖ old.x ‖ old.ed ‖ new.x ‖ new.ed ‖ time u64 BE`.
    pub fn signing_message(&self) -> Vec<u8> {
        let mut w = Vec::with_capacity(KEY_RESET_CONTEXT.len() + 32 + 2 * KEYS_LEN + 8);
        w.extend_from_slice(KEY_RESET_CONTEXT);
        w.extend_from_slice(self.request_id.as_bytes());
        w.extend_from_slice(self.user_id.as_bytes());
        put_keys(&mut w, &self.old);
        put_keys(&mut w, &self.new);
        w.extend_from_slice(&self.time.to_be_bytes());
        w
    }

    /// Attaches a signature made over [`signing_message`](Self::signing_message).
    /// The signature is not verified here.
    pub fn into_signed(self, signature: [u8; 64]) -> SignedKeyReset {
        SignedKeyReset {
            statement: self,
            signature,
        }
    }
}

/// A [`SuccessorStatement`] with its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedSuccessor {
    /// What was signed.
    pub statement: SuccessorStatement,
    /// Ed25519 signature by the old recovery key.
    pub signature: [u8; 64],
}

impl SignedSuccessor {
    /// The signing message followed by the signature.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = self.statement.signing_message();
        w.extend_from_slice(&self.signature);
        w
    }

    /// Decodes exactly one statement: the length and context must match,
    /// otherwise [`LogError::Malformed`]. The signature is not checked.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LogError> {
        let ctx = SUCCESSOR_CONTEXT.len();
        if bytes.len() != ctx + 2 * KEYS_LEN + 8 + SIGNATURE_LEN
            || &bytes[..ctx] != SUCCESSOR_CONTEXT
        {
            return Err(LogError::Malformed);
        }
        let b = &bytes[ctx..];
        Ok(SignedSuccessor {
            statement: SuccessorStatement {
                old: keys_at(b),
                new: keys_at(&b[KEYS_LEN..]),
                time: time_at(&b[2 * KEYS_LEN..]),
            },
            signature: signature_at(&b[2 * KEYS_LEN + 8..]),
        })
    }

    /// Verifies the signature against `statement.old.ed25519` (strict
    /// verification), else [`LogError::BadSignature`].
    pub fn verify(&self) -> Result<(), LogError> {
        verify_strict(
            &self.statement.old.ed25519,
            &self.statement.signing_message(),
            &self.signature,
        )
    }
}

/// A [`KeyResetStatement`] with its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedKeyReset {
    /// What was signed.
    pub statement: KeyResetStatement,
    /// Ed25519 signature by the recovery key.
    pub signature: [u8; 64],
}

impl SignedKeyReset {
    /// The signing message followed by the signature.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = self.statement.signing_message();
        w.extend_from_slice(&self.signature);
        w
    }

    /// Decodes exactly one statement: the length and context must match,
    /// otherwise [`LogError::Malformed`]. The signature is not checked.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LogError> {
        let ctx = KEY_RESET_CONTEXT.len();
        if bytes.len() != ctx + 32 + 2 * KEYS_LEN + 8 + SIGNATURE_LEN
            || &bytes[..ctx] != KEY_RESET_CONTEXT
        {
            return Err(LogError::Malformed);
        }
        let b = &bytes[ctx..];
        Ok(SignedKeyReset {
            statement: KeyResetStatement {
                request_id: uuid_at(b),
                user_id: uuid_at(&b[16..]),
                old: keys_at(&b[32..]),
                new: keys_at(&b[32 + KEYS_LEN..]),
                time: time_at(&b[32 + 2 * KEYS_LEN..]),
            },
            signature: signature_at(&b[32 + 2 * KEYS_LEN + 8..]),
        })
    }

    /// Verifies the signature against the recovery Ed25519 key (strict
    /// verification), else [`LogError::BadSignature`].
    pub fn verify(&self, recovery_ed25519: &[u8; 32]) -> Result<(), LogError> {
        verify_strict(
            recovery_ed25519,
            &self.statement.signing_message(),
            &self.signature,
        )
    }
}

/// Follows a successor chain (oldest first) from `pinned`: skips links before the one
/// whose `old` equals `pinned`, then requires every later link to start where the
/// previous one ended and to verify. Returns the last `new`, or `pinned` itself when
/// `pinned` is already the last key in the chain. [`LogError::BadSuccession`] when
/// `pinned` is neither in the chain nor its end (an empty chain included), or a link
/// is broken; [`LogError::BadSignature`] when a signature fails.
pub fn follow_successors(
    pinned: &PublicKeys,
    chain: &[SignedSuccessor],
) -> Result<PublicKeys, LogError> {
    let last = chain.last().ok_or(LogError::BadSuccession)?;
    if last.statement.new == *pinned {
        return Ok(*pinned);
    }
    let start = chain
        .iter()
        .position(|l| l.statement.old == *pinned)
        .ok_or(LogError::BadSuccession)?;
    let mut current = *pinned;
    for link in &chain[start..] {
        if link.statement.old != current {
            return Err(LogError::BadSuccession);
        }
        link.verify()?;
        current = link.statement.new;
    }
    Ok(current)
}

#[cfg(test)]
mod tests;
