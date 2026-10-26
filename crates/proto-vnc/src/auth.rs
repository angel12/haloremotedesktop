//! RFB sign-in: Apple Remote Desktop (security type 30) and VNC password (type 2).
//! The math only; reading and writing the bytes is the client's job.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use des::Des;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;
use zeroize::Zeroizing;

/// Each of the user name and password fields, including the NUL.
pub const ARD_FIELD: usize = 64;

/// Largest prime / public key we accept from a server, in bytes (8192 bits).
/// The length is a u16 on the wire; unbounded, a hostile server could make us
/// do modpows on a 524k-bit modulus.
pub const MAX_ARD_KEY_LEN: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("the user name or password is longer than 63 bytes")]
    TooLong,
    #[error("the server's sign-in parameters are invalid")]
    BadChallenge,
}

/// What a type-30 server sends after the client picks type 30.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArdChallenge {
    pub generator: u16,
    /// Bytes in the prime and in each public key (512 on current macOS).
    pub key_len: usize,
    pub prime: Vec<u8>,
    pub server_pub: Vec<u8>,
}

fn left_pad(n: &BigUint, len: usize) -> Result<Vec<u8>, AuthError> {
    let bytes = n.to_bytes_be();
    if bytes.len() > len {
        return Err(AuthError::BadChallenge);
    }
    let mut out = vec![0u8; len - bytes.len()];
    out.extend_from_slice(&bytes);
    Ok(out)
}

/// MD5 of the shared secret, left-padded to exactly `key_len` bytes.
pub fn ard_aes_key(secret: &BigUint, key_len: usize) -> Result<[u8; 16], AuthError> {
    let padded = Zeroizing::new(left_pad(secret, key_len)?);
    Ok(Md5::digest(&*padded).into())
}

/// `user[64] ‖ pass[64]`, each NUL-terminated, the rest from `filler`.
pub fn ard_credentials(
    user: &str,
    pass: &str,
    filler: &[u8; 128],
) -> Result<Zeroizing<[u8; 128]>, AuthError> {
    let (u, p) = (user.as_bytes(), pass.as_bytes());
    if u.len() >= ARD_FIELD || p.len() >= ARD_FIELD {
        return Err(AuthError::TooLong);
    }
    let mut block = Zeroizing::new(*filler);
    block[..u.len()].copy_from_slice(u);
    block[u.len()] = 0;
    block[ARD_FIELD..ARD_FIELD + p.len()].copy_from_slice(p);
    block[ARD_FIELD + p.len()] = 0;
    Ok(block)
}

/// The client's type-30 reply: AES-128-ECB(credentials) ‖ client public key,
/// using the given private key and filler (tests pass fixed ones).
pub fn ard_response_with(
    ch: &ArdChallenge,
    user: &str,
    pass: &str,
    private_key: &[u8],
    filler: &[u8; 128],
) -> Result<Vec<u8>, AuthError> {
    if ch.key_len == 0
        || ch.key_len > MAX_ARD_KEY_LEN
        || ch.prime.len() != ch.key_len
        || ch.server_pub.len() != ch.key_len
    {
        return Err(AuthError::BadChallenge);
    }
    let mut block = ard_credentials(user, pass, filler)?;
    let p = BigUint::from_bytes_be(&ch.prime);
    let g = BigUint::from(ch.generator);
    let server_pub = BigUint::from_bytes_be(&ch.server_pub);
    let two = BigUint::from(2u8);
    if p <= two || g < two || server_pub < two || server_pub > &p - &two {
        return Err(AuthError::BadChallenge);
    }
    let a = BigUint::from_bytes_be(private_key);
    let client_pub = g.modpow(&a, &p);
    let secret = server_pub.modpow(&a, &p);
    let key = ard_aes_key(&secret, ch.key_len)?;
    let cipher = Aes128::new(GenericArray::from_slice(&key));
    for chunk in block.chunks_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    let mut out = block.to_vec();
    out.extend_from_slice(&left_pad(&client_pub, ch.key_len)?);
    Ok(out)
}

/// The client's type-30 reply with a random private key and filler.
pub fn ard_response(ch: &ArdChallenge, user: &str, pass: &str) -> Result<Vec<u8>, AuthError> {
    let mut rng = rand::rngs::OsRng;
    let mut private_key = Zeroizing::new(vec![0u8; ch.key_len]);
    rng.fill_bytes(&mut private_key);
    let mut filler = [0u8; 128];
    rng.fill_bytes(&mut filler);
    ard_response_with(ch, user, pass, &private_key, &filler)
}

/// Server side of type 30 (the test server): the user name and password from
/// the client's reply, given the server's private key.
pub fn ard_server_open(
    ch: &ArdChallenge,
    server_private: &BigUint,
    reply: &[u8],
) -> Result<(String, String), AuthError> {
    if reply.len() != 128 + ch.key_len || ch.key_len > MAX_ARD_KEY_LEN {
        return Err(AuthError::BadChallenge);
    }
    let p = BigUint::from_bytes_be(&ch.prime);
    if p <= BigUint::from(2u8) {
        return Err(AuthError::BadChallenge);
    }
    let client_pub = BigUint::from_bytes_be(&reply[128..]);
    let secret = client_pub.modpow(server_private, &p);
    let key = ard_aes_key(&secret, ch.key_len)?;
    let cipher = Aes128::new(GenericArray::from_slice(&key));
    let mut block = Zeroizing::new([0u8; 128]);
    block.copy_from_slice(&reply[..128]);
    for chunk in block.chunks_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    let field = |b: &[u8]| {
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    Ok((field(&block[..ARD_FIELD]), field(&block[ARD_FIELD..])))
}

/// VNC authentication (type 2): DES-ECB of the 16-byte challenge, keyed by the
/// first 8 bytes of the password with each byte's bits reversed.
pub fn vnc_response(challenge: &[u8; 16], password: &str) -> [u8; 16] {
    let mut key = Zeroizing::new([0u8; 8]);
    for (k, b) in key.iter_mut().zip(password.as_bytes()) {
        *k = b.reverse_bits();
    }
    let cipher = Des::new(GenericArray::from_slice(&*key));
    let mut out = *challenge;
    for chunk in out.chunks_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("../tests/vectors/auth_vectors.rs");

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn challenge(prime: &str, server_pub: &str, generator: u16) -> ArdChallenge {
        let prime = hex(prime);
        ArdChallenge {
            generator,
            key_len: prime.len(),
            prime,
            server_pub: hex(server_pub),
        }
    }

    fn filler(s: &str) -> [u8; 128] {
        hex(s).try_into().unwrap()
    }

    fn shared_secret(ch: &ArdChallenge, private_key: &str) -> BigUint {
        BigUint::from_bytes_be(&ch.server_pub).modpow(
            &BigUint::from_bytes_be(&hex(private_key)),
            &BigUint::from_bytes_be(&ch.prime),
        )
    }

    #[test]
    fn the_aes_key_is_md5_of_the_left_padded_secret() {
        let small = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let secret = shared_secret(&small, SMALL_CLIENT_PRIV);
        assert!(secret.to_bytes_be().len() < 64, "this vector needs padding");
        assert_eq!(
            ard_aes_key(&secret, 64).unwrap().to_vec(),
            hex(SMALL_AES_KEY)
        );
        let full = challenge(FULL_PRIME, FULL_SERVER_PUB, 5);
        let secret = shared_secret(&full, FULL_CLIENT_PRIV);
        assert_eq!(
            ard_aes_key(&secret, 512).unwrap().to_vec(),
            hex(FULL_AES_KEY)
        );
    }

    #[test]
    fn ard_matches_the_reference_with_left_padding() {
        let ch = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let out = ard_response_with(
            &ch,
            "halo",
            "halo-test",
            &hex(SMALL_CLIENT_PRIV),
            &filler(SMALL_FILLER),
        )
        .unwrap();
        assert_eq!(out.len(), 128 + 64);
        assert_eq!(out[128], 0, "the client key is left-padded");
        assert_eq!(out, hex(SMALL_RESPONSE));
    }

    #[test]
    fn ard_matches_the_reference_at_4096_bits() {
        let ch = challenge(FULL_PRIME, FULL_SERVER_PUB, 5);
        assert_eq!(ch.key_len, 512);
        let out = ard_response_with(
            &ch,
            "halo",
            "halo-test",
            &hex(FULL_CLIENT_PRIV),
            &filler(FULL_FILLER),
        )
        .unwrap();
        assert_eq!(out, hex(FULL_RESPONSE));
    }

    #[test]
    fn the_server_side_recovers_the_credentials() {
        let p = BigUint::from_bytes_be(&hex(SMALL_PRIME));
        let b = BigUint::from(0xC0FFEE1234567u64);
        let server_pub = BigUint::from(2u8).modpow(&b, &p);
        let ch = ArdChallenge {
            generator: 2,
            key_len: 64,
            prime: hex(SMALL_PRIME),
            server_pub: left_pad(&server_pub, 64).unwrap(),
        };
        let reply = ard_response(&ch, "spencer", "pässwörd").unwrap();
        assert_eq!(
            ard_server_open(&ch, &b, &reply).unwrap(),
            ("spencer".to_owned(), "pässwörd".to_owned())
        );
    }

    #[test]
    fn ard_rejects_long_fields_and_bad_challenges() {
        let ch = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let long = "x".repeat(64);
        assert_eq!(
            ard_response(&ch, &long, "p").err(),
            Some(AuthError::TooLong)
        );
        assert_eq!(
            ard_response(&ch, "u", &long).err(),
            Some(AuthError::TooLong)
        );
        let mut bad = ch.clone();
        bad.server_pub.pop();
        assert_eq!(
            ard_response(&bad, "u", "p").err(),
            Some(AuthError::BadChallenge)
        );
        // field boundary: 63 bytes fit, 64 do not
        assert!(ard_response(&ch, &"x".repeat(63), &"y".repeat(63)).is_ok());
        // structural and DH-value checks
        let bad_challenge = |c: &ArdChallenge| {
            assert_eq!(
                ard_response(c, "u", "p").err(),
                Some(AuthError::BadChallenge)
            )
        };
        let mut c = ch.clone();
        c.key_len = 0;
        bad_challenge(&c);
        let mut c = ch.clone();
        c.key_len = 63;
        bad_challenge(&c);
        let mut c = ch.clone();
        c.generator = 1;
        bad_challenge(&c);
        let mut c = ch.clone();
        c.prime = vec![0; 64];
        c.prime[63] = 2;
        bad_challenge(&c);
        let mut c = ch.clone();
        c.server_pub = vec![0; 64];
        c.server_pub[63] = 1;
        bad_challenge(&c);
        let mut c = ch.clone();
        c.server_pub = c.prime.clone();
        c.server_pub[63] -= 1; // p - 1
        bad_challenge(&c);
        // oversized key_len is rejected before any bignum work
        let big = MAX_ARD_KEY_LEN + 1;
        let c = ArdChallenge {
            generator: 2,
            key_len: big,
            prime: vec![0xff; big],
            server_pub: vec![0x42; big],
        };
        bad_challenge(&c);
        // server side does not panic on a degenerate prime
        let mut c = ch.clone();
        c.prime = vec![0; 64];
        assert_eq!(
            ard_server_open(&c, &BigUint::from(3u8), &[0u8; 192]).err(),
            Some(AuthError::BadChallenge)
        );
    }

    #[test]
    fn vnc_des_matches_the_reference() {
        let ch: [u8; 16] = hex(VNC_CHALLENGE).try_into().unwrap();
        assert_eq!(vnc_response(&ch, "halotest").to_vec(), hex(VNC_RESPONSE));
        assert_eq!(vnc_response(&ch, "abc").to_vec(), hex(VNC_SHORT_RESPONSE));
        assert_eq!(
            vnc_response(&ch, "halotest-and-more").to_vec(),
            hex(VNC_RESPONSE),
            "only the first 8 bytes count"
        );
    }
}
