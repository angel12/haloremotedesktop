//! Fractional indexing: generate a key that sorts between two neighbours,
//! so moving a node only rewrites that node.

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SortKeyError {
    #[error("invalid sort key {0:?}")]
    Invalid(String),
    #[error("sort keys out of order: {0:?} must be < {1:?}")]
    OutOfOrder(String, String),
}

/// Returns a key strictly between `before` and `after`.
/// `None` means "start of list" / "end of list".
/// Valid existing keys have no length cap: even oversized synced keys remain
/// editable. Generation uses linear space and constant stack, so callers need
/// not reject or rebalance compatible keys merely because they are long.
///
/// # Errors
/// Returns [`SortKeyError::Invalid`] for empty keys, keys ending in `0`, or
/// characters outside ASCII `0-9`, `A-Z`, and `a-z`. Returns
/// [`SortKeyError::OutOfOrder`] if both neighbours exist and `before >= after`.
pub fn key_between(before: Option<&str>, after: Option<&str>) -> Result<String, SortKeyError> {
    if let Some(b) = before {
        validate(b)?;
    }
    if let Some(a) = after {
        validate(a)?;
    }
    if let (Some(b), Some(a)) = (before, after) {
        if b >= a {
            return Err(SortKeyError::OutOfOrder(b.to_owned(), a.to_owned()));
        }
    }
    Ok(midpoint(
        before.unwrap_or("").as_bytes(),
        after.map(str::as_bytes),
    ))
}

fn digit_value(c: u8) -> Option<usize> {
    DIGITS.iter().position(|&d| d == c)
}

fn validate(key: &str) -> Result<(), SortKeyError> {
    let ok =
        !key.is_empty() && !key.ends_with('0') && key.bytes().all(|c| digit_value(c).is_some());
    if ok {
        Ok(())
    } else {
        Err(SortKeyError::Invalid(key.to_owned()))
    }
}

/// `a` < `b` as base-62 fractions; `a` may be empty (= 0); `b == None` means 1.
fn midpoint(mut a: &[u8], mut b: Option<&[u8]>) -> String {
    let mut out = String::new();
    loop {
        if let Some(upper) = b {
            let mut n = 0;
            while n < upper.len() && a.get(n).copied().unwrap_or(b'0') == upper[n] {
                n += 1;
            }
            if n > 0 {
                out.push_str(std::str::from_utf8(&upper[..n]).expect("validated ascii"));
                a = a.get(n..).unwrap_or_default();
                b = Some(&upper[n..]);
                continue;
            }
        }
        let da = a
            .first()
            .map_or(0, |&c| digit_value(c).expect("validated digit"));
        let db = b.map_or(DIGITS.len(), |b| {
            digit_value(b[0]).expect("validated digit")
        });
        if db - da > 1 {
            out.push(DIGITS[(da + db) / 2] as char);
            return out;
        }
        if let Some(upper) = b.filter(|upper| upper.len() > 1) {
            out.push(upper[0] as char);
            return out;
        }
        out.push(DIGITS[da] as char);
        a = a.get(1..).unwrap_or_default();
        b = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn oversized_compatible_keys_remain_editable_without_recursion() {
        let lower = "z".repeat(100_000);
        let next = key_between(Some(&lower), None).unwrap();
        assert!(next > lower);
        let upper = format!("{}1", "0".repeat(100_000));
        let before = key_between(None, Some(&upper)).unwrap();
        assert!(before < upper);
        let between = key_between(Some(&lower), Some(&next)).unwrap();
        assert!(lower < between && between < next);
    }

    #[test]
    fn known_values() {
        assert_eq!(key_between(None, None).unwrap(), "V");
        assert_eq!(key_between(Some("V"), None).unwrap(), "k");
        assert_eq!(key_between(None, Some("V")).unwrap(), "F");
        assert_eq!(key_between(Some("U"), Some("V")).unwrap(), "UV");
        assert_eq!(key_between(None, Some("1")).unwrap(), "0V");
        assert_eq!(key_between(Some("UV"), Some("V")).unwrap(), "Uk");
    }

    #[test]
    fn rejects_invalid_keys() {
        assert!(matches!(
            key_between(Some("V0"), None),
            Err(SortKeyError::Invalid(_))
        ));
        assert!(matches!(
            key_between(Some("a-b"), None),
            Err(SortKeyError::Invalid(_))
        ));
        assert!(matches!(
            key_between(Some(""), None),
            Err(SortKeyError::Invalid(_))
        ));
        assert!(matches!(
            key_between(Some("k"), Some("V")),
            Err(SortKeyError::OutOfOrder(_, _))
        ));
        assert!(matches!(
            key_between(Some("V"), Some("V")),
            Err(SortKeyError::OutOfOrder(_, _))
        ));
    }

    proptest! {
        #[test]
        fn repeated_inserts_stay_strictly_ordered(
            positions in proptest::collection::vec(0usize..1000, 1..200)
        ) {
            let mut keys: Vec<String> = Vec::new();
            for p in positions {
                let i = p % (keys.len() + 1);
                let before = if i == 0 { None } else { Some(keys[i - 1].as_str()) };
                let after = keys.get(i).map(String::as_str);
                let k = key_between(before, after).unwrap();
                keys.insert(i, k);
            }
            for w in keys.windows(2) {
                prop_assert!(w[0] < w[1], "{:?} !< {:?}", w[0], w[1]);
            }
            for k in &keys {
                prop_assert!(!k.ends_with('0'));
            }
        }
    }
}
