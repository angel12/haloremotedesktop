use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Opaque bytes (envelopes, public and wrapped keys), sent as unpadded base64url.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Blob(pub Vec<u8>);

impl Blob {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for Blob {
    fn from(bytes: Vec<u8>) -> Self {
        Blob(bytes)
    }
}

impl From<&[u8]> for Blob {
    fn from(bytes: &[u8]) -> Self {
        Blob(bytes.to_vec())
    }
}

/// Shows only the length: blobs hold wrapped keys that never go to logs.
impl fmt::Debug for Blob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blob({} bytes)", self.0.len())
    }
}

impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64URL_NOPAD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        BASE64URL_NOPAD
            .decode(text.as_bytes())
            .map(Blob)
            .map_err(|_| serde::de::Error::custom("expected unpadded base64url"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_is_unpadded_base64url() {
        let blob = Blob(vec![0xfb, 0xff, 0x01]);
        assert_eq!(serde_json::to_string(&blob).unwrap(), "\"-_8B\"");
        let back: Blob = serde_json::from_str("\"-_8B\"").unwrap();
        assert_eq!(back, blob);
        assert_eq!(serde_json::to_string(&Blob::default()).unwrap(), "\"\"");
    }

    #[test]
    fn padded_or_standard_base64_is_refused() {
        assert!(serde_json::from_str::<Blob>("\"+/8B\"").is_err());
        assert!(serde_json::from_str::<Blob>("\"AA==\"").is_err());
    }

    #[test]
    fn debug_hides_the_bytes() {
        assert_eq!(format!("{:?}", Blob(vec![1, 2, 3])), "Blob(3 bytes)");
    }
}
