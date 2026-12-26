//! Active Directory settings for the web forms.
use halo_ldap_testserver::{Directory, SERVICE_PASSWORD};

pub fn settings(
    dir: &Directory,
    csrf: &str,
    url: String,
    enabled: bool,
    password: Option<&str>,
) -> Vec<(&'static str, String)> {
    let base = dir.base_dn();
    let mut fields = vec![
        ("csrf", csrf.to_string()),
        ("preset", "active_directory".into()),
        ("urls", url),
        ("allow_unencrypted", "on".into()),
        ("bind_dn", dir.service_dn()),
        ("user_base", format!("ou=people,{base}")),
        (
            "user_filter",
            "(&(objectCategory=person)(objectClass=user))".into(),
        ),
        ("username_attr", "sAMAccountName".into()),
        ("id_attr", "objectGUID".into()),
        ("group_base", format!("ou=groups,{base}")),
        (
            "membership_filter",
            "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))".into(),
        ),
        ("group_name_attr", "cn".into()),
        ("provisioning", "automatic".into()),
    ];
    if enabled {
        fields.push(("enabled", "on".into()));
    }
    if let Some(password) = password {
        fields.push(("bind_password", password.into()));
    }
    fields
}

pub fn fields(
    dir: &Directory,
    csrf: &str,
    url: String,
    tweak: &[(&'static str, &str)],
) -> Vec<(&'static str, String)> {
    let mut fields = settings(dir, csrf, url, true, Some(SERVICE_PASSWORD));
    fields.push((
        "disabled_filter",
        "(userAccountControl:1.2.840.113556.1.4.803:=2)".into(),
    ));
    fields.push(("require_totp", "on".into()));
    for &(name, value) in tweak {
        fields.retain(|(k, _)| *k != name);
        if !value.is_empty() || name == "bind_password" {
            fields.push((name, value.into()));
        }
    }
    fields
}
