//! Filter escaping, DN comparison, and directory ids.

use std::fmt::Write as _;

/// RFC 4515 escaping of a filter value: `*`, `(`, `)`, `\` and NUL.
pub fn escape_filter_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '*' => out.push_str("\\2a"),
            '(' => out.push_str("\\28"),
            ')' => out.push_str("\\29"),
            '\\' => out.push_str("\\5c"),
            '\0' => out.push_str("\\00"),
            c => out.push(c),
        }
    }
    out
}

/// Every byte as `\xx` (for a binary value such as `objectGUID`).
pub fn escape_filter_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for b in bytes {
        let _ = write!(out, "\\{b:02x}");
    }
    out
}

/// Lower-cases a DN and removes spaces around unescaped `,` and `=`. For
/// comparison only; never send the result to a directory.
pub fn normalize_dn(dn: &str) -> String {
    let mut out = String::with_capacity(dn.len());
    let mut escaped = false;
    let mut skip_space = true;
    for c in dn.chars() {
        if escaped {
            out.extend(c.to_lowercase());
            escaped = false;
            skip_space = false;
            continue;
        }
        match c {
            '\\' => {
                out.push(c);
                escaped = true;
                skip_space = false;
            }
            ',' | '=' | ';' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(if c == ';' { ',' } else { c });
                skip_space = true;
            }
            ' ' if skip_space => {}
            c => {
                out.extend(c.to_lowercase());
                skip_space = false;
            }
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Whether two DNs are the same after [`normalize_dn`].
pub fn dn_eq(a: &str, b: &str) -> bool {
    normalize_dn(a) == normalize_dn(b)
}

fn is_guid_attr(attr: &str) -> bool {
    attr.eq_ignore_ascii_case("objectGUID")
}

/// The directory id as Halo stores it: an AD `objectGUID` becomes 32
/// lower-case hex digits of the raw bytes; any other id is the attribute's
/// string value.
pub fn directory_id_from(attr: &str, raw: &[u8]) -> String {
    if is_guid_attr(attr) {
        let mut out = String::with_capacity(raw.len() * 2);
        for b in raw {
            let _ = write!(out, "{b:02x}");
        }
        out
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// The equality filter for a stored directory id: `(objectGUID=\xx..)` from
/// the hex form, or `(<attr>=<escaped id>)`. An id that is not valid hex for a
/// GUID attribute yields a filter that matches nothing.
pub fn directory_id_filter(attr: &str, id: &str) -> String {
    if is_guid_attr(attr) {
        if let Some(bytes) = hex_decode(id) {
            return format!("({attr}={})", escape_filter_bytes(&bytes));
        }
    }
    format!("({attr}={})", escape_filter_value(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        assert_eq!(escape_filter_value("a*(b)\\c\0"), "a\\2a\\28b\\29\\5cc\\00");
        assert_eq!(escape_filter_value("plain ü"), "plain ü");
        assert_eq!(escape_filter_bytes(&[0xff, 0x00, 0x1a]), "\\ff\\00\\1a");
    }

    #[test]
    fn dn_normalising() {
        assert_eq!(
            normalize_dn(" CN=Dana , OU=People ,DC=Halo, dc=test "),
            "cn=dana,ou=people,dc=halo,dc=test"
        );
        assert!(dn_eq("cn=a,dc=x", "CN=A, DC=X"));
        assert!(!dn_eq("cn=a,dc=x", "cn=b,dc=x"));
        assert_eq!(normalize_dn("cn=a\\, b,dc=x"), "cn=a\\, b,dc=x");
    }

    #[test]
    fn a_guid_that_is_valid_utf8_round_trips() {
        let raw = b"0123456789abcdef"; // all ASCII
        let id = directory_id_from("objectGUID", raw);
        assert_eq!(id, "30313233343536373839616263646566");
        let f = directory_id_filter("objectGUID", &id);
        assert_eq!(f, format!("(objectGUID={})", escape_filter_bytes(raw)));
    }

    #[test]
    fn ids() {
        assert_eq!(directory_id_from("objectGUID", &[0xab, 0x01]), "ab01");
        assert_eq!(directory_id_from("entryUUID", b"AbC-1"), "AbC-1");
        assert_eq!(
            directory_id_filter("objectGUID", "ab01"),
            "(objectGUID=\\ab\\01)"
        );
        assert_eq!(
            directory_id_filter("entryUUID", "a*b"),
            "(entryUUID=a\\2ab)"
        );
        assert_eq!(directory_id_filter("objectGUID", "zz"), "(objectGUID=zz)");
    }
}
