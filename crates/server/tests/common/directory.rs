//! LDAP fixtures shared by the directory API tests.

use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
use halo_server::store;
use halo_server::testing::TestServer;
use halo_server_ldap::{LdapSettings, Preset};

pub struct Env {
    pub server: TestServer,
    pub ldap: LdapTestServer,
    pub dir: TestDir,
}

pub fn settings(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
    let preset = match profile {
        Profile::ActiveDirectory => Preset::ActiveDirectory,
        Profile::Generic => Preset::Generic,
    };
    let mut s = LdapSettings::preset_defaults(preset);
    s.enabled = true;
    s.urls = vec![url.to_string()];
    s.allow_unencrypted = true;
    s.bind_dn = td.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", td.base_dn());
    s.group_base = format!("ou=groups,{}", td.base_dn());
    s.require_totp = false;
    s
}

pub async fn env_with(profile: Profile, tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(profile);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let mut s = settings(profile, &dir, &ldap.url());
    tweak(&mut s, &dir);
    save(&server, &s).await;
    Env { server, ldap, dir }
}

pub async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
    env_with(Profile::ActiveDirectory, tweak).await
}

pub async fn save(server: &TestServer, s: &LdapSettings) {
    let s = s.clone();
    server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &s))
        .await
        .unwrap();
    server.state.reload_directory().await.unwrap();
}
