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
fn midpoint(a: &[u8], b: Option<&[u8]>) -> String {
    let empty: &[u8] = &[];
    if let Some(b) = b {
        // Shared prefix (a padded with '0') carries over unchanged.
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(b'0') == b[n] {
            n += 1;
        }
        if n > 0 {
            let rest_a = if n < a.len() { &a[n..] } else { empty };
            let mut out = std::str::from_utf8(&b[..n])
                .expect("validated ascii")
                .to_owned();
            out.push_str(&midpoint(rest_a, Some(&b[n..])));
            return out;
        }
    }
    let da = a
        .first()
        .map_or(0, |&c| digit_value(c).expect("validated digit"));
    let db = b.map_or(DIGITS.len(), |b| {
        digit_value(b[0]).expect("validated digit")
    });
    if db - da > 1 {
        return (DIGITS[(da + db) / 2] as char).to_string();
    }
    match b {
        // b's first digit alone sorts between a and b.
        Some(b) if b.len() > 1 => (b[0] as char).to_string(),
        _ => {
            let rest_a = if a.len() > 1 { &a[1..] } else { empty };
            let mut out = (DIGITS[da] as char).to_string();
            out.push_str(&midpoint(rest_a, None));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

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
