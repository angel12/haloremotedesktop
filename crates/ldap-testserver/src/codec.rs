//! `ldap3_proto`'s codec, made able to carry binary filter values.
//!
//! The stock decoder turns every equality value of a filter into a `String`
//! and rejects requests whose value is not UTF-8, which is what an
//! `(objectGUID=\xx\xx...)` filter holds. This wrapper parses the BER itself,
//! rewrites each non-UTF-8 equality value into a marked string
//! ([`MARK`] followed by one char per byte), and hands the result to
//! `ldap3_proto`. [`filter_value_bytes`] undoes it.

use std::io;

use bytes::{Buf, BytesMut};
use ldap3_lber::common::TagClass;
use ldap3_lber::parse::{Parser, DEFAULT_MAX_BER_DEPTH};
use ldap3_lber::structure::{StructureTag, PL};
use ldap3_proto::proto::LdapMsg;
use ldap3_proto::{LdapCodec, DEFAULT_MAX_BER_SIZE};
use tokio_util::codec::{Decoder, Encoder};

/// Private-use char that starts a rewritten binary value.
pub(crate) const MARK: char = '\u{F8FF}';

/// The bytes a filter value stands for: the original bytes of a rewritten
/// binary value, otherwise the string's UTF-8 bytes.
pub(crate) fn filter_value_bytes(value: &str) -> Vec<u8> {
    match value.strip_prefix(MARK) {
        Some(rest) => rest.chars().map(|c| c as u32 as u8).collect(),
        None => value.as_bytes().to_vec(),
    }
}

/// Whether a decoded value was a non-UTF-8 one rewritten by this codec.
pub(crate) fn is_marked(value: &str) -> bool {
    value.starts_with(MARK)
}

fn mark_if_binary(bytes: &mut Vec<u8>) {
    if std::str::from_utf8(bytes).is_err() {
        let marked: String = std::iter::once(MARK)
            .chain(bytes.iter().map(|b| *b as char))
            .collect();
        *bytes = marked.into_bytes();
    }
}

#[derive(Default)]
pub(crate) struct Codec {
    inner: LdapCodec,
}

impl Decoder for Codec {
    type Item = LdapMsg;
    type Error = io::Error;

    fn decode(&mut self, buf: &mut BytesMut) -> io::Result<Option<LdapMsg>> {
        if buf.len() > DEFAULT_MAX_BER_SIZE * 2 {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "request too large",
            ));
        }
        let mut parser = Parser::new(DEFAULT_MAX_BER_DEPTH);
        let (size, mut tag) = match parser.parse(buf) {
            Ok((rem, tag)) => (buf.len() - rem.len(), tag),
            Err(ldap3_lber::Err::Incomplete(_)) => return Ok(None),
            Err(_) => return Err(io::Error::other("lber parser")),
        };
        if size > DEFAULT_MAX_BER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "request too large",
            ));
        }
        buf.advance(size);
        rewrite_message(&mut tag);
        LdapMsg::try_from(tag).map(Some).map_err(io::Error::other)
    }
}

impl Encoder<LdapMsg> for Codec {
    type Error = io::Error;

    fn encode(&mut self, msg: LdapMsg, buf: &mut BytesMut) -> io::Result<()> {
        self.inner.encode(msg, buf)
    }
}

/// `LDAPMessage ::= SEQUENCE { id, protocolOp, ... }`; a search request is
/// `[APPLICATION 3]` with the filter as its seventh element.
fn rewrite_message(msg: &mut StructureTag) {
    let PL::C(parts) = &mut msg.payload else {
        return;
    };
    let Some(op) = parts.get_mut(1) else { return };
    if op.class != TagClass::Application || op.id != 3 {
        return;
    }
    if let PL::C(fields) = &mut op.payload {
        if let Some(filter) = fields.get_mut(6) {
            rewrite_filter(filter);
        }
    }
}

fn rewrite_filter(f: &mut StructureTag) {
    if f.class != TagClass::Context {
        return;
    }
    match (f.id, &mut f.payload) {
        // and, or
        (0 | 1, PL::C(items)) => items.iter_mut().for_each(rewrite_filter),
        // not
        (2, PL::C(items)) => items.iter_mut().for_each(rewrite_filter),
        // equalityMatch: attribute, value
        (3, PL::C(items)) => {
            if let Some(StructureTag {
                payload: PL::P(bytes),
                ..
            }) = items.get_mut(1)
            {
                mark_if_binary(bytes);
            }
        }
        // substrings: attribute, SEQUENCE of initial / any / final
        (4, PL::C(items)) => {
            if let Some(StructureTag {
                payload: PL::C(parts),
                ..
            }) = items.get_mut(1)
            {
                for p in parts {
                    if let PL::P(bytes) = &mut p.payload {
                        mark_if_binary(bytes);
                    }
                }
            }
        }
        // extensibleMatch: rule, type, value, dnAttributes (all primitive)
        (9, PL::C(items)) => {
            for p in items {
                if let PL::P(bytes) = &mut p.payload {
                    mark_if_binary(bytes);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_values_round_trip() {
        let raw = [0x80u8, 0xff, 0x00, 0x41];
        let marked: String = std::iter::once(MARK)
            .chain(raw.iter().map(|b| *b as char))
            .collect();
        assert_eq!(filter_value_bytes(&marked), raw);
        assert_eq!(filter_value_bytes("dana"), b"dana");
    }
}
