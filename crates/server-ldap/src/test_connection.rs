//! "Test connection" for the admin page (spec §6.3): runs the sign-in path's
//! steps against settings that are not saved, and reports each one.
//!
//! The server certificate comes from the one TLS handshake the test makes: the
//! client config wraps the normal WebPki verifier in one that records the
//! end-entity certificate once the real verifier has accepted the chain, so
//! verification is exactly as strict as in `Directory`. It works for LDAPS and
//! StartTLS alike; plain LDAP has no certificate.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use crate::directory::{Directory, DirectoryError, DirectoryUser, PeerCert};
use crate::settings::LdapSettings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepStatus {
    Ok,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestStep {
    pub name: &'static str,
    pub status: StepStatus,
    pub millis: u64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    /// "Connect and TLS", "Service bind", "User base readable", "Test user", "Group search".
    pub steps: Vec<TestStep>,
    /// From the TLS handshake (LDAPS or after StartTLS).
    pub certificate: Option<CertSummary>,
    pub test_user: Option<TestUserResult>,
}

impl TestReport {
    /// No step failed (skipped steps don't count against it).
    pub fn passed(&self) -> bool {
        !self.steps.iter().any(|s| s.status == StepStatus::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertSummary {
    pub subject: String,
    pub issuer: String,
    /// RFC 3339, UTC.
    pub not_after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestUserResult {
    pub user: DirectoryUser,
    /// Not disabled and in the required group (if one is set).
    pub allowed: bool,
    /// In the admin group (if one is set).
    pub admin: bool,
}

fn cert_summary(der: &[u8]) -> Option<CertSummary> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    let t = cert.validity().not_after.to_datetime();
    Some(CertSummary {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        not_after: format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        ),
    })
}

/// Server-supplied text is shown to an admin: keep it short.
fn clip(s: &str) -> String {
    const MAX: usize = 200;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        let head: String = s.chars().take(MAX).collect();
        format!("{head}...")
    }
}

fn describe(e: &DirectoryError) -> String {
    match e {
        DirectoryError::ServiceBind => {
            "The directory refused the service account's bind (check the bind DN and password)"
                .to_string()
        }
        other => clip(&other.to_string()),
    }
}

struct Run {
    steps: Vec<TestStep>,
    failed: bool,
}

impl Run {
    fn push(&mut self, name: &'static str, start: Instant, ok: bool, detail: String) {
        if !ok {
            self.failed = true;
        }
        self.steps.push(TestStep {
            name,
            status: if ok {
                StepStatus::Ok
            } else {
                StepStatus::Failed
            },
            millis: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
            detail,
        });
    }

    fn skip(&mut self, name: &'static str, detail: &str) {
        self.steps.push(TestStep {
            name,
            status: StepStatus::Skipped,
            millis: 0,
            detail: detail.to_string(),
        });
    }

    /// Skips the rest after a failure; true when a step may run.
    fn ready(&mut self, name: &'static str) -> bool {
        if self.failed {
            self.skip(name, "Skipped because an earlier step failed");
            false
        } else {
            true
        }
    }
}

/// Runs the five steps against `settings` (nothing is saved or changed). A
/// failed step makes the later ones that depend on it `Skipped`.
pub async fn test_connection(settings: &LdapSettings, test_username: Option<&str>) -> TestReport {
    let mut run = Run {
        steps: Vec::new(),
        failed: false,
    };
    let mut certificate = None;
    let mut test_user = None;
    let seen: PeerCert = Arc::new(Mutex::new(None));

    // 1. Connect and TLS.
    let t = Instant::now();
    let dir = match Directory::build(settings.clone(), Some(seen.clone())) {
        Ok(d) => Some(d),
        Err(e) => {
            run.push(
                "Connect and TLS",
                t,
                false,
                format!("Settings are not usable: {e}"),
            );
            None
        }
    };
    let mut conn = None;
    if let Some(d) = &dir {
        match d.connect().await {
            Ok(l) => {
                let der = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
                certificate = der.as_deref().and_then(cert_summary);
                let detail = match (&certificate, der.is_some()) {
                    (Some(c), _) => format!("Connected over TLS; certificate for {}", c.subject),
                    (None, true) => {
                        "Connected over TLS; the certificate could not be read".to_string()
                    }
                    (None, false) => {
                        "Connected without TLS (plain LDAP is allowed in these settings)"
                            .to_string()
                    }
                };
                run.push("Connect and TLS", t, true, detail);
                conn = Some(l);
            }
            Err(e) => run.push("Connect and TLS", t, false, describe(&e)),
        }
    }

    // 2. Service bind.
    if run.ready("Service bind") {
        let t = Instant::now();
        let (Some(d), Some(l)) = (&dir, conn.as_mut()) else {
            unreachable!("step 1 passed")
        };
        match d.bind_service(l).await {
            Ok(()) => run.push(
                "Service bind",
                t,
                true,
                "Bound as the service account".to_string(),
            ),
            Err(e) => run.push("Service bind", t, false, describe(&e)),
        }
    }
    if let Some(mut l) = conn.take() {
        let _ = l.unbind().await;
    }

    // 3. User base readable.
    if run.ready("User base readable") {
        let t = Instant::now();
        let d = dir.as_ref().expect("step 1 passed");
        match d.read_base(&settings.user_base).await {
            Ok(()) => run.push(
                "User base readable",
                t,
                true,
                "The user base can be read".to_string(),
            ),
            Err(e) => run.push("User base readable", t, false, describe(&e)),
        }
    }

    // 4. Test user.
    match test_username.map(str::trim).filter(|u| !u.is_empty()) {
        None => run.skip("Test user", "No test user given"),
        Some(name) => {
            if run.ready("Test user") {
                let t = Instant::now();
                let d = dir.as_ref().expect("step 1 passed");
                match d.find_by_username(name).await {
                    Ok(Some(user)) => {
                        let in_group =
                            |g: &Option<String>| g.as_deref().is_some_and(|g| user.in_group(g));
                        let allowed = !user.disabled
                            && settings
                                .required_group
                                .as_ref()
                                .is_none_or(|g| user.in_group(g));
                        let admin = in_group(&settings.admin_group);
                        let detail = format!(
                            "Found {}; id {}; {}; {} group(s); {}; {}",
                            user.dn,
                            user.directory_id,
                            if user.disabled { "disabled" } else { "enabled" },
                            user.groups.len(),
                            if allowed {
                                "would be allowed"
                            } else {
                                "would not be allowed"
                            },
                            if admin { "would be admin" } else { "not admin" },
                        );
                        test_user = Some(TestUserResult {
                            user,
                            allowed,
                            admin,
                        });
                        run.push("Test user", t, true, detail);
                    }
                    Ok(None) => run.push(
                        "Test user",
                        t,
                        false,
                        format!("User \"{name}\" not found (or the name matches several accounts)"),
                    ),
                    Err(e) => run.push("Test user", t, false, describe(&e)),
                }
            }
        }
    }

    // 5. Group search. Depends on the connection and bind only.
    if !run
        .steps
        .iter()
        .take(2)
        .any(|s| s.status == StepStatus::Failed)
    {
        let t = Instant::now();
        let d = dir.as_ref().expect("step 1 passed");
        match d.search_groups("", 5).await {
            Ok(g) if g.is_empty() => run.push(
                "Group search",
                t,
                false,
                "No groups found under the group base".to_string(),
            ),
            Ok(g) => run.push(
                "Group search",
                t,
                true,
                format!("Found {} group(s)", g.len()),
            ),
            Err(e) => run.push("Group search", t, false, describe(&e)),
        }
    } else {
        run.skip("Group search", "Skipped because an earlier step failed");
    }

    TestReport {
        steps: run.steps,
        certificate,
        test_user,
    }
}
