//! LDAP settings (spec §6.1) and their validation.

use std::fmt;

use serde::{Deserialize, Serialize};
use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer};

/// Which defaults the settings were filled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    ActiveDirectory,
    Generic,
}

/// Who creates Halo users for directory accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provisioning {
    /// A directory user who passes the required group gets an account at first sign-in.
    Automatic,
    /// Only users an admin added.
    AdminAdded,
}

/// Why settings are not usable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("add at least one directory URL")]
    NoUrls,
    #[error("`{0}` is not a valid ldap:// or ldaps:// URL")]
    BadUrl(String),
    #[error("{0} must not be empty")]
    Empty(&'static str),
    #[error("{0} must be a parenthesised filter such as (objectClass=person)")]
    FilterNotParenthesised(&'static str),
    #[error("the membership filter must contain {{user_dn}}")]
    MissingUserDnPlaceholder,
    #[error("the custom CA is not valid PEM certificates: {0}")]
    BadCa(String),
    #[error("\"trust only this CA\" needs a custom CA")]
    CaOnlyWithoutCa,
}

/// The directory connection and mapping settings. The server stores them as JSON.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LdapSettings {
    pub enabled: bool,
    /// `ldap://` or `ldaps://`, tried in order.
    pub urls: Vec<String>,
    /// `ldap://` without StartTLS.
    pub allow_unencrypted: bool,
    pub custom_ca_pem: Option<String>,
    pub custom_ca_only: bool,
    pub bind_dn: String,
    pub bind_password: String,
    pub preset: Preset,
    pub user_base: String,
    pub user_filter: String,
    pub username_attr: String,
    pub id_attr: String,
    /// Empty = never disabled.
    pub disabled_filter: String,
    /// Empty = the user base.
    pub group_base: String,
    /// Template with `{user_dn}`.
    pub membership_filter: String,
    pub group_name_attr: String,
    /// DN.
    pub required_group: Option<String>,
    /// DN.
    pub admin_group: Option<String>,
    pub provisioning: Provisioning,
    pub require_totp: bool,
}

impl fmt::Debug for LdapSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdapSettings")
            .field("enabled", &self.enabled)
            .field("urls", &self.urls)
            .field("allow_unencrypted", &self.allow_unencrypted)
            .field("custom_ca_pem", &self.custom_ca_pem)
            .field("custom_ca_only", &self.custom_ca_only)
            .field("bind_dn", &self.bind_dn)
            .field("bind_password", &"<redacted>")
            .field("preset", &self.preset)
            .field("user_base", &self.user_base)
            .field("user_filter", &self.user_filter)
            .field("username_attr", &self.username_attr)
            .field("id_attr", &self.id_attr)
            .field("disabled_filter", &self.disabled_filter)
            .field("group_base", &self.group_base)
            .field("membership_filter", &self.membership_filter)
            .field("group_name_attr", &self.group_name_attr)
            .field("required_group", &self.required_group)
            .field("admin_group", &self.admin_group)
            .field("provisioning", &self.provisioning)
            .field("require_totp", &self.require_totp)
            .finish()
    }
}

impl LdapSettings {
    /// The spec §6.1 defaults for a preset. Disabled, TOTP required, automatic provisioning.
    pub fn preset_defaults(preset: Preset) -> LdapSettings {
        let (user_filter, username_attr, id_attr, disabled_filter, membership_filter) = match preset
        {
            Preset::ActiveDirectory => (
                "(&(objectCategory=person)(objectClass=user))",
                "sAMAccountName",
                "objectGUID",
                "(userAccountControl:1.2.840.113556.1.4.803:=2)",
                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))",
            ),
            Preset::Generic => (
                "(objectClass=inetOrgPerson)",
                "uid",
                "entryUUID",
                "",
                "(&(|(objectClass=groupOfNames)(objectClass=groupOfUniqueNames))\
                 (|(member={user_dn})(uniqueMember={user_dn})))",
            ),
        };
        LdapSettings {
            enabled: false,
            urls: Vec::new(),
            allow_unencrypted: false,
            custom_ca_pem: None,
            custom_ca_only: false,
            bind_dn: String::new(),
            bind_password: String::new(),
            preset,
            user_base: String::new(),
            user_filter: user_filter.to_string(),
            username_attr: username_attr.to_string(),
            id_attr: id_attr.to_string(),
            disabled_filter: disabled_filter.to_string(),
            group_base: String::new(),
            membership_filter: membership_filter.to_string(),
            group_name_attr: "cn".to_string(),
            required_group: None,
            admin_group: None,
            provisioning: Provisioning::Automatic,
            require_totp: true,
        }
    }

    /// Checks the settings. The URLs, bases and bind DN are only required
    /// while `enabled`; everything that is present must be well formed.
    pub fn validate(&self) -> Result<(), SettingsError> {
        self.check(self.enabled)
    }

    /// The group base, or the user base when none is set.
    pub fn effective_group_base(&self) -> &str {
        if self.group_base.trim().is_empty() {
            &self.user_base
        } else {
            &self.group_base
        }
    }

    /// Validation with an explicit "complete" flag; a connection needs the
    /// complete form even if the source is not enabled yet.
    pub(crate) fn check(&self, complete: bool) -> Result<(), SettingsError> {
        if complete && self.urls.is_empty() {
            return Err(SettingsError::NoUrls);
        }
        for u in &self.urls {
            if !url_ok(u) {
                return Err(SettingsError::BadUrl(u.clone()));
            }
        }
        if complete {
            if self.bind_dn.trim().is_empty() {
                return Err(SettingsError::Empty("the bind DN"));
            }
            if self.user_base.trim().is_empty() {
                return Err(SettingsError::Empty("the user base"));
            }
        }
        for (name, v) in [
            ("the username attribute", &self.username_attr),
            ("the id attribute", &self.id_attr),
            ("the group name attribute", &self.group_name_attr),
            ("the user filter", &self.user_filter),
            ("the membership filter", &self.membership_filter),
        ] {
            if v.trim().is_empty() {
                return Err(SettingsError::Empty(name));
            }
        }
        for (name, v) in [
            ("the user filter", &self.user_filter),
            ("the membership filter", &self.membership_filter),
        ] {
            if !parenthesised(v) {
                return Err(SettingsError::FilterNotParenthesised(name));
            }
        }
        if !self.disabled_filter.is_empty() && !parenthesised(&self.disabled_filter) {
            return Err(SettingsError::FilterNotParenthesised("the disabled filter"));
        }
        if !self.membership_filter.contains("{user_dn}") {
            return Err(SettingsError::MissingUserDnPlaceholder);
        }
        match &self.custom_ca_pem {
            Some(pem) if !pem.trim().is_empty() => {
                parse_ca(pem)?;
            }
            _ => {
                if self.custom_ca_only {
                    return Err(SettingsError::CaOnlyWithoutCa);
                }
            }
        }
        Ok(())
    }
}

/// The certificates in a PEM bundle; at least one.
pub(crate) fn parse_ca(pem: &str) -> Result<Vec<CertificateDer<'static>>, SettingsError> {
    let mut certs = Vec::new();
    for c in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        certs.push(c.map_err(|e| SettingsError::BadCa(e.to_string()))?);
    }
    if certs.is_empty() {
        return Err(SettingsError::BadCa("no certificate found".to_string()));
    }
    Ok(certs)
}

fn url_ok(u: &str) -> bool {
    let Some(rest) = u
        .strip_prefix("ldap://")
        .or_else(|| u.strip_prefix("ldaps://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return false;
    }
    // host[:port]; a bracketed IPv6 host keeps its colons inside the brackets.
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        match r.split_once(']') {
            Some((h, p)) => (h, p.strip_prefix(':')),
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        return false;
    }
    port.is_none_or(|p| p.parse::<u16>().is_ok())
}

fn parenthesised(f: &str) -> bool {
    let f = f.trim();
    if !(f.starts_with('(') && f.ends_with(')')) {
        return false;
    }
    let mut depth = 0i32;
    for c in f.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}
