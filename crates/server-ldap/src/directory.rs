//! Connections, the service-connection pool, and user / group lookups.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;

use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, LdapError, Scope, SearchEntry, SearchOptions};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::client::WebPkiServerVerifier;
use tokio_rustls::rustls::crypto::ring::default_provider;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
};

use crate::settings::{parse_ca, LdapSettings, Preset, SettingsError};
use crate::text::{
    directory_id_filter, directory_id_from, dn_eq, escape_filter_value, normalize_dn,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const OP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_IDLE: usize = 4;
/// Ids per lookup query (R4).
const ID_BATCH: usize = 50;

enum SearchLimit {
    Complete(usize),
    Suggestions(usize),
}

/// A directory account as Halo sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUser {
    pub dn: String,
    pub username: String,
    pub directory_id: String,
    /// Matches `disabled_filter`.
    pub disabled: bool,
    /// Group DNs (`membership_filter` under the group base), as returned.
    pub groups: Vec<String>,
}

impl DirectoryUser {
    /// Whether the user is in the group with this DN (case and spacing insensitive).
    pub fn in_group(&self, dn: &str) -> bool {
        self.groups.iter().any(|g| dn_eq(g, dn))
    }
}

/// A group found by a name search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryGroup {
    pub dn: String,
    pub name: String,
}

/// Why a directory call failed.
#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    /// Connect, TLS or timeout on every URL.
    #[error("can't reach the directory: {0}")]
    Unreachable(String),
    #[error("directory TLS error: {0}")]
    Tls(String),
    #[error("the service account's bind was refused")]
    ServiceBind,
    /// Search errors and unexpected results.
    #[error("directory error: {0}")]
    Protocol(String),
    #[error("plain LDAP needs allow_unencrypted")]
    Unencrypted,
}

/// What a user's own bind found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindOutcome {
    Ok(DirectoryUser),
    /// Unknown user, no or several matches, empty or wrong password, or a
    /// disabled account's refused bind.
    WrongCredentials,
}

struct Inner {
    settings: LdapSettings,
    tls: Arc<ClientConfig>,
    /// Where the recording verifier leaves the peer certificate, if recording.
    record: Option<PeerCert>,
    idle: Mutex<Vec<Ldap>>,
    /// Bounds concurrent service connections (idle and in use) to `MAX_IDLE`.
    permits: Semaphore,
}

/// A directory client: settings, a TLS config, and up to four pooled service
/// connections. Cheap to clone.
#[derive(Clone)]
pub struct Directory {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Directory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Directory")
            .field("settings", &self.inner.settings)
            .finish_non_exhaustive()
    }
}

/// Where a recording verifier leaves the server's end-entity certificate (DER).
pub(crate) type PeerCert = Arc<Mutex<Option<Vec<u8>>>>;

/// Delegates every decision to the real WebPki verifier and, once it accepts a
/// chain, keeps the end-entity certificate. Verification is exactly as strict.
#[derive(Debug)]
struct RecordingVerifier {
    inner: Arc<WebPkiServerVerifier>,
    seen: PeerCert,
}

impl ServerCertVerifier for RecordingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let ok = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(end_entity.as_ref().to_vec());
        Ok(ok)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn build_tls(
    s: &LdapSettings,
    record: Option<PeerCert>,
) -> Result<Arc<ClientConfig>, SettingsError> {
    let mut roots = RootCertStore::empty();
    let ca = match &s.custom_ca_pem {
        Some(p) if !p.trim().is_empty() => Some(parse_ca(p)?),
        _ => None,
    };
    if !(s.custom_ca_only && ca.is_some()) {
        let native = rustls_native_certs::load_native_certs();
        for e in &native.errors {
            tracing::warn!("loading a system root certificate failed: {e}");
        }
        let (added, ignored) = roots.add_parsable_certificates(native.certs);
        tracing::debug!(added, ignored, "system roots loaded");
    }
    for c in ca.into_iter().flatten() {
        roots
            .add(c)
            .map_err(|e| SettingsError::BadCa(e.to_string()))?;
    }
    let provider = Arc::new(default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| SettingsError::BadCa(e.to_string()))?;
    let cfg = match record {
        None => builder.with_root_certificates(roots).with_no_client_auth(),
        Some(seen) => {
            let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .map_err(|e| SettingsError::BadCa(e.to_string()))?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(RecordingVerifier { inner, seen }))
                .with_no_client_auth()
        }
    };
    Ok(Arc::new(cfg))
}

fn first_rdn_value(dn: &str) -> String {
    let first = dn.split(',').next().unwrap_or(dn);
    first
        .split_once('=')
        .map_or(first, |(_, v)| v)
        .trim()
        .to_string()
}

/// The first value of an attribute (name compared case-insensitively), as bytes;
/// binary attributes first.
fn raw_attr(e: &SearchEntry, name: &str) -> Option<Vec<u8>> {
    if let Some(v) = e
        .bin_attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.first())
    {
        return Some(v.clone());
    }
    e.attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.first())
        .map(|s| s.as_bytes().to_vec())
}

/// Transport-level failures: retryable, reported as unreachable.
fn is_transport(e: &LdapError) -> bool {
    matches!(
        e,
        LdapError::Io { .. }
            | LdapError::OpSend { .. }
            | LdapError::ResultRecv { .. }
            | LdapError::Timeout { .. }
            | LdapError::EndOfStream
    )
}

fn io_is_tls(e: &LdapError) -> bool {
    if let LdapError::Io { source } = e {
        let mut cur: Option<&(dyn std::error::Error + 'static)> = source.get_ref().map(|x| x as _);
        while let Some(err) = cur {
            if err.is::<tokio_rustls::rustls::Error>() {
                return true;
            }
            cur = err.source();
        }
    }
    false
}

fn op_error(e: LdapError) -> DirectoryError {
    if is_transport(&e) {
        DirectoryError::Unreachable(e.to_string())
    } else {
        DirectoryError::Protocol(e.to_string())
    }
}

impl Directory {
    /// Builds the TLS config (system roots plus the custom CA, or the CA alone)
    /// after checking the settings are complete.
    pub fn new(settings: LdapSettings) -> Result<Directory, SettingsError> {
        Self::build(settings, None)
    }

    /// Like `new`, and the TLS handshake leaves the server certificate in `record`.
    pub(crate) fn build(
        settings: LdapSettings,
        record: Option<PeerCert>,
    ) -> Result<Directory, SettingsError> {
        settings.check(true)?;
        let tls = build_tls(&settings, record.clone())?;
        Ok(Directory {
            inner: Arc::new(Inner {
                settings,
                tls,
                record,
                idle: Mutex::new(Vec::new()),
                permits: Semaphore::new(MAX_IDLE),
            }),
        })
    }

    pub fn settings(&self) -> &LdapSettings {
        &self.inner.settings
    }

    // ---- connections -------------------------------------------------------

    async fn connect_url(&self, url: &str) -> Result<Ldap, DirectoryError> {
        // A certificate from an earlier, failed attempt must not outlive it.
        if let Some(seen) = &self.inner.record {
            seen.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
        let s = &self.inner.settings;
        let ldaps = url.starts_with("ldaps://");
        let starttls = !ldaps && !s.allow_unencrypted;
        let conn_settings = LdapConnSettings::new()
            .set_config(self.inner.tls.clone())
            .set_starttls(starttls)
            .set_conn_timeout(CONNECT_TIMEOUT);
        // The timeout bounds TCP connect; this one also bounds the TLS / StartTLS exchange.
        let opened = tokio::time::timeout(
            CONNECT_TIMEOUT + OP_TIMEOUT,
            LdapConnAsync::with_settings(conn_settings, url),
        )
        .await
        .map_err(|_| DirectoryError::Unreachable(format!("{url}: timed out")))?;
        match opened {
            Ok((conn, ldap)) => {
                ldap3::drive!(conn);
                Ok(ldap)
            }
            Err(e) if io_is_tls(&e) => Err(DirectoryError::Tls(format!("{url}: {e}"))),
            Err(LdapError::Rustls { source }) => {
                Err(DirectoryError::Tls(format!("{url}: {source}")))
            }
            Err(e @ LdapError::DNSName { .. }) => Err(DirectoryError::Tls(format!("{url}: {e}"))),
            // The server answered the StartTLS request with a refusal.
            // Not failed over (see `connect`): this is a configuration error, not an outage,
            // and silently using the next URL could hide a server that cannot do TLS.
            Err(LdapError::LdapResult { .. }) if starttls => Err(DirectoryError::Unencrypted),
            Err(e) => Err(DirectoryError::Unreachable(format!("{url}: {e}"))),
        }
    }

    /// Opens a connection, trying each URL in turn while connect / TLS errors last.
    pub(crate) async fn connect(&self) -> Result<Ldap, DirectoryError> {
        let mut last = DirectoryError::Unreachable("no directory URL".to_string());
        for url in &self.inner.settings.urls {
            match self.connect_url(url).await {
                Ok(l) => return Ok(l),
                Err(e @ (DirectoryError::Unreachable(_) | DirectoryError::Tls(_))) => {
                    tracing::warn!("directory URL {url} failed: {e}");
                    last = e;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    /// A bound service connection and whether it came from the pool.
    async fn checkout(&self) -> Result<(Ldap, bool), DirectoryError> {
        loop {
            let pooled = self.inner.idle.lock().expect("pool lock").pop();
            match pooled {
                Some(mut l) => {
                    if l.is_closed() {
                        continue;
                    }
                    return Ok((l, true));
                }
                None => break,
            }
        }
        let mut ldap = self.connect().await?;
        self.bind_service(&mut ldap).await?;
        Ok((ldap, false))
    }

    /// Binds a fresh connection as the service account.
    pub(crate) async fn bind_service(&self, ldap: &mut Ldap) -> Result<(), DirectoryError> {
        let s = &self.inner.settings;
        // An empty password would be an anonymous bind, which "succeeds".
        if s.bind_password.is_empty() {
            return Err(DirectoryError::ServiceBind);
        }
        let res = ldap
            .with_timeout(OP_TIMEOUT)
            .simple_bind(&s.bind_dn, &s.bind_password)
            .await
            .map_err(op_error)?;
        match res.rc {
            0 => Ok(()),
            49 => Err(DirectoryError::ServiceBind),
            rc => Err(DirectoryError::Protocol(format!(
                "service bind failed with result {rc}"
            ))),
        }
    }

    /// A one-entry read of `base` (base scope), for "is it readable".
    pub(crate) async fn read_base(&self, base: &str) -> Result<(), DirectoryError> {
        let entries = self
            .search_raw(
                base,
                Scope::Base,
                "(objectClass=*)",
                &["1.1"],
                SearchLimit::Complete(1),
            )
            .await?;
        if entries.is_empty() {
            return Err(DirectoryError::Protocol(
                "the user base search returned no visible entry".to_string(),
            ));
        }
        Ok(())
    }

    fn checkin(&self, ldap: Ldap) {
        let mut idle = self.inner.idle.lock().expect("pool lock");
        if idle.len() < MAX_IDLE {
            idle.push(ldap);
        }
    }

    /// One search on a pooled service connection. The connection goes back to
    /// the pool on success and is dropped on any error; a stale pooled
    /// connection is retried once on a fresh one.
    async fn search_raw(
        &self,
        base: &str,
        scope: Scope,
        filter: &str,
        attrs: &[&str],
        limit: SearchLimit,
    ) -> Result<Vec<SearchEntry>, DirectoryError> {
        let size = match limit {
            SearchLimit::Complete(n) | SearchLimit::Suggestions(n) => n,
        };
        // At most four service connections at once; the permit lives until the search is done.
        let _permit = self
            .inner
            .permits
            .acquire()
            .await
            .map_err(|_| DirectoryError::Protocol("connection pool closed".to_string()))?;
        for attempt in 0..2 {
            let (mut ldap, pooled) = self.checkout().await?;
            let r = ldap
                .with_search_options(
                    SearchOptions::new().sizelimit(size.try_into().unwrap_or(i32::MAX)),
                )
                .with_timeout(OP_TIMEOUT)
                .search(base, scope, filter, attrs.to_vec())
                .await;
            match r {
                Ok(ldap3::SearchResult(entries, res)) => {
                    match res.rc {
                        0 => {}
                        // A server can cap a two-entry uniqueness check at one.
                        // Only suggestions can use a truncated result.
                        4 if matches!(limit, SearchLimit::Suggestions(_)) => {}
                        4 => {
                            return Err(DirectoryError::Protocol(
                                "the directory's size limit was reached; the answer would be \
                                 incomplete (raise the server's search limit or narrow the bases)"
                                    .to_string(),
                            ))
                        }
                        10 => {
                            return Err(DirectoryError::Protocol(format!(
                                "the directory answered with a referral ({}); point the bases \
                                 and URLs at the server that holds the data",
                                res.text
                            )))
                        }
                        rc => {
                            return Err(DirectoryError::Protocol(format!(
                                "search failed with result {rc}: {}",
                                res.text
                            )))
                        }
                    }
                    self.checkin(ldap);
                    // Search references and intermediate responses are not entries
                    // (`SearchEntry::construct` panics on them); skip them.
                    return Ok(entries
                        .into_iter()
                        .filter(|e| !e.is_ref() && !e.is_intermediate())
                        .map(SearchEntry::construct)
                        .collect());
                }
                Err(e) if pooled && attempt == 0 && is_transport(&e) => continue,
                Err(e) => return Err(op_error(e)),
            }
        }
        Err(DirectoryError::Unreachable("connection lost".to_string()))
    }

    // ---- lookups -----------------------------------------------------------

    fn user_attrs(&self) -> Vec<&str> {
        let s = &self.inner.settings;
        vec![s.username_attr.as_str(), s.id_attr.as_str()]
    }

    async fn search_user_entries(
        &self,
        base: &str,
        scope: Scope,
        extra: &str,
        limit: SearchLimit,
    ) -> Result<Vec<SearchEntry>, DirectoryError> {
        let s = &self.inner.settings;
        let filter = if extra.is_empty() {
            s.user_filter.clone()
        } else {
            format!("(&{}{extra})", s.user_filter)
        };
        self.search_raw(base, scope, &filter, &self.user_attrs(), limit)
            .await
    }

    /// Turns entries into users: ids, the disabled flag (one extra query per
    /// batch) and, optionally, groups (one query per user).
    async fn hydrate(
        &self,
        entries: Vec<SearchEntry>,
        with_groups: bool,
    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
        let s = &self.inner.settings;
        let mut users: Vec<DirectoryUser> = Vec::with_capacity(entries.len());
        for e in entries {
            let (Some(id), Some(name)) = (raw_attr(&e, &s.id_attr), raw_attr(&e, &s.username_attr))
            else {
                tracing::warn!(
                    "directory entry {} lacks the id or username attribute",
                    e.dn
                );
                continue;
            };
            users.push(DirectoryUser {
                dn: e.dn,
                username: String::from_utf8_lossy(&name).into_owned(),
                directory_id: directory_id_from(&s.id_attr, &id),
                disabled: false,
                groups: Vec::new(),
            });
        }
        if !s.disabled_filter.is_empty() {
            for chunk in users.chunks_mut(ID_BATCH) {
                let ids: String = chunk
                    .iter()
                    .map(|u| directory_id_filter(&s.id_attr, &u.directory_id))
                    .collect();
                let filter = format!("(&(|{ids}){})", s.disabled_filter);
                let hit = self
                    .search_raw(
                        &s.user_base,
                        Scope::Subtree,
                        &filter,
                        &["1.1"],
                        SearchLimit::Complete(0),
                    )
                    .await?;
                let dns: HashSet<String> = hit.iter().map(|e| normalize_dn(&e.dn)).collect();
                for u in chunk {
                    u.disabled = dns.contains(&normalize_dn(&u.dn));
                }
            }
        }
        if with_groups {
            for u in &mut users {
                u.groups = self.groups_of(&u.dn).await?;
            }
        }
        Ok(users)
    }

    async fn groups_of(&self, user_dn: &str) -> Result<Vec<String>, DirectoryError> {
        let s = &self.inner.settings;
        let filter = s
            .membership_filter
            .replace("{user_dn}", &escape_filter_value(user_dn));
        let found = self
            .search_raw(
                s.effective_group_base(),
                Scope::Subtree,
                &filter,
                &["1.1"],
                SearchLimit::Complete(0),
            )
            .await?;
        Ok(found.into_iter().map(|e| e.dn).collect())
    }

    /// Search-then-bind (spec §3.2 step 2). An empty password is
    /// `WrongCredentials` with no network call. Otherwise: search by username
    /// (size limit 2), bind as the found DN on a fresh connection, then re-read
    /// the user's attributes and groups with the service connection.
    pub async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<BindOutcome, DirectoryError> {
        if password.is_empty() || username.is_empty() {
            return Ok(BindOutcome::WrongCredentials);
        }
        let s = &self.inner.settings;
        let extra = format!("({}={})", s.username_attr, escape_filter_value(username));
        let found = self
            .search_user_entries(
                &s.user_base,
                Scope::Subtree,
                &extra,
                SearchLimit::Complete(2),
            )
            .await?;
        // Zero or several matches are not a sign-in.
        let Some(dn) = (found.len() == 1).then(|| found[0].dn.clone()) else {
            return Ok(BindOutcome::WrongCredentials);
        };

        // The user's own bind, on a fresh connection that is dropped afterwards.
        let mut ldap = self.connect().await?;
        let res = ldap
            .with_timeout(OP_TIMEOUT)
            .simple_bind(&dn, password)
            .await
            .map_err(op_error)?;
        let _ = ldap.unbind().await;
        match res.rc {
            0 => {}
            // Busy / unavailable: the directory is the problem, not the credentials.
            51 | 52 => {
                return Err(DirectoryError::Unreachable(format!(
                    "directory busy or unavailable (result {})",
                    res.rc
                )))
            }
            // 49, 50, 53, 19, ...: the directory refused this user's bind.
            _ => return Ok(BindOutcome::WrongCredentials),
        }

        let entries = self
            .search_user_entries(&dn, Scope::Base, "", SearchLimit::Complete(0))
            .await?;
        let mut users = self.hydrate(entries, true).await?;
        match users.pop() {
            Some(u) if users.is_empty() => Ok(BindOutcome::Ok(u)),
            _ => Ok(BindOutcome::WrongCredentials),
        }
    }

    /// The user with this username, with groups, or `None` (also for several matches).
    pub async fn find_by_username(
        &self,
        username: &str,
    ) -> Result<Option<DirectoryUser>, DirectoryError> {
        let s = &self.inner.settings;
        let extra = format!("({}={})", s.username_attr, escape_filter_value(username));
        let entries = self
            .search_user_entries(
                &s.user_base,
                Scope::Subtree,
                &extra,
                SearchLimit::Complete(2),
            )
            .await?;
        if entries.len() != 1 {
            return Ok(None);
        }
        Ok(self.hydrate(entries, true).await?.pop())
    }

    /// Looks users up by directory id, at most 50 ids per query (R4). The map,
    /// keyed by directory id, holds the ones found.
    pub async fn find_by_ids(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, DirectoryUser>, DirectoryError> {
        let s = &self.inner.settings;
        let mut out = HashMap::new();
        for chunk in ids.chunks(ID_BATCH) {
            let or: String = chunk
                .iter()
                .map(|id| directory_id_filter(&s.id_attr, id))
                .collect();
            let extra = format!("(|{or})");
            let entries = self
                .search_user_entries(
                    &s.user_base,
                    Scope::Subtree,
                    &extra,
                    SearchLimit::Complete(0),
                )
                .await?;
            for u in self.hydrate(entries, true).await? {
                out.insert(u.directory_id.clone(), u);
            }
        }
        Ok(out)
    }

    /// Users whose username starts with `prefix` (for "Add directory user").
    /// `groups` is left empty.
    pub async fn search_users(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let s = &self.inner.settings;
        let extra = format!("({}={}*)", s.username_attr, escape_filter_value(prefix));
        let entries = self
            .search_user_entries(
                &s.user_base,
                Scope::Subtree,
                &extra,
                SearchLimit::Suggestions(limit),
            )
            .await?;
        let mut users = self.hydrate(entries, false).await?;
        users.truncate(limit);
        Ok(users)
    }

    /// Groups whose name attribute starts with `prefix`, under the group base.
    pub async fn search_groups(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<DirectoryGroup>, DirectoryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let s = &self.inner.settings;
        let class = match s.preset {
            Preset::ActiveDirectory => "(objectClass=group)",
            Preset::Generic => "(|(objectClass=groupOfNames)(objectClass=groupOfUniqueNames))",
        };
        let filter = format!(
            "(&{class}({}={}*))",
            s.group_name_attr,
            escape_filter_value(prefix)
        );
        let entries = self
            .search_raw(
                s.effective_group_base(),
                Scope::Subtree,
                &filter,
                &[s.group_name_attr.as_str()],
                SearchLimit::Suggestions(limit),
            )
            .await?;
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|e| {
                let name = raw_attr(&e, &s.group_name_attr)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_else(|| first_rdn_value(&e.dn));
                DirectoryGroup { dn: e.dn, name }
            })
            .collect())
    }
}
