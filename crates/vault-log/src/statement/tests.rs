use ed25519_dalek::{Signer, SigningKey};

use super::*;

fn sk(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

/// Keys whose Ed25519 half is the real public key of `sk(n)`.
fn keys(n: u8) -> PublicKeys {
    PublicKeys {
        x25519: [n; 32],
        ed25519: sk(n).verifying_key().to_bytes(),
    }
}

fn link(from: u8, to: u8, signer: u8) -> SignedSuccessor {
    let st = SuccessorStatement {
        old: keys(from),
        new: keys(to),
        time: 1_700_000_000,
    };
    let sig = sk(signer).sign(&st.signing_message()).to_bytes();
    st.into_signed(sig)
}

fn reset() -> SignedKeyReset {
    let st = KeyResetStatement {
        request_id: Uuid::from_bytes([5; 16]),
        user_id: Uuid::from_bytes([6; 16]),
        old: keys(1),
        new: keys(2),
        time: 42,
    };
    let sig = sk(9).sign(&st.signing_message()).to_bytes();
    st.into_signed(sig)
}

#[test]
fn successor_round_trip_and_length() {
    let s = link(1, 2, 1);
    let b = s.to_bytes();
    assert_eq!(b.len(), SUCCESSOR_CONTEXT.len() + 128 + 8 + 64);
    assert_eq!(SignedSuccessor::from_bytes(&b), Ok(s));
}

#[test]
fn key_reset_round_trip_and_length() {
    let s = reset();
    let b = s.to_bytes();
    assert_eq!(b.len(), KEY_RESET_CONTEXT.len() + 32 + 128 + 8 + 64);
    assert_eq!(SignedKeyReset::from_bytes(&b), Ok(s));
}

#[test]
fn from_bytes_refuses_bad_context_and_length() {
    let b = link(1, 2, 1).to_bytes();
    let mut bad = b.clone();
    bad[0] ^= 1;
    assert_eq!(SignedSuccessor::from_bytes(&bad), Err(LogError::Malformed));
    assert_eq!(
        SignedSuccessor::from_bytes(&b[..b.len() - 1]),
        Err(LogError::Malformed)
    );
    let mut long = b.clone();
    long.push(0);
    assert_eq!(SignedSuccessor::from_bytes(&long), Err(LogError::Malformed));
    assert_eq!(SignedSuccessor::from_bytes(&[]), Err(LogError::Malformed));
    // A key reset is not a successor and vice versa.
    assert_eq!(SignedKeyReset::from_bytes(&b), Err(LogError::Malformed));

    let b = reset().to_bytes();
    let mut bad = b.clone();
    bad[0] ^= 1;
    assert_eq!(SignedKeyReset::from_bytes(&bad), Err(LogError::Malformed));
    assert_eq!(
        SignedKeyReset::from_bytes(&b[..b.len() - 1]),
        Err(LogError::Malformed)
    );
    let mut long = b;
    long.push(0);
    assert_eq!(SignedKeyReset::from_bytes(&long), Err(LogError::Malformed));
}

#[test]
fn successor_verify_detects_every_flipped_byte() {
    let s = link(1, 2, 1);
    assert_eq!(s.verify(), Ok(()));
    let b = s.to_bytes();
    for i in SUCCESSOR_CONTEXT.len()..b.len() {
        let mut m = b.clone();
        m[i] ^= 1;
        let t = SignedSuccessor::from_bytes(&m).unwrap();
        assert_eq!(t.verify(), Err(LogError::BadSignature), "byte {i}");
    }
}

#[test]
fn key_reset_verify_detects_every_flipped_byte() {
    let s = reset();
    let rk = sk(9).verifying_key().to_bytes();
    assert_eq!(s.verify(&rk), Ok(()));
    let b = s.to_bytes();
    for i in KEY_RESET_CONTEXT.len()..b.len() {
        let mut m = b.clone();
        m[i] ^= 1;
        let t = SignedKeyReset::from_bytes(&m).unwrap();
        assert_eq!(t.verify(&rk), Err(LogError::BadSignature), "byte {i}");
    }
}

#[test]
fn key_reset_does_not_verify_against_the_user_key() {
    let s = reset();
    assert_eq!(s.verify(&keys(1).ed25519), Err(LogError::BadSignature));
    assert_eq!(s.verify(&[0; 32]), Err(LogError::BadSignature));
}

#[test]
fn follow_successors_walks_the_chain() {
    let chain = [link(1, 2, 1), link(2, 3, 2)];
    assert_eq!(follow_successors(&keys(1), &chain), Ok(keys(3)));
    assert_eq!(follow_successors(&keys(2), &chain), Ok(keys(3)));
    assert_eq!(follow_successors(&keys(3), &chain), Ok(keys(3)));
}

#[test]
fn follow_successors_refuses_unknown_pin() {
    let chain = [link(1, 2, 1), link(2, 3, 2)];
    assert_eq!(
        follow_successors(&keys(4), &chain),
        Err(LogError::BadSuccession)
    );
}

#[test]
fn follow_successors_refuses_broken_chain() {
    let chain = [link(1, 2, 1), link(7, 3, 7)];
    assert_eq!(
        follow_successors(&keys(1), &chain),
        Err(LogError::BadSuccession)
    );
}

#[test]
fn follow_successors_refuses_bad_signature() {
    let chain = [link(1, 2, 2)];
    assert_eq!(
        follow_successors(&keys(1), &chain),
        Err(LogError::BadSignature)
    );
}

#[test]
fn follow_successors_refuses_empty_chain() {
    assert_eq!(
        follow_successors(&keys(1), &[]),
        Err(LogError::BadSuccession)
    );
}
