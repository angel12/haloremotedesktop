//! NTLM over HTTP (`WWW-Authenticate: NTLM` or `Negotiate`), with sspi's
//! client: negotiate, then answer the server's challenge.

use ironrdp_connector::sspi::{
    self, AuthIdentity, BufferType, ClientRequestFlags, CredentialUse, DataRepresentation, Ntlm,
    SecurityBuffer, SecurityStatus, Sspi, SspiImpl, Username,
};

use crate::{FeedCredential, FeedError};

type Handle = <Ntlm as SspiImpl>::CredentialsHandle;

pub(crate) struct NtlmClient {
    ntlm: Ntlm,
    handle: Handle,
    target: String,
}

fn sspi_err(e: sspi::Error) -> FeedError {
    FeedError::Protocol(format!("NTLM: {e}"))
}

impl NtlmClient {
    pub(crate) fn new(credential: &FeedCredential, host: &str) -> Result<Self, FeedError> {
        let username = Username::parse(credential.username.trim())
            .map_err(|_| FeedError::AuthFailed(Some("The user name isn't valid.".into())))?;
        let identity = AuthIdentity {
            username,
            password: credential.password.as_str().to_owned().into(),
        };
        let mut ntlm = Ntlm::new();
        let acquired = ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Outbound)
            .with_auth_data(&identity)
            .execute(&mut ntlm)
            .map_err(sspi_err)?;
        Ok(Self {
            ntlm,
            handle: acquired.credentials_handle,
            target: format!("HTTP/{host}"),
        })
    }

    /// The next token to send: the first (Negotiate) with no `challenge`, the
    /// last (Authenticate) given the server's Challenge.
    pub(crate) fn step(&mut self, challenge: Option<Vec<u8>>) -> Result<Vec<u8>, FeedError> {
        let mut output = vec![SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let mut input = challenge.map(|c| vec![SecurityBuffer::new(c, BufferType::Token)]);
        let mut builder = self
            .ntlm
            .initialize_security_context()
            .with_credentials_handle(&mut self.handle)
            .with_context_requirements(ClientRequestFlags::ALLOCATE_MEMORY)
            .with_target_data_representation(DataRepresentation::Native)
            .with_target_name(&self.target)
            .with_output(&mut output);
        if let Some(input) = &mut input {
            builder = builder.with_input(input);
        }
        let result = self
            .ntlm
            .initialize_security_context_impl(&mut builder)
            .map_err(sspi_err)?
            .resolve_to_result()
            .map_err(sspi_err)?;
        if matches!(
            result.status,
            SecurityStatus::CompleteAndContinue | SecurityStatus::CompleteNeeded
        ) {
            self.ntlm
                .complete_auth_token(&mut output)
                .map_err(sspi_err)?;
        }
        Ok(std::mem::take(&mut output[0].buffer))
    }
}

/// NTLM and Negotiate use token68, so commas outside quoted auth parameters
/// delimit candidates. A quoted realm can itself contain commas and escapes.
fn candidates(headers: &[String]) -> impl Iterator<Item = &str> {
    headers.iter().flat_map(|header| {
        let mut quoted = false;
        let mut escaped = false;
        header
            .split(move |c| {
                if escaped {
                    escaped = false;
                } else if quoted && c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quoted = !quoted;
                }
                c == ',' && !quoted
            })
            .map(str::trim)
    })
}

/// The scheme to answer with, preferring plain NTLM.
pub(crate) fn scheme(challenges: &[String]) -> Option<&'static str> {
    let offers = |name: &str| {
        candidates(challenges).any(|c| {
            c.split_whitespace()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        })
    };
    if offers("NTLM") {
        Some("NTLM")
    } else if offers("Negotiate") {
        // IIS takes a bare NTLM token in Negotiate.
        Some("Negotiate")
    } else {
        None
    }
}

/// The server's token for `scheme`, from `WWW-Authenticate: <scheme> <base64>`.
pub(crate) fn challenge_token(challenges: &[String], scheme: &str) -> Option<Vec<u8>> {
    candidates(challenges).find_map(|c| {
        let (s, token) = c.split_once(char::is_whitespace)?;
        if !s.eq_ignore_ascii_case(scheme) {
            return None;
        }
        data_encoding::BASE64.decode(token.trim().as_bytes()).ok()
    })
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    #[test]
    fn prefers_ntlm_then_negotiate() {
        let c = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(scheme(&c(&["Negotiate", "NTLM"])), Some("NTLM"));
        assert_eq!(scheme(&c(&["Negotiate, nTlM"])), Some("NTLM"));
        assert_eq!(
            scheme(&c(&[r#"Basic realm="x\", NTLM, y", Negotiate"#])),
            Some("Negotiate")
        );
        assert_eq!(scheme(&c(&["Negotiate"])), Some("Negotiate"));
        assert_eq!(scheme(&c(&["Basic realm=\"x\""])), None);
    }

    #[test]
    fn finds_the_challenge_token() {
        let c = vec!["Negotiate".to_owned(), "NTLM TlRMTVNTUAAC".to_owned()];
        assert_eq!(challenge_token(&c, "NTLM"), Some(b"NTLMSSP\0\x02".to_vec()));
        assert_eq!(challenge_token(&c, "Negotiate"), None);
        let combined = ["Negotiate, NTLM TlRMTVNTUAAC, Basic realm=foo".to_owned()];
        assert_eq!(
            challenge_token(&combined, "NTLM"),
            Some(b"NTLMSSP\0\x02".to_vec())
        );
    }

    #[test]
    fn the_first_token_is_an_ntlm_negotiate_message() {
        let credential = FeedCredential {
            username: "CORP\\alice".into(),
            password: Zeroizing::new("pw".into()),
        };
        let mut client = NtlmClient::new(&credential, "ra.example.test").unwrap();
        let token = client.step(None).unwrap();
        assert!(token.starts_with(b"NTLMSSP\0\x01\0\0\0"));
    }
}
