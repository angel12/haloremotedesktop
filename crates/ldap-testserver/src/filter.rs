//! Filter evaluation. Anything unsupported is refused up front, so a
//! short-circuited `and` / `or` can never hide an unsupported term.

use ldap3_proto::proto::{LdapFilter, LdapMatchingRuleAssertion};

use crate::codec::is_marked;
use crate::directory::{norm_dn, Entry, Profile, State};

pub(crate) const IN_CHAIN: &str = "1.2.840.113556.1.4.1941";
pub(crate) const BIT_AND: &str = "1.2.840.113556.1.4.803";

/// What a filter term needs that we do not offer.
#[derive(Debug)]
pub(crate) struct Unsupported(pub String);

fn is_dn_attr(name: &str) -> bool {
    name.eq_ignore_ascii_case("member") || name.eq_ignore_ascii_case("memberOf")
}

fn is_binary_attr(name: &str) -> bool {
    name.eq_ignore_ascii_case("objectGUID")
}

/// Rewrites an extensible match with no rule into the equality it means.
fn plain_equality(m: &LdapMatchingRuleAssertion) -> Option<(&str, &str)> {
    match (&m.matching_rule, &m.type_, m.dn_attributes) {
        (None, Some(t), false) => Some((t.as_str(), m.match_value.as_str())),
        _ => None,
    }
}

/// Refuses filters this server does not implement.
pub(crate) fn validate(f: &LdapFilter, profile: Profile) -> Result<(), Unsupported> {
    match f {
        LdapFilter::And(v) | LdapFilter::Or(v) => v.iter().try_for_each(|i| validate(i, profile)),
        LdapFilter::Not(i) => validate(i, profile),
        LdapFilter::Equality(..) | LdapFilter::Present(_) => Ok(()),
        LdapFilter::Substring(a, _) if is_binary_attr(a) => {
            Err(Unsupported(format!("substring match on {a}")))
        }
        LdapFilter::Substring(a, s)
            if s.initial
                .iter()
                .chain(&s.any)
                .chain(&s.final_)
                .any(|v| is_marked(v)) =>
        {
            Err(Unsupported(format!("non-UTF-8 substring value on {a}")))
        }
        LdapFilter::Substring(..) => Ok(()),
        LdapFilter::GreaterOrEqual(a, _) => Err(Unsupported(format!(">= on {a}"))),
        LdapFilter::LessOrEqual(a, _) => Err(Unsupported(format!("<= on {a}"))),
        LdapFilter::Approx(a, _) => Err(Unsupported(format!("~= on {a}"))),
        LdapFilter::Extensible(m)
            if m.matching_rule
                .iter()
                .chain(&m.type_)
                .chain([&m.match_value])
                .any(|v| is_marked(v)) =>
        {
            Err(Unsupported("non-UTF-8 value in an extensible match".into()))
        }
        LdapFilter::Extensible(m) => {
            if plain_equality(m).is_some() {
                return Ok(());
            }
            let ty = m.type_.as_deref().unwrap_or("");
            let ad = profile == Profile::ActiveDirectory;
            match (m.matching_rule.as_deref(), m.dn_attributes) {
                (Some(IN_CHAIN), false) if ad && is_dn_attr(ty) => Ok(()),
                (Some(BIT_AND), false)
                    if ad
                        && ty.eq_ignore_ascii_case("userAccountControl")
                        && m.match_value.parse::<i64>().is_ok() =>
                {
                    Ok(())
                }
                _ => Err(Unsupported(format!(
                    "extensible match {:?} on {:?}",
                    m.matching_rule, m.type_
                ))),
            }
        }
    }
}

/// Evaluates a validated filter against one entry.
pub(crate) fn matches(state: &State, entry: &Entry, f: &LdapFilter) -> bool {
    match f {
        LdapFilter::And(v) => v.iter().all(|i| matches(state, entry, i)),
        LdapFilter::Or(v) => v.iter().any(|i| matches(state, entry, i)),
        LdapFilter::Not(i) => !matches(state, entry, i),
        LdapFilter::Present(a) => entry.get(a).is_some_and(|v| !v.is_empty()),
        LdapFilter::Equality(a, v) => equality(entry, a, v),
        LdapFilter::Substring(a, s) => entry.get(a).is_some_and(|vals| {
            vals.iter().any(|raw| {
                substring(
                    &String::from_utf8_lossy(raw).to_lowercase(),
                    s.initial.as_deref().map(str::to_lowercase),
                    &s.any.iter().map(|x| x.to_lowercase()).collect::<Vec<_>>(),
                    s.final_.as_deref().map(str::to_lowercase),
                )
            })
        }),
        LdapFilter::Extensible(m) => {
            if let Some((a, v)) = plain_equality(m) {
                return equality(entry, a, v);
            }
            let ty = m.type_.as_deref().unwrap_or("");
            match m.matching_rule.as_deref() {
                Some(IN_CHAIN) if ty.eq_ignore_ascii_case("member") => {
                    // The entry is a group whose transitive members include the value.
                    state.is_group(&entry.dn)
                        && state
                            .member_closure(&entry.dn)
                            .contains(&norm_dn(&m.match_value))
                }
                Some(IN_CHAIN) => {
                    // memberOf: the value is a group whose transitive members include the entry.
                    state.is_group(&m.match_value)
                        && state
                            .member_closure(&m.match_value)
                            .contains(&norm_dn(&entry.dn))
                }
                Some(BIT_AND) => {
                    let mask: i64 = m.match_value.parse().unwrap_or(0);
                    entry.get("userAccountControl").is_some_and(|v| {
                        v.iter().any(|raw| {
                            String::from_utf8_lossy(raw)
                                .parse::<i64>()
                                .is_ok_and(|n| mask != 0 && n & mask == mask)
                        })
                    })
                }
                _ => false,
            }
        }
        // Rejected by `validate` before evaluation.
        LdapFilter::GreaterOrEqual(..) | LdapFilter::LessOrEqual(..) | LdapFilter::Approx(..) => {
            false
        }
    }
}

fn equality(entry: &Entry, attr: &str, value: &str) -> bool {
    let Some(vals) = entry.get(attr) else {
        return false;
    };
    vals.iter().any(|raw| {
        if is_binary_attr(attr) {
            raw.as_slice() == crate::codec::filter_value_bytes(value).as_slice()
        } else if is_dn_attr(attr) {
            norm_dn(&String::from_utf8_lossy(raw)) == norm_dn(value)
        } else {
            String::from_utf8_lossy(raw).to_lowercase() == value.to_lowercase()
        }
    })
}

fn substring(value: &str, initial: Option<String>, any: &[String], final_: Option<String>) -> bool {
    let mut rest = value;
    if let Some(i) = &initial {
        let Some(r) = rest.strip_prefix(i.as_str()) else {
            return false;
        };
        rest = r;
    }
    for a in any {
        let Some(pos) = rest.find(a.as_str()) else {
            return false;
        };
        rest = &rest[pos + a.len()..];
    }
    match final_ {
        Some(f) => rest.ends_with(f.as_str()),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::substring;

    #[test]
    fn substrings() {
        let s = |v: &str, i: Option<&str>, a: &[&str], f: Option<&str>| {
            substring(
                v,
                i.map(String::from),
                &a.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
                f.map(String::from),
            )
        };
        assert!(s("abcdef", Some("ab"), &["cd"], Some("ef")));
        assert!(!s("abcdef", Some("ab"), &["cd"], Some("de")));
        assert!(!s("abc", Some("abc"), &[], Some("bc"))); // no overlap
        assert!(s("abcabc", None, &["b", "b"], None));
        assert!(!s("abc", None, &["b", "b"], None));
    }
}
