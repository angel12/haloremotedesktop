use std::fmt;
use std::str::FromStr;

/// Response header carrying the server's [`API_VERSION`] on every response.
pub const API_VERSION_HEADER: &str = "Halo-Api";

/// The API version this crate describes. A client seeing a newer `major`
/// pauses sync; a newer `minor` is compatible.
pub const API_VERSION: ApiVersion = ApiVersion { major: 4, minor: 0 };

/// `major.minor`, as sent in the `Halo-Api` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiVersion {
    pub major: u16,
    pub minor: u16,
}

impl ApiVersion {
    /// True when a client built against `self` can talk to a server at `server`.
    pub fn is_compatible_with(self, server: ApiVersion) -> bool {
        server.major == self.major
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for ApiVersion {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (major, minor) = s.trim().split_once('.').ok_or(())?;
        Ok(ApiVersion {
            major: major.parse().map_err(|_| ())?,
            minor: minor.parse().map_err(|_| ())?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_round_trips_through_its_header_text() {
        assert_eq!(API_VERSION.to_string(), "4.0");
        assert_eq!("4.0".parse::<ApiVersion>(), Ok(API_VERSION));
        assert_eq!(
            " 2.13 ".parse::<ApiVersion>(),
            Ok(ApiVersion {
                major: 2,
                minor: 13
            })
        );
        assert!("1".parse::<ApiVersion>().is_err());
        assert!("a.b".parse::<ApiVersion>().is_err());
    }

    #[test]
    fn only_a_different_major_is_incompatible() {
        let newer_minor = ApiVersion { major: 4, minor: 7 };
        let newer_major = ApiVersion { major: 5, minor: 0 };
        let older_major = ApiVersion { major: 2, minor: 0 };
        assert!(API_VERSION.is_compatible_with(newer_minor));
        assert!(!API_VERSION.is_compatible_with(newer_major));
        assert!(!API_VERSION.is_compatible_with(older_major));
    }
}
