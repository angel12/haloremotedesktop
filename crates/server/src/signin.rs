//! Throttled password + TOTP checks, shared by the app's `/auth/signin`,
//! `/me/password` and the web admin's sign-in (plan S2).
//!
//! Throttle keys: `ip:<addr>` (IPv6 by /64) and `user:<lowercased username>`
//! with [`SIGN_IN_BACKOFF`], `totp:<lowercased username>` with
//! [`TOTP_LOCKOUT`], and `invite-ip:<addr>` for invite lookups.
//!
//! A sign-in runs in three steps so parallel requests can't slip past the
//! throttles and no database connection is held while argon2 runs:
//!
//! 1. **Reserve** (one transaction): check the three keys, counting attempts
//!    still in flight for them as failures ([`ThrottlePolicy::check_pending`]),
//!    register this attempt as in flight, and read the account.
//! 2. **Verify** the password and code on the hashing pool, no connection held.
//! 3. **Settle** (one write transaction): record the failure (a wrong
//!    password counts against `ip:` and `user:`; a wrong code against those
//!    and `totp:`, so both look alike from outside), or on success mark the
//!    code's step used and clear the user's keys. Then the attempt leaves the
//!    in-flight set.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_server_auth::{
    IdentitySource, Local, StoredCredentials, ThrottlePolicy, Verdict, SIGN_IN_BACKOFF,
    TOTP_LOCKOUT,
};
use rusqlite::{Connection, TransactionBehavior};

use crate::store::{self, UserSecrets};
use crate::{AppState, StoreError};

/// The address a throttle counts: IPv4 as is (IPv4-mapped IPv6 too), IPv6
/// by its /64, since one host usually holds a whole /64.
pub fn throttle_addr(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let prefix = u128::from(v6) & !((1u128 << 64) - 1);
                format!("{}/64", Ipv6Addr::from(prefix))
            }
        },
    }
}

pub fn ip_key(ip: IpAddr) -> String {
    format!("ip:{}", throttle_addr(ip))
}

pub fn user_key(username: &str) -> String {
    format!("user:{}", username.trim().to_lowercase())
}

pub fn totp_key(username: &str) -> String {
    format!("totp:{}", username.trim().to_lowercase())
}

pub fn invite_ip_key(ip: IpAddr) -> String {
    format!("invite-ip:{}", throttle_addr(ip))
}

/// The result of a throttled sign-in check.
#[derive(Debug)]
pub enum SignInCheck {
    /// Password and TOTP are right and the account is enabled.
    Ok(Box<UserSecrets>),
    /// Too many failures from this address or for this username.
    Throttled { retry_after: u64 },
    /// Five wrong TOTP codes; locked for 15 minutes.
    TotpLocked { retry_after: u64 },
    /// Wrong username, password or TOTP code (or a code already used).
    WrongCredentials,
    /// Right password and code, but the account is disabled.
    Disabled,
}

/// `Err(seconds)` if `key` is locked under `policy`.
pub fn check_key(
    conn: &Connection,
    key: &str,
    policy: ThrottlePolicy,
    now: i64,
) -> Result<Result<(), u64>, StoreError> {
    Ok(policy.check(store::get_throttle(conn, key)?, now))
}

/// Records a failure for `key`; returns the remaining lock, if the failure locked it.
pub fn fail_key(
    conn: &Connection,
    key: &str,
    policy: ThrottlePolicy,
    now: i64,
) -> Result<Option<u64>, StoreError> {
    let next = policy.record_failure(store::get_throttle(conn, key)?, now);
    store::put_throttle(conn, key, next)?;
    Ok(policy.check(next, now).err())
}

/// Sign-in attempts in flight, per throttle key (one per server process).
#[derive(Debug, Default)]
pub struct SignInGate {
    pending: Mutex<HashMap<String, u32>>,
}

impl SignInGate {
    pub fn new() -> Arc<SignInGate> {
        Arc::new(SignInGate::default())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, u32>> {
        match self.pending.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Attempts in flight for `key`.
    pub fn pending(&self, key: &str) -> u32 {
        self.lock().get(key).copied().unwrap_or(0)
    }
}

/// One attempt's place in the in-flight set; leaving it (drop) happens after
/// the attempt's failure is recorded, or if the attempt is abandoned.
struct Reservation {
    gate: Arc<SignInGate>,
    keys: [String; 3],
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut pending = self.gate.lock();
        for key in &self.keys {
            if let Some(count) = pending.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    pending.remove(key);
                }
            }
        }
    }
}

enum Reserved {
    Refused(SignInCheck),
    Go(Reservation, Option<Box<UserSecrets>>),
}

/// The keys of one attempt: `[ip, user, totp]`.
fn keys_for(ip: IpAddr, username: &str) -> [String; 3] {
    [ip_key(ip), user_key(username), totp_key(username)]
}

/// Step 1: checks the throttles (attempts in flight count as failures),
/// joins the in-flight set and reads the account.
fn reserve(
    conn: &mut Connection,
    gate: &Arc<SignInGate>,
    keys: [String; 3],
    username: &str,
    now: i64,
) -> Result<Reserved, StoreError> {
    let tx = conn.transaction()?;
    let [ip, user, totp] = &keys;
    {
        let mut pending = gate.lock();
        let state = |key: &String| -> Result<_, StoreError> {
            Ok((
                store::get_throttle(&tx, key)?,
                pending.get(key).copied().unwrap_or(0),
            ))
        };
        let (totp_state, totp_pending) = state(totp)?;
        if let Err(retry_after) = TOTP_LOCKOUT.check_pending(totp_state, totp_pending, now) {
            return Ok(Reserved::Refused(SignInCheck::TotpLocked { retry_after }));
        }
        for key in [ip, user] {
            let (row, in_flight) = state(key)?;
            if let Err(retry_after) = SIGN_IN_BACKOFF.check_pending(row, in_flight, now) {
                return Ok(Reserved::Refused(SignInCheck::Throttled { retry_after }));
            }
        }
        for key in &keys {
            *pending.entry(key.clone()).or_default() += 1;
        }
    }
    let reservation = Reservation {
        gate: gate.clone(),
        keys: keys.clone(),
    };
    let secrets = store::user_secrets_by_name(&tx, username)?.map(Box::new);
    tx.commit()?;
    Ok(Reserved::Go(reservation, secrets))
}

/// Step 2: the password and code check. Pure CPU (argon2); no connection.
fn verify(
    identity: &dyn IdentitySource,
    secrets: Option<&UserSecrets>,
    password: &str,
    totp: &str,
    now: i64,
) -> Verdict {
    let stored = secrets.map(|s| StoredCredentials {
        password_hash: s.password_hash.as_deref(),
        totp_secret: s.totp_secret.as_deref(),
        totp_last_step: s.totp_last_step,
    });
    identity.verify(stored, password, totp, now)
}

/// Step 3: records the outcome in one write transaction.
fn settle(
    conn: &mut Connection,
    keys: &[String; 3],
    verdict: Verdict,
    secrets: Option<Box<UserSecrets>>,
    now: i64,
) -> Result<SignInCheck, StoreError> {
    let [ip, user, totp] = keys;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let check = match (verdict, secrets) {
        (Verdict::Ok { totp_step }, Some(secrets)) => {
            if secrets.user.disabled {
                SignInCheck::Disabled
            } else if store::accept_totp_step(&tx, secrets.user.id, totp_step)? {
                store::clear_throttle(&tx, user)?;
                store::clear_throttle(&tx, totp)?;
                SignInCheck::Ok(secrets)
            } else {
                // Another request used this code a moment ago.
                wrong_totp(&tx, ip, user, totp, now)?
            }
        }
        (Verdict::WrongTotp, Some(_)) => wrong_totp(&tx, ip, user, totp, now)?,
        _ => {
            fail_key(&tx, ip, SIGN_IN_BACKOFF, now)?;
            fail_key(&tx, user, SIGN_IN_BACKOFF, now)?;
            SignInCheck::WrongCredentials
        }
    };
    tx.commit()?;
    Ok(check)
}

fn wrong_totp(
    conn: &Connection,
    ip: &str,
    user: &str,
    totp: &str,
    now: i64,
) -> Result<SignInCheck, StoreError> {
    fail_key(conn, ip, SIGN_IN_BACKOFF, now)?;
    fail_key(conn, user, SIGN_IN_BACKOFF, now)?;
    Ok(match fail_key(conn, totp, TOTP_LOCKOUT, now)? {
        Some(retry_after) => SignInCheck::TotpLocked { retry_after },
        None => SignInCheck::WrongCredentials,
    })
}

/// Checks the throttles, then the password and TOTP code, recording
/// failures; on success marks the code used and clears the username's
/// counters. Parallel attempts for the same address or username count
/// against each other while they run.
///
/// The work runs in its own task, so a client hanging up mid-check can't
/// skip the failure being recorded.
pub async fn check_sign_in(
    state: &AppState,
    ip: IpAddr,
    username: &str,
    password: &str,
    totp: &str,
) -> Result<SignInCheck, StoreError> {
    let state = state.clone();
    let (username, password, totp) = (username.to_string(), password.to_string(), totp.to_string());
    let task = tokio::spawn(async move {
        let now = state.now();
        let keys = keys_for(ip, &username);
        let gate = state.sign_in_gate().clone();
        let reserved = {
            let keys = keys.clone();
            state
                .db()
                .run(move |conn| reserve(conn, &gate, keys, &username, now))
                .await?
        };
        let (reservation, secrets) = match reserved {
            Reserved::Refused(check) => return Ok(check),
            Reserved::Go(reservation, secrets) => (reservation, secrets),
        };
        let (verdict, secrets) = state
            .with_hasher(move |local: &Local| {
                let verdict = verify(local, secrets.as_deref(), &password, &totp, now);
                (verdict, secrets)
            })
            .await
            .map_err(|e| StoreError::Worker(e.to_string()))?;
        let check = state
            .db()
            .run(move |conn| settle(conn, &keys, verdict, secrets, now))
            .await;
        drop(reservation);
        check
    });
    task.await.map_err(|e| StoreError::Worker(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_conn;
    use halo_server_auth::{totp_at, PasswordHasher, PasswordParams, TotpSecret};

    struct Fixture {
        conn: Connection,
        gate: Arc<SignInGate>,
        local: Local,
        secret: TotpSecret,
    }

    fn fixture() -> Fixture {
        let conn = test_conn();
        let local = Local::new(PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap());
        let secret = TotpSecret::generate();
        let user = store::create_user(&conn, "Ada", false, 0).unwrap();
        let hash = local.hasher().hash("password-1").unwrap();
        store::set_credentials(&conn, user.id, Some(&hash), Some(secret.as_bytes())).unwrap();
        Fixture {
            conn,
            gate: SignInGate::new(),
            local,
            secret,
        }
    }

    impl Fixture {
        /// The three steps on one connection, in order.
        fn check(
            &mut self,
            ip: IpAddr,
            username: &str,
            password: &str,
            totp: &str,
            now: i64,
        ) -> SignInCheck {
            let keys = keys_for(ip, username);
            match reserve(&mut self.conn, &self.gate, keys.clone(), username, now).unwrap() {
                Reserved::Refused(check) => check,
                Reserved::Go(reservation, secrets) => {
                    let verdict = verify(&self.local, secrets.as_deref(), password, totp, now);
                    let check = settle(&mut self.conn, &keys, verdict, secrets, now).unwrap();
                    drop(reservation);
                    check
                }
            }
        }

        fn code(&self, now: i64) -> String {
            format!("{:06}", totp_at(self.secret.as_bytes(), now as u64))
        }

        fn wrong_code(&self, now: i64) -> String {
            format!(
                "{:06}",
                (totp_at(self.secret.as_bytes(), now as u64) + 1) % 1_000_000
            )
        }
    }

    const NOW: i64 = 1_700_000_000;

    fn ip() -> IpAddr {
        "198.51.100.1".parse().unwrap()
    }

    #[test]
    fn right_credentials_pass_and_wrong_ones_back_off() {
        let mut f = fixture();
        let code = f.code(NOW);
        let ok = f.check(ip(), "ada", "password-1", &code, NOW);
        assert!(matches!(ok, SignInCheck::Ok(s) if s.user.username == "Ada"));
        for _ in 0..3 {
            let r = f.check(ip(), "ada", "nope", "000000", NOW);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        // The 4th failure sets a 2 s wait; the next attempt is refused.
        f.check(ip(), "ada", "nope", "000000", NOW);
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        // Another address is still blocked by the username counter.
        let other: IpAddr = "198.51.100.2".parse().unwrap();
        let r = f.check(other, "ADA", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { .. }));
        let later = NOW + 2;
        let r = f.check(other, "ada", "password-1", &f.code(later + 30), later);
        assert!(matches!(r, SignInCheck::Ok(_)));
        assert_eq!(
            store::get_throttle(&f.conn, &user_key("ada")).unwrap(),
            Default::default()
        );
        assert_eq!(
            f.gate.pending(&user_key("ada")),
            0,
            "nothing left in flight"
        );
    }

    #[test]
    fn unknown_users_count_as_failures() {
        let mut f = fixture();
        for _ in 0..4 {
            let r = f.check(ip(), "ghost", "x", "000000", NOW);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Throttled { .. }), "ip counter");
    }

    #[test]
    fn a_code_works_once() {
        let mut f = fixture();
        let code = f.code(NOW);
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &code, NOW),
            SignInCheck::Ok(_)
        ));
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &code, NOW + 1),
            SignInCheck::WrongCredentials
        ));
        // The next step's code works.
        let next = f.code(NOW + 30);
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &next, NOW + 1),
            SignInCheck::Ok(_)
        ));
    }

    #[test]
    fn wrong_codes_back_off_like_wrong_passwords_then_lock() {
        let mut f = fixture();
        let mut now = NOW;
        // Wrong codes count against the username like wrong passwords, so
        // the backoff can't tell a right password from a wrong one.
        for _ in 0..3 {
            let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
        assert!(matches!(r, SignInCheck::WrongCredentials));
        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        // The fifth wrong code locks the username for 15 minutes.
        now += 2;
        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 900 }));
        let r = f.check(ip(), "ada", "password-1", &f.code(now + 899), now + 899);
        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 1 }));
        now += 900;
        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
        assert!(matches!(r, SignInCheck::Ok(_)));
    }

    #[test]
    fn attempts_in_flight_count_against_new_ones() {
        let mut f = fixture();
        // Three attempts for "ada" are being verified elsewhere.
        for key in keys_for(ip(), "ada") {
            f.gate.lock().insert(key, 3);
        }
        let other: IpAddr = "203.0.113.4".parse().unwrap();
        let r = f.check(other, "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Ok(_)), "a fourth may run");
        f.gate.lock().insert(user_key("ada"), 4);
        let r = f.check(other, "ada", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        assert_eq!(f.gate.pending(&ip_key(other)), 0);
    }

    #[test]
    fn disabled_accounts_are_reported_only_after_both_factors() {
        let mut f = fixture();
        let user = store::find_user_by_name(&f.conn, "ada").unwrap().unwrap();
        store::set_disabled(&f.conn, user.id, true).unwrap();
        let r = f.check(ip(), "ada", "bad-password", "000000", NOW);
        assert!(matches!(r, SignInCheck::WrongCredentials));
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Disabled));
    }

    #[test]
    fn ipv6_addresses_are_throttled_by_slash_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(ip_key(a), "ip:2001:db8:1:2::/64");
        assert_eq!(ip_key(a), ip_key(b));
        assert_ne!(ip_key(a), ip_key(c));
        assert_eq!(invite_ip_key(b), "invite-ip:2001:db8:1:2::/64");
        let mapped: IpAddr = "::ffff:198.51.100.1".parse().unwrap();
        assert_eq!(ip_key(mapped), ip_key(ip()));
    }
}
