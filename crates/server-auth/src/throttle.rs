//! Throttling as pure functions over a stored `(failures, locked_until)` pair
//! (the server's `throttle` table) and the current time.
//!
//! `locked_until` doubles as "time of the last failure" for failures that
//! don't lock: those set it to `now`. Failures older than the policy's
//! `forget_after_secs` (counted from `locked_until`) are forgotten, so a typo
//! last week doesn't count toward today's backoff. A success clears the row.

/// One throttle row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThrottleState {
    pub failures: u32,
    /// Unix seconds; attempts before this are refused.
    pub locked_until: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrottlePolicy {
    /// The first `free` failures cost nothing; failure `free + n` makes the
    /// next attempt wait `2^n` seconds, capped at `cap_secs`.
    Backoff {
        free: u32,
        cap_secs: i64,
        forget_after_secs: i64,
    },
    /// `after` failures lock for `lock_secs`, then the count starts again.
    Lockout {
        after: u32,
        lock_secs: i64,
        forget_after_secs: i64,
    },
}

/// Sign-in, invite and admin sign-in, per client IP and per username (§3.5).
pub const SIGN_IN_BACKOFF: ThrottlePolicy = ThrottlePolicy::Backoff {
    free: 3,
    cap_secs: 300,
    forget_after_secs: 3600,
};

/// Wrong TOTP codes per username: 5 lock it for 15 minutes (§3.5).
pub const TOTP_LOCKOUT: ThrottlePolicy = ThrottlePolicy::Lockout {
    after: 5,
    lock_secs: 15 * 60,
    forget_after_secs: 15 * 60,
};

impl ThrottlePolicy {
    fn forget_after(self) -> i64 {
        match self {
            ThrottlePolicy::Backoff {
                forget_after_secs, ..
            }
            | ThrottlePolicy::Lockout {
                forget_after_secs, ..
            } => forget_after_secs,
        }
    }

    /// `Err(seconds to wait)` while locked.
    pub fn check(self, state: ThrottleState, now: i64) -> Result<(), u64> {
        if state.locked_until > now {
            Err(u64::try_from(state.locked_until - now).unwrap_or(1))
        } else {
            Ok(())
        }
    }

    /// Like [`check`](Self::check), counting `pending` attempts still being
    /// verified as failures, so parallel requests can't each pass a check
    /// that only the first should have passed.
    pub fn check_pending(self, state: ThrottleState, pending: u32, now: i64) -> Result<(), u64> {
        let mut state = state;
        for _ in 0..pending.min(64) {
            self.check(state, now)?;
            state = self.record_failure(state, now);
        }
        self.check(state, now)
    }

    /// The state after one more failure at `now`.
    pub fn record_failure(self, state: ThrottleState, now: i64) -> ThrottleState {
        let previous = if state.failures > 0 && now - state.locked_until >= self.forget_after() {
            0
        } else {
            state.failures
        };
        let failures = previous.saturating_add(1);
        match self {
            ThrottlePolicy::Backoff { free, cap_secs, .. } => {
                let wait = if failures > free {
                    let n = failures - free;
                    if n >= 31 {
                        cap_secs
                    } else {
                        (1i64 << n).min(cap_secs)
                    }
                } else {
                    0
                };
                ThrottleState {
                    failures,
                    locked_until: now + wait,
                }
            }
            ThrottlePolicy::Lockout {
                after, lock_secs, ..
            } => {
                if failures >= after {
                    ThrottleState {
                        failures: 0,
                        locked_until: now + lock_secs,
                    }
                } else {
                    ThrottleState {
                        failures,
                        locked_until: now,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_free_failures_then_doubling_waits_capped_at_five_minutes() {
        let mut state = ThrottleState::default();
        let now = 1_000;
        let mut waits = Vec::new();
        for _ in 0..12 {
            assert!(SIGN_IN_BACKOFF.check(state, now).is_ok() || state.locked_until > now);
            state = SIGN_IN_BACKOFF.record_failure(state, now);
            waits.push(state.locked_until - now);
        }
        assert_eq!(waits, [0, 0, 0, 2, 4, 8, 16, 32, 64, 128, 256, 300]);
    }

    #[test]
    fn check_reports_the_remaining_wait() {
        let state = ThrottleState {
            failures: 5,
            locked_until: 1_008,
        };
        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_000), Err(8));
        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_007), Err(1));
        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_008), Ok(()));
    }

    #[test]
    fn old_failures_are_forgotten() {
        let mut state = ThrottleState::default();
        for _ in 0..5 {
            state = SIGN_IN_BACKOFF.record_failure(state, 0);
        }
        assert_eq!(state.failures, 5);
        let later = state.locked_until + 3600;
        let state = SIGN_IN_BACKOFF.record_failure(state, later);
        assert_eq!(state.failures, 1);
        assert_eq!(state.locked_until, later);
    }

    #[test]
    fn five_wrong_totp_codes_lock_for_fifteen_minutes() {
        let mut state = ThrottleState::default();
        for i in 0..4 {
            state = TOTP_LOCKOUT.record_failure(state, 100 + i);
            assert!(TOTP_LOCKOUT.check(state, 100 + i).is_ok());
        }
        state = TOTP_LOCKOUT.record_failure(state, 104);
        assert_eq!(TOTP_LOCKOUT.check(state, 104), Err(900));
        assert_eq!(TOTP_LOCKOUT.check(state, 104 + 899), Err(1));
        assert!(TOTP_LOCKOUT.check(state, 104 + 900).is_ok());
        // After the lock the count starts again.
        let state = TOTP_LOCKOUT.record_failure(state, 104 + 900);
        assert_eq!(state.failures, 1);
    }

    #[test]
    fn pending_attempts_count_as_failures() {
        let clean = ThrottleState::default();
        // Three free failures: a fourth attempt may run alongside three.
        assert!(SIGN_IN_BACKOFF.check_pending(clean, 3, 50).is_ok());
        assert_eq!(SIGN_IN_BACKOFF.check_pending(clean, 4, 50), Err(2));
        // Four codes in flight: the fifth may still be tried; a sixth waits.
        assert!(TOTP_LOCKOUT.check_pending(clean, 4, 50).is_ok());
        assert_eq!(TOTP_LOCKOUT.check_pending(clean, 5, 50), Err(900));
        let locked = SIGN_IN_BACKOFF.record_failure(
            ThrottleState {
                failures: 3,
                locked_until: 50,
            },
            50,
        );
        assert_eq!(SIGN_IN_BACKOFF.check_pending(locked, 0, 50), Err(2));
    }

    #[test]
    fn huge_failure_counts_saturate() {
        let state = ThrottleState {
            failures: u32::MAX,
            locked_until: 10,
        };
        let next = SIGN_IN_BACKOFF.record_failure(state, 10);
        assert_eq!(next.failures, u32::MAX);
        assert_eq!(next.locked_until, 310);
    }
}
