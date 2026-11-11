use halo_server_ldap::{
    directory_id_filter, escape_filter_value, LdapSettings, Preset, Provisioning, SettingsError,
};

fn valid(preset: Preset) -> LdapSettings {
    let mut s = LdapSettings::preset_defaults(preset);
    s.enabled = true;
    s.urls = vec![
        "ldaps://dc1.example.com".into(),
        "ldap://10.0.0.5:389".into(),
    ];
    s.bind_dn = "cn=svc,dc=example,dc=com".into();
    s.bind_password = "secret".into();
    s.user_base = "ou=people,dc=example,dc=com".into();
    s
}

#[test]
fn preset_defaults_follow_the_spec() {
    let ad = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    assert!(!ad.enabled && ad.require_totp);
    assert_eq!(ad.provisioning, Provisioning::Automatic);
    assert_eq!(ad.username_attr, "sAMAccountName");
    assert_eq!(ad.id_attr, "objectGUID");
    assert_eq!(
        ad.user_filter,
        "(&(objectCategory=person)(objectClass=user))"
    );
    assert_eq!(
        ad.disabled_filter,
        "(userAccountControl:1.2.840.113556.1.4.803:=2)"
    );
    assert!(ad.membership_filter.contains("1.2.840.113556.1.4.1941"));
    assert_eq!(ad.group_name_attr, "cn");
    let g = LdapSettings::preset_defaults(Preset::Generic);
    assert_eq!(g.username_attr, "uid");
    assert_eq!(g.id_attr, "entryUUID");
    assert_eq!(g.user_filter, "(objectClass=inetOrgPerson)");
    assert!(g.disabled_filter.is_empty());
    assert!(g.membership_filter.contains("uniqueMember"));
}

#[test]
fn group_base_defaults_to_user_base() {
    let mut s = valid(Preset::Generic);
    assert_eq!(s.effective_group_base(), s.user_base);
    s.group_base = "ou=g,dc=x".into();
    assert_eq!(s.effective_group_base(), "ou=g,dc=x");
}

#[test]
fn valid_settings_pass_and_disabled_defaults_pass() {
    valid(Preset::ActiveDirectory).validate().unwrap();
    valid(Preset::Generic).validate().unwrap();
    LdapSettings::preset_defaults(Preset::Generic)
        .validate()
        .unwrap();
}

#[test]
fn validation_errors() {
    let mut s = valid(Preset::Generic);
    s.urls.clear();
    assert_eq!(s.validate(), Err(SettingsError::NoUrls));

    for bad in [
        "http://x",
        "ldap://",
        "ldap://h:notaport",
        "dc1.example.com",
        "ldaps:// h",
    ] {
        let mut s = valid(Preset::Generic);
        s.urls = vec![bad.into()];
        assert_eq!(
            s.validate(),
            Err(SettingsError::BadUrl(bad.into())),
            "{bad}"
        );
    }

    let mut s = valid(Preset::Generic);
    s.user_base.clear();
    assert!(matches!(s.validate(), Err(SettingsError::Empty(_))));

    let mut s = valid(Preset::Generic);
    s.membership_filter = "(member=x)".into();
    assert_eq!(s.validate(), Err(SettingsError::MissingUserDnPlaceholder));

    let mut s = valid(Preset::Generic);
    s.user_filter = "objectClass=person".into();
    assert!(matches!(
        s.validate(),
        Err(SettingsError::FilterNotParenthesised(_))
    ));
    let mut s = valid(Preset::ActiveDirectory);
    s.disabled_filter = "uac=2".into();
    assert!(matches!(
        s.validate(),
        Err(SettingsError::FilterNotParenthesised(_))
    ));

    let mut s = valid(Preset::Generic);
    s.username_attr = " ".into();
    assert!(matches!(s.validate(), Err(SettingsError::Empty(_))));

    let mut s = valid(Preset::Generic);
    s.custom_ca_pem = Some("not a certificate".into());
    assert!(matches!(s.validate(), Err(SettingsError::BadCa(_))));

    let mut s = valid(Preset::Generic);
    s.custom_ca_only = true;
    assert_eq!(s.validate(), Err(SettingsError::CaOnlyWithoutCa));
}

#[test]
fn debug_redacts_the_bind_password() {
    let s = valid(Preset::Generic);
    let d = format!("{s:?}");
    assert!(d.contains("<redacted>"));
    assert!(!d.contains("secret"));
}

#[test]
fn settings_round_trip_as_json() {
    let s = valid(Preset::ActiveDirectory);
    let j = serde_json::to_string(&s).unwrap();
    assert!(j.contains("\"active_directory\""));
    assert_eq!(serde_json::from_str::<LdapSettings>(&j).unwrap(), s);
}

#[test]
fn escaping_and_id_filters_from_the_public_api() {
    assert_eq!(escape_filter_value("a*b"), "a\\2ab");
    assert_eq!(
        directory_id_filter("objectGUID", "00ff"),
        "(objectGUID=\\00\\ff)"
    );
}
