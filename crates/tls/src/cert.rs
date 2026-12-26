//! What the user is shown about a server's TLS certificate, and the public key
//! CredSSP binds to.

use std::net::IpAddr;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{CertificateError, Error as TlsError};
use x509_cert::der::asn1::{Ia5StringRef, PrintableStringRef, Utf8StringRef};
use x509_cert::der::Decode;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::Certificate;

use crate::Error;

/// The common-name attribute (2.5.4.3).
const OID_COMMON_NAME: &str = "2.5.4.3";
/// The subject-alternative-name extension (2.5.29.17).
const OID_SUBJECT_ALT_NAME: &str = "2.5.29.17";

/// A server certificate, as the trust prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// SHA-256 of the DER, as uppercase hex pairs joined by colons.
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
    /// Unix milliseconds.
    pub not_before_ms: i64,
    pub not_after_ms: i64,
    /// The chain ends at a root this device trusts (whatever the name).
    pub trusted_by_system: bool,
    /// The certificate names the host Halo connected to.
    pub name_matches: bool,
    /// The subject public key's bits, which CredSSP binds to.
    pub public_key: Vec<u8>,
}

impl CertInfo {
    /// Reads `der` for a connection to `host`. `trusted_by_system` starts false;
    /// `Handshake::system_trust` answers it on demand (see [`system_trust`]).
    pub fn parse(der: &[u8], host: &str) -> Result<Self, Error> {
        let cert = Certificate::from_der(der)
            .map_err(|e| Error::Protocol(format!("server certificate: {e}")))?;
        let tbs = &cert.tbs_certificate;
        let (dns, ips) = alt_names(&cert);
        let name_matches = if dns.is_empty() && ips.is_empty() {
            common_name(&cert).is_some_and(|cn| name_matches(&cn, host))
        } else {
            match host.trim_matches(['[', ']']).parse::<IpAddr>() {
                Ok(ip) => ips.contains(&ip),
                Err(_) => dns.iter().any(|d| name_matches(d, host)),
            }
        };
        Ok(Self {
            sha256: fingerprint(der),
            subject: tbs.subject.to_string(),
            issuer: tbs.issuer.to_string(),
            not_before_ms: unix_ms(tbs.validity.not_before.to_unix_duration()),
            not_after_ms: unix_ms(tbs.validity.not_after.to_unix_duration()),
            trusted_by_system: false,
            name_matches,
            public_key: tbs
                .subject_public_key_info
                .subject_public_key
                .raw_bytes()
                .to_vec(),
        })
    }
}

fn unix_ms(d: std::time::Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// SHA-256 of `der` as `AB:CD:…`.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn alt_names(cert: &Certificate) -> (Vec<String>, Vec<IpAddr>) {
    let mut dns = Vec::new();
    let mut ips = Vec::new();
    let exts = cert
        .tbs_certificate
        .extensions
        .as_deref()
        .unwrap_or_default();
    for ext in exts.iter() {
        if ext.extn_id.to_string() != OID_SUBJECT_ALT_NAME {
            continue;
        }
        let Ok(san) = SubjectAltName::from_der(ext.extn_value.as_bytes()) else {
            continue;
        };
        for name in san.0 {
            match name {
                GeneralName::DnsName(d) => dns.push(d.to_string()),
                GeneralName::IpAddress(o) => {
                    let bytes = o.as_bytes();
                    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
                        ips.push(IpAddr::from(v4));
                    } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
                        ips.push(IpAddr::from(v6));
                    }
                }
                _ => {}
            }
        }
    }
    (dns, ips)
}

fn common_name(cert: &Certificate) -> Option<String> {
    for rdn in cert.tbs_certificate.subject.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid.to_string() != OID_COMMON_NAME {
                continue;
            }
            let v = &atv.value;
            if let Ok(s) = v.decode_as::<Utf8StringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
            if let Ok(s) = v.decode_as::<PrintableStringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
            if let Ok(s) = v.decode_as::<Ia5StringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
        }
    }
    None
}

/// Case-insensitive, with a leading `*.` matching exactly one label.
fn name_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim_end_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match pattern.strip_prefix("*.") {
        Some(rest) => host
            .split_once('.')
            .is_some_and(|(first, tail)| !first.is_empty() && tail == rest),
        None => pattern == host,
    }
}

/// Whether the system's certificate authorities vouch for the chain. A name
/// mismatch still counts as trusted: the prompt shows the name separately.
/// Blocking (it may ask the OS): run it off the async runtime.
pub fn system_trust(
    leaf: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> bool {
    matches!(
        verify_system(leaf, intermediates, host, extra_roots),
        Ok(())
            | Err(TlsError::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }
            ))
    )
}

/// Automatic authorization requires SAN identity and successful platform validation.
/// Unlike [`system_trust`], name errors are never treated as authorization.
pub fn system_trust_for_host(
    leaf: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> bool {
    let Ok(cert) = Certificate::from_der(leaf.as_ref()) else {
        return false;
    };
    let (dns, ips) = alt_names(&cert);
    let matches = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) => ips.contains(&ip),
        Err(_) => dns.iter().any(|d| name_matches(d, host)),
    };
    matches && verify_system(leaf, intermediates, host, extra_roots).is_ok()
}

fn verify_system(
    leaf: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> Result<(), TlsError> {
    use tokio_rustls::rustls::client::danger::ServerCertVerifier;
    let provider = Arc::new(ring::default_provider());
    let verifier = if extra_roots.is_empty() {
        rustls_platform_verifier::Verifier::new(provider)
    } else {
        rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots, provider)
    }?;
    verifier
        .verify_server_cert(
            leaf,
            intermediates,
            &server_name(host),
            &[],
            UnixTime::now(),
        )
        .map(|_| ())
}

/// The name rustls checks and sends: the host itself, or a placeholder when
/// it isn't a valid DNS name or IP address.
pub fn server_name(host: &str) -> ServerName<'static> {
    let host = host.trim().trim_end_matches('.').trim_matches(['[', ']']);
    ServerName::try_from(host.to_owned())
        .unwrap_or_else(|_| ServerName::try_from("halo.invalid").expect("valid name"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};

    fn self_signed(sans: Vec<SanType>, cn: &str) -> Vec<u8> {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, cn);
        params.subject_alt_names = sans;
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().der().to_vec()
    }

    #[test]
    fn fingerprint_uses_uppercase_colon_separated_bytes() {
        assert_eq!(
            fingerprint(b"abc"),
            "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23:B0:03:61:A3:96:17:7A:9C:B4:10:FF:61:F2:00:15:AD"
        );
    }

    #[test]
    fn reads_names_validity_and_fingerprint() {
        let der = self_signed(
            vec![SanType::DnsName("pc01.home.arpa".try_into().unwrap())],
            "PC01",
        );
        let info = CertInfo::parse(&der, "PC01.home.arpa").unwrap();
        assert_eq!(info.sha256, fingerprint(&der));
        assert_eq!(info.subject, "CN=PC01");
        assert_eq!(info.issuer, "CN=PC01");
        assert!(info.not_before_ms < info.not_after_ms);
        assert!(info.name_matches);
        assert!(!info.trusted_by_system);
        assert!(!info.public_key.is_empty());
        assert!(!CertInfo::parse(&der, "10.0.0.5").unwrap().name_matches);
    }

    #[test]
    fn matches_ip_addresses_and_falls_back_to_the_common_name() {
        let ip = self_signed(
            vec![
                SanType::IpAddress("10.0.0.5".parse().unwrap()),
                SanType::IpAddress("2001:db8::1".parse().unwrap()),
            ],
            "PC01",
        );
        assert!(CertInfo::parse(&ip, "10.0.0.5").unwrap().name_matches);
        assert!(CertInfo::parse(&ip, "[2001:db8::1]").unwrap().name_matches);
        assert!(!CertInfo::parse(&ip, "pc01").unwrap().name_matches);
        // Windows' own certificate: no alternative names, CN = computer name.
        let windows = self_signed(Vec::new(), "PC01");
        assert!(CertInfo::parse(&windows, "pc01").unwrap().name_matches);
        assert!(
            !CertInfo::parse(&windows, "192.168.1.20")
                .unwrap()
                .name_matches
        );
    }

    #[test]
    fn ignores_malformed_ip_lengths_without_losing_valid_names() {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        // Two IP SANs, a three-byte address followed by 10.0.0.5.
        params
            .custom_extensions
            .push(rcgen::CustomExtension::from_oid_content(
                &[2, 5, 29, 17],
                vec![0x30, 11, 0x87, 3, 1, 2, 3, 0x87, 4, 10, 0, 0, 5],
            ));
        let cert = params.self_signed(&KeyPair::generate().unwrap()).unwrap();
        let parsed = Certificate::from_der(cert.der()).unwrap();
        assert_eq!(alt_names(&parsed).1, [IpAddr::from([10, 0, 0, 5])]);
    }

    #[test]
    fn wildcards_match_one_label() {
        assert!(name_matches("*.example.com", "pc01.example.com"));
        assert!(!name_matches("*.example.com", "a.b.example.com"));
        assert!(!name_matches("*.example.com", "example.com"));
        assert!(name_matches("PC01.", "pc01"));
    }

    #[test]
    fn garbage_is_a_protocol_error() {
        assert!(matches!(
            CertInfo::parse(b"not a certificate", "pc01"),
            Err(Error::Protocol(_))
        ));
    }

    #[test]
    fn system_trust_follows_the_roots_not_the_name() {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Halo Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf_params = CertificateParams::new(vec!["pc01.test".to_owned()]).unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let leaf = CertificateDer::from(leaf.der().to_vec());
        let root = CertificateDer::from(ca.der().to_vec());

        assert!(system_trust(&leaf, &[], "pc01.test", vec![root.clone()]));
        assert!(
            system_trust(&leaf, &[], "other.test", vec![root]),
            "a name mismatch is shown separately"
        );
        let own = CertificateDer::from(self_signed(Vec::new(), "PC01"));
        assert!(!system_trust(&own, &[], "pc01", Vec::new()));
    }
    #[test]
    fn automatic_authorization_requires_san_and_platform_trust() {
        use rcgen::{CustomExtension, ExtendedKeyUsagePurpose};
        let ca_key = KeyPair::generate().unwrap();
        let mut cp = CertificateParams::new(Vec::<String>::new()).unwrap();
        cp.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = cp.self_signed(&ca_key).unwrap();
        let host = "pc01.example.com";
        for case in [
            "email-only",
            "no-san",
            "dns-mismatch",
            "dns-match",
            "malformed-san",
        ] {
            let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
            p.distinguished_name.push(DnType::CommonName, host);
            p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            p.subject_alt_names = match case {
                "email-only" => vec![SanType::Rfc822Name(
                    "user@elsewhere.test".try_into().unwrap(),
                )],
                "dns-mismatch" => vec![SanType::DnsName("elsewhere.test".try_into().unwrap())],
                "dns-match" => vec![SanType::DnsName(host.try_into().unwrap())],
                _ => vec![],
            };
            if case == "malformed-san" {
                p.custom_extensions.push(CustomExtension::from_oid_content(
                    &[2, 5, 29, 17],
                    vec![0x30, 0x01, 0xff],
                ));
            }
            let key = KeyPair::generate().unwrap();
            let leaf = p.clone().signed_by(&key, &ca, &ca_key).unwrap();
            let roots = vec![ca.der().clone()];
            assert_eq!(
                system_trust_for_host(leaf.der(), &[], host, roots.clone()),
                case == "dns-match",
                "{case}"
            );
            assert!(
                !system_trust_for_host(leaf.der(), &[], host, vec![]),
                "untrusted root: {case}"
            );
            if case == "malformed-san" {
                assert!(!system_trust(leaf.der(), &[], host, roots.clone()));
            }
            if case == "no-san" || case == "email-only" {
                assert!(
                    CertInfo::parse(leaf.der(), host).unwrap().name_matches,
                    "legacy display: {case}"
                );
            }
            if case == "dns-match" {
                // CA-authorized renewal remains valid even when the old manual fingerprint differs.
                let renewed_key = KeyPair::generate().unwrap();
                let renewed = p.signed_by(&renewed_key, &ca, &ca_key).unwrap();
                assert_ne!(fingerprint(leaf.der()), fingerprint(renewed.der()));
                assert!(system_trust_for_host(
                    renewed.der(),
                    &[],
                    host,
                    roots.clone()
                ));
                assert!(system_trust_for_host(
                    leaf.der(),
                    &[],
                    "PC01.example.com.",
                    roots
                ));
            }
        }
    }
}
