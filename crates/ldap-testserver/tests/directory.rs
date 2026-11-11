//! The test directory, driven by a real client (`ldap3`) over plain LDAP.

use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
use ldap3::{Ldap, LdapConnAsync, Scope, SearchEntry};

async fn connect(server: &LdapTestServer) -> Ldap {
    let (conn, ldap) = LdapConnAsync::new(&server.url()).await.expect("connect");
    ldap3::drive!(conn);
    ldap
}

async fn service(server: &LdapTestServer) -> Ldap {
    let mut ldap = connect(server).await;
    let rc = ldap
        .simple_bind(&server.directory().service_dn(), SERVICE_PASSWORD)
        .await
        .unwrap()
        .rc;
    assert_eq!(rc, 0);
    ldap
}

fn escape_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("\\{x:02x}")).collect()
}

/// Runs a subtree search below the base; returns the result code and the entries.
async fn find(
    ldap: &mut Ldap,
    base: &str,
    filter: &str,
    attrs: Vec<&str>,
) -> (u32, Vec<SearchEntry>) {
    let (rs, res) = ldap
        .search(base, Scope::Subtree, filter, attrs)
        .await
        .unwrap()
        .success_or_partial();
    (res.rc, rs.into_iter().map(SearchEntry::construct).collect())
}

fn dns(entries: &[SearchEntry]) -> Vec<String> {
    let mut v: Vec<String> = entries.iter().map(|e| e.dn.to_lowercase()).collect();
    v.sort();
    v
}

// ldap3's `.success()` turns size-limit and refusals into errors; these tests
// want the raw code, so a helper that never errors on the result code.
trait Raw {
    fn success_or_partial(self) -> (Vec<ldap3::ResultEntry>, ldap3::LdapResult);
}
impl Raw for ldap3::SearchResult {
    fn success_or_partial(self) -> (Vec<ldap3::ResultEntry>, ldap3::LdapResult) {
        (self.0, self.1)
    }
}

#[tokio::test]
async fn bind_good_wrong_disabled_anonymous() {
    for profile in [Profile::ActiveDirectory, Profile::Generic] {
        let server = LdapTestServer::start(Directory::seeded(profile))
            .await
            .unwrap();
        let dir = server.directory().clone();
        let dana = dir.user("dana").unwrap();
        let mut ldap = connect(&server).await;

        assert_eq!(
            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
            0
        );
        let wrong = ldap.simple_bind(&dana.dn, "nope").await.unwrap();
        assert_eq!(wrong.rc, 49);
        assert_eq!(
            ldap.simple_bind("cn=ghost,ou=people,dc=halo,dc=test", "x")
                .await
                .unwrap()
                .rc,
            49
        );

        dir.set_disabled("dana", true);
        let off = ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap();
        assert_eq!(off.rc, 49);
        if profile == Profile::ActiveDirectory {
            assert!(off.text.contains("data 533"), "{}", off.text);
        }
        dir.set_disabled("dana", false);
        assert_eq!(
            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
            0
        );

        // The service account, and DN comparison that ignores case and spaces.
        let spaced = dir.service_dn().replace(',', ", ").to_uppercase();
        assert_eq!(
            ldap.simple_bind(&spaced, SERVICE_PASSWORD)
                .await
                .unwrap()
                .rc,
            0
        );
        assert_eq!(
            ldap.simple_bind(&dir.service_dn(), "bad").await.unwrap().rc,
            49
        );
        assert_eq!(dir.bind_count(), 7);
    }
}

#[tokio::test]
async fn empty_password_is_anonymous_and_cannot_search() {
    // AD answers operationsError (a bind must be completed); generic, insufficientAccessRights.
    for (profile, refused) in [(Profile::Generic, 50), (Profile::ActiveDirectory, 1)] {
        let server = LdapTestServer::start(Directory::seeded(profile))
            .await
            .unwrap();
        let dana = server.directory().user("dana").unwrap();
        let mut ldap = connect(&server).await;
        // The trap: a "successful" bind that authenticates nobody.
        assert_eq!(ldap.simple_bind(&dana.dn, "").await.unwrap().rc, 0);
        let (code, entries) =
            find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["*"]).await;
        assert_eq!(code, refused);
        assert!(entries.is_empty());
        // A failed bind drops an earlier identity too.
        assert_eq!(
            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
            0
        );
        assert_eq!(ldap.simple_bind(&dana.dn, "wrong").await.unwrap().rc, 49);
        assert_eq!(
            find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["1.1"])
                .await
                .0,
            refused
        );
    }
}

#[tokio::test]
async fn ad_search_by_account_name_guid_and_attributes() {
    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let dana = server.directory().user("dana").unwrap();
    let mut ldap = service(&server).await;
    let base = "ou=people,dc=halo,dc=test";

    let (code, found) = find(
        &mut ldap,
        base,
        "(&(objectCategory=person)(objectClass=user)(sAMAccountName=DANA))",
        vec!["*"],
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(dns(&found), vec![dana.dn.to_lowercase()]);
    let e = &found[0];
    assert_eq!(e.attrs["userPrincipalName"], vec!["dana@halo.test"]);
    assert_eq!(e.attrs["userAccountControl"], vec!["512"]);
    assert_eq!(e.bin_attrs["objectGUID"], vec![dana.id.clone()]);
    assert!(!e.attrs.contains_key("objectGUID"), "binary, never text");
    assert_eq!(dana.id.len(), 16);
    let mut member_of = e.attrs["memberOf"].clone();
    member_of.sort();
    assert_eq!(
        member_of,
        vec![
            "cn=halo-ops,ou=groups,dc=halo,dc=test",
            "cn=halo-users,ou=groups,dc=halo,dc=test"
        ]
    );

    // Byte-exact objectGUID, in the escaped form a client sends.
    let filter = format!("(objectGUID={})", escape_bytes(&dana.id));
    let (_, found) = find(
        &mut ldap,
        "dc=halo,dc=test",
        &filter,
        vec!["sAMAccountName"],
    )
    .await;
    assert_eq!(dns(&found), vec![dana.dn.to_lowercase()]);
    assert_eq!(found[0].attrs["sAMAccountName"], vec!["dana"]);
    assert!(
        !found[0].attrs.contains_key("userAccountControl"),
        "only what was asked for"
    );
    let mut other = dana.id.clone();
    other[15] ^= 1;
    let filter = format!("(objectGUID={})", escape_bytes(&other));
    assert!(find(&mut ldap, "dc=halo,dc=test", &filter, vec!["1.1"])
        .await
        .1
        .is_empty());
}

#[tokio::test]
async fn generic_search_by_entry_uuid() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let eli = server.directory().user("eli").unwrap();
    let mut ldap = service(&server).await;
    let uuid = String::from_utf8(eli.id.clone()).unwrap();
    let (code, found) = find(
        &mut ldap,
        "dc=halo,dc=test",
        &format!("(&(objectClass=inetOrgPerson)(entryUUID={uuid}))"),
        vec!["uid", "entryUUID", "pwdAccountLockedTime"],
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(dns(&found), vec![eli.dn.to_lowercase()]);
    assert_eq!(found[0].attrs["entryUUID"], vec![uuid.clone()]);
    assert!(!found[0].attrs.contains_key("pwdAccountLockedTime"));
    server.directory().set_disabled("eli", true);
    let (_, found) = find(
        &mut ldap,
        "dc=halo,dc=test",
        "(&(uid=eli)(pwdAccountLockedTime=*))",
        vec!["1.1"],
    )
    .await;
    assert_eq!(found.len(), 1);
    assert!(found[0].attrs.is_empty());
}

#[tokio::test]
async fn nested_groups_by_in_chain_on_both_sides() {
    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let dir = server.directory().clone();
    let mut ldap = service(&server).await;
    let base = "ou=groups,dc=halo,dc=test";
    let in_chain =
        |dn: &str| format!("(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={dn}))");

    // eli is only in ops-inner, which is inside halo-ops.
    let (_, groups) = find(
        &mut ldap,
        base,
        &in_chain(&dir.user("eli").unwrap().dn),
        vec!["cn"],
    )
    .await;
    assert_eq!(
        dns(&groups),
        vec![
            "cn=halo-ops,ou=groups,dc=halo,dc=test",
            "cn=halo-users,ou=groups,dc=halo,dc=test",
            "cn=ops-inner,ou=groups,dc=halo,dc=test",
        ]
    );
    let (_, groups) = find(
        &mut ldap,
        base,
        &in_chain(
            &dir.user("fay")
                .unwrap()
                .dn
                .to_uppercase()
                .replace(',', ", "),
        ),
        vec!["cn"],
    )
    .await;
    assert_eq!(
        dns(&groups),
        vec![
            "cn=halo-admins,ou=groups,dc=halo,dc=test",
            "cn=halo-users,ou=groups,dc=halo,dc=test"
        ]
    );

    // The other direction: users who are transitively in halo-ops.
    let (_, users) = find(
        &mut ldap,
        "ou=people,dc=halo,dc=test",
        "(memberOf:1.2.840.113556.1.4.1941:=cn=halo-ops,ou=groups,dc=halo,dc=test)",
        vec!["sAMAccountName"],
    )
    .await;
    assert_eq!(users.len(), 2);

    // Membership changes show at once; a cycle does not hang the server.
    dir.remove_member("ops-inner", &dir.user("eli").unwrap().dn);
    dir.add_member("ops-inner", "cn=halo-ops,ou=groups,dc=halo,dc=test");
    let (_, users) = find(
        &mut ldap,
        "ou=people,dc=halo,dc=test",
        "(memberOf:1.2.840.113556.1.4.1941:=cn=halo-ops,ou=groups,dc=halo,dc=test)",
        vec!["1.1"],
    )
    .await;
    assert_eq!(dns(&users), vec!["cn=dana,ou=people,dc=halo,dc=test"]);
}

#[tokio::test]
async fn disabled_filter_by_bit_and() {
    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let dir = server.directory().clone();
    dir.set_disabled("fay", true);
    let mut ldap = service(&server).await;
    let (_, found) = find(
        &mut ldap,
        "ou=people,dc=halo,dc=test",
        "(userAccountControl:1.2.840.113556.1.4.803:=2)",
        vec!["sAMAccountName", "userAccountControl"],
    )
    .await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].attrs["sAMAccountName"], vec!["fay"]);
    assert_eq!(found[0].attrs["userAccountControl"], vec!["514"]);
    let (_, found) = find(
        &mut ldap,
        "ou=people,dc=halo,dc=test",
        "(&(objectClass=user)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        vec!["1.1"],
    )
    .await;
    assert_eq!(found.len(), 2);
}

#[tokio::test]
async fn scopes_presence_substrings_and_boolean_filters() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut ldap = service(&server).await;
    let base = "dc=halo,dc=test";
    for (scope, expect) in [(Scope::Base, 1), (Scope::OneLevel, 3)] {
        let (rs, _) = ldap
            .search(base, scope, "(objectClass=*)", vec!["1.1"])
            .await
            .unwrap()
            .success()
            .unwrap();
        assert_eq!(rs.len(), expect);
    }
    let (rs, _) = ldap
        .search(
            "ou=people,dc=halo,dc=test",
            Scope::OneLevel,
            "(uid=*)",
            vec!["1.1"],
        )
        .await
        .unwrap()
        .success()
        .unwrap();
    assert_eq!(rs.len(), 3);
    let (_, found) = find(
        &mut ldap,
        base,
        "(&(objectClass=person)(|(uid=d*)(uid=*y))(!(uid=fay)))",
        vec!["uid"],
    )
    .await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].attrs["uid"], vec!["dana"]);
    let (_, found) = find(&mut ldap, base, "(cn=h*-*s)", vec!["cn"]).await;
    assert_eq!(found.len(), 3); // halo-users, halo-ops, halo-admins
    let (_, found) = find(&mut ldap, base, "(cn=halo-*m*s)", vec!["cn"]).await;
    assert_eq!(found.len(), 1); // halo-admins
    let (code, none) = find(&mut ldap, "ou=nope,dc=halo,dc=test", "(uid=*)", vec!["1.1"]).await;
    assert_eq!(code, 32);
    assert!(none.is_empty());
}

#[tokio::test]
async fn size_limit_and_unsupported_filters() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut ldap = service(&server).await;
    let (rs, res) = ldap
        .with_search_options(ldap3::SearchOptions::new().sizelimit(2))
        .search(
            "ou=people,dc=halo,dc=test",
            Scope::Subtree,
            "(uid=*)",
            vec!["uid"],
        )
        .await
        .unwrap()
        .success_or_partial();
    assert_eq!((rs.len(), res.rc), (2, 4));
    // Exactly the limit and nothing more is a success.
    let (rs, res) = ldap
        .with_search_options(ldap3::SearchOptions::new().sizelimit(3))
        .search(
            "ou=people,dc=halo,dc=test",
            Scope::Subtree,
            "(uid=*)",
            vec!["uid"],
        )
        .await
        .unwrap()
        .success_or_partial();
    assert_eq!((rs.len(), res.rc), (3, 0));

    // Never a wrong answer: unsupported terms are refused, even inside a short circuit.
    for filter in [
        "(uid>=a)",
        "(uid<=z)",
        "(uid~=dana)",
        "(&(uid=nobody)(uid>=a))",
        "(|(uid=dana)(uid~=x))",
        "(member:1.2.3.4:=x)",
        "(userAccountControl:1.2.840.113556.1.4.803:=abc)",
        "(cn:dn:=dana)",
    ] {
        let (rs, res) = ldap
            .search("dc=halo,dc=test", Scope::Subtree, filter, vec!["1.1"])
            .await
            .unwrap()
            .success_or_partial();
        assert_eq!((rs.len(), res.rc), (0, 53), "{filter}");
    }
    // Plain equality written as an extensible match is understood.
    let (rs, res) = ldap
        .search(
            "dc=halo,dc=test",
            Scope::Subtree,
            "(uid:=dana)",
            vec!["1.1"],
        )
        .await
        .unwrap()
        .success_or_partial();
    assert_eq!((rs.len(), res.rc), (1, 0));
    // Other operations are refused, not ignored: whoami, add, delete.
    let who = ldap.extended(ldap3::exop::WhoAmI).await.unwrap();
    assert_eq!(who.1.rc, 53);
    assert_eq!(
        ldap.delete("cn=dana,ou=people,dc=halo,dc=test")
            .await
            .unwrap()
            .rc,
        53
    );
}

#[tokio::test]
async fn mutations_show_in_the_next_search() {
    for profile in [Profile::ActiveDirectory, Profile::Generic] {
        let server = LdapTestServer::start(Directory::seeded(profile))
            .await
            .unwrap();
        let dir = server.directory().clone();
        let attr = if profile == Profile::ActiveDirectory {
            "sAMAccountName"
        } else {
            "uid"
        };
        let mut ldap = service(&server).await;
        let people = "ou=people,dc=halo,dc=test";

        let gus = dir.add_user("gus", "pw1");
        assert_eq!(gus.dn, "cn=gus,ou=people,dc=halo,dc=test");
        let (_, found) = find(&mut ldap, people, &format!("({attr}=gus)"), vec!["1.1"]).await;
        assert_eq!(found.len(), 1);
        assert_eq!(ldap.simple_bind(&gus.dn, "pw1").await.unwrap().rc, 0);
        dir.set_password("gus", "pw2");
        assert_eq!(ldap.simple_bind(&gus.dn, "pw1").await.unwrap().rc, 49);
        assert_eq!(ldap.simple_bind(&gus.dn, "pw2").await.unwrap().rc, 0);

        // Group membership, then a rename: DN and name change, the id does not.
        let team = dir.add_group("team");
        assert_eq!(team, "cn=team,ou=groups,dc=halo,dc=test");
        dir.add_member("team", &gus.dn);
        dir.rename("gus", "gus2");
        let renamed = dir.user("gus2").unwrap();
        assert_eq!(
            (renamed.dn.as_str(), &renamed.id),
            ("cn=gus2,ou=people,dc=halo,dc=test", &gus.id)
        );
        assert!(dir.user("gus").is_none());
        let mut ldap = service(&server).await;
        let (_, found) = find(&mut ldap, people, &format!("({attr}=gus)"), vec!["1.1"]).await;
        assert!(found.is_empty());
        let (_, found) = find(
            &mut ldap,
            "dc=halo,dc=test",
            &format!("(&(cn=team)(member={}))", renamed.dn),
            vec!["1.1"],
        )
        .await;
        assert_eq!(found.len(), 1);

        dir.remove_member("team", &renamed.dn);
        let (_, found) = find(
            &mut ldap,
            "dc=halo,dc=test",
            "(&(cn=team)(member=*))",
            vec!["1.1"],
        )
        .await;
        assert!(found.is_empty());
        dir.delete_user("gus2");
        assert!(dir.user("gus2").is_none());
        let (_, found) = find(&mut ldap, people, "(cn=gus2)", vec!["1.1"]).await;
        assert!(found.is_empty());
    }
}

#[tokio::test]
async fn unreachable_drops_open_connections_and_refuses_new_ones() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut open = service(&server).await;
    assert!(server.url().starts_with("ldap://127.0.0.1:"));
    server.set_unreachable(true);
    assert!(open
        .search(
            "dc=halo,dc=test",
            Scope::Base,
            "(objectClass=*)",
            vec!["1.1"]
        )
        .await
        .is_err());
    // New connections are closed at once: connecting works at the TCP level, the first request fails.
    if let Ok((conn, mut ldap)) = LdapConnAsync::new(&server.url()).await {
        ldap3::drive!(conn);
        assert!(ldap
            .simple_bind(&server.directory().service_dn(), SERVICE_PASSWORD)
            .await
            .is_err());
    }
    server.set_unreachable(false);
    let mut again = service(&server).await;
    assert_eq!(
        find(&mut again, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
            .await
            .1
            .len(),
        1
    );
}

const IN_CHAIN: &str = "member:1.2.840.113556.1.4.1941:=cn=a,dc=halo,dc=test";
const BIT_AND: &str = "userAccountControl:1.2.840.113556.1.4.803:=2";

#[tokio::test]
async fn ad_only_extensible_matches_are_refused_by_the_generic_profile() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut ldap = service(&server).await;
    for filter in [
        format!("({IN_CHAIN})"),
        format!("({BIT_AND})"),
        format!("(!({BIT_AND}))"),
    ] {
        let (code, entries) = find(&mut ldap, "dc=halo,dc=test", &filter, vec!["1.1"]).await;
        assert_eq!((code, entries.len()), (53, 0), "{filter}");
    }
}

#[tokio::test]
async fn binary_guid_works_inside_and_or_not() {
    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let dana = server.directory().user("dana").unwrap();
    let guid = escape_bytes(&dana.id);
    let mut ldap = service(&server).await;
    let people = "ou=people,dc=halo,dc=test";
    let (_, f) = find(
        &mut ldap,
        people,
        &format!("(&(objectClass=user)(objectGUID={guid}))"),
        vec!["1.1"],
    )
    .await;
    assert_eq!(dns(&f), vec![dana.dn.to_lowercase()]);
    let (_, f) = find(
        &mut ldap,
        people,
        &format!("(|(sAMAccountName=zzz)(objectGUID={guid}))"),
        vec!["1.1"],
    )
    .await;
    assert_eq!(dns(&f), vec![dana.dn.to_lowercase()]);
    let (_, f) = find(
        &mut ldap,
        people,
        &format!("(&(objectClass=user)(!(objectGUID={guid})))"),
        vec!["1.1"],
    )
    .await;
    assert_eq!(f.len(), 2);
    let (_, f) = find(
        &mut ldap,
        people,
        &format!("(&(objectClass=user)(!(|(objectGUID={guid})(cn=eli))))"),
        vec!["1.1"],
    )
    .await;
    assert_eq!(dns(&f), vec!["cn=fay,ou=people,dc=halo,dc=test"]);
}

#[tokio::test]
async fn non_utf8_substring_and_extensible_values_are_refused_not_dropped() {
    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let mut ldap = service(&server).await;
    for filter in [
        "(sAMAccountName=\\80*)",
        "(sAMAccountName=d*\\ff*)",
        "(sAMAccountName=*\\c3)",
        "(sAMAccountName:=\\80)",
        "(objectGUID=\\80*)",
    ] {
        let (code, entries) = find(&mut ldap, "dc=halo,dc=test", filter, vec!["1.1"]).await;
        assert_eq!((code, entries.len()), (53, 0), "{filter}");
    }
    // The connection is still usable.
    assert_eq!(
        find(
            &mut ldap,
            "dc=halo,dc=test",
            "(sAMAccountName=dana)",
            vec!["1.1"]
        )
        .await
        .1
        .len(),
        1
    );
}

#[tokio::test]
async fn controls_are_refused_not_silently_ignored() {
    use ldap3::controls::{MakeCritical, PagedResults, RawControl};
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut ldap = service(&server).await;
    let search = |ldap: &mut Ldap, ctrl: RawControl| {
        let mut l = ldap.clone();
        async move {
            let r = l
                .with_controls(ctrl)
                .search("dc=halo,dc=test", Scope::Subtree, "(uid=dana)", vec!["1.1"])
                .await
                .unwrap();
            (r.0.len(), r.1.rc)
        }
    };
    let paged: RawControl = PagedResults {
        size: 10,
        cookie: vec![],
    }
    .into();
    assert_eq!(search(&mut ldap, paged).await, (0, 53));
    let critical_paged: RawControl = PagedResults {
        size: 10,
        cookie: vec![],
    }
    .critical()
    .into();
    assert_eq!(search(&mut ldap, critical_paged).await.1, 53);
    let unknown = |crit| RawControl {
        ctype: "1.2.3.4.5".into(),
        crit,
        val: None,
    };
    assert_eq!(search(&mut ldap, unknown(true)).await, (0, 12));
    assert_eq!(search(&mut ldap, unknown(false)).await, (0, 12));
    // A non-critical ManageDsaIT is deliberately ignored.
    let dsa = RawControl {
        ctype: "2.16.840.1.113730.3.4.2".into(),
        crit: false,
        val: None,
    };
    assert_eq!(search(&mut ldap, dsa).await, (1, 0));
}

#[tokio::test]
async fn bind_version_and_sasl_are_refused() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let mut ldap = connect(&server).await;
    assert_eq!(ldap.sasl_external_bind().await.unwrap().rc, 7);
    // Version 2, by hand: ldap3 only speaks 3.
    let reply = raw_exchange(
        &server,
        &[
            0x30, 0x0c, 0x02, 0x01, 0x01, 0x60, 0x07, 0x02, 0x01, 0x02, 0x04, 0x00, 0x80, 0x00,
        ],
    )
    .await;
    let pos = reply
        .windows(2)
        .position(|w| w == [0x0a, 0x01])
        .expect("result code");
    assert_eq!(reply[pos + 2], 2); // protocolError
}

/// Sends raw bytes, returns whatever the server answers before closing or pausing.
async fn raw_exchange(server: &LdapTestServer, bytes: &[u8]) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
        .await
        .unwrap();
    s.write_all(bytes).await.unwrap();
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    buf.truncate(n);
    buf
}

#[tokio::test]
async fn garbage_and_truncated_pdus_close_the_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let garbage: [&[u8]; 4] = [
        &[0xff; 8],
        &[0x30, 0x03, 0x02, 0x01, 0x01], // well-formed BER, not an LDAPMessage
        &[0x30, 0x05, 0x02, 0x01, 0x01, 0x63, 0x00], // search request with no body
        &[0x04, 0x00],
    ];
    for bytes in garbage {
        let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
            .await
            .unwrap();
        s.write_all(bytes).await.unwrap();
        // Half-close too: an incomplete PDU (the 0xff bytes) is then a truncated one.
        s.shutdown().await.unwrap();
        let mut buf = Vec::new();
        let r =
            tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf)).await;
        assert!(r.is_ok(), "server did not close {bytes:?}");
        assert!(buf.is_empty(), "{bytes:?}");
    }
    // Truncated: half a valid bind, then the client closes its side.
    let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
        .await
        .unwrap();
    s.write_all(&[0x30, 0x0c, 0x02, 0x01, 0x01, 0x60, 0x07])
        .await
        .unwrap();
    s.shutdown().await.unwrap();
    let mut buf = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf))
        .await
        .expect("closed")
        .ok();
    assert!(buf.is_empty());
    // The server is unharmed.
    let mut ldap = service(&server).await;
    assert_eq!(
        find(&mut ldap, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
            .await
            .1
            .len(),
        1
    );
}

#[tokio::test]
async fn a_poisoned_directory_lock_does_not_break_the_server() {
    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
        .await
        .unwrap();
    let dir = server.directory().clone();
    let _ = std::thread::spawn(move || dir.set_password("nobody", "x")).join(); // panics: no such user
    let mut ldap = service(&server).await;
    assert_eq!(
        find(&mut ldap, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
            .await
            .1
            .len(),
        1
    );
}

#[tokio::test]
async fn referrals_and_a_server_size_limit() {
    let dir = Directory::seeded(Profile::ActiveDirectory);
    dir.add_referral("ou=people,dc=halo,dc=test", "ldap://other.example/dc=x");
    let server = LdapTestServer::start(dir.clone()).await.unwrap();
    let mut ldap = service(&server).await;
    let mut stream = ldap
        .streaming_search(
            "dc=halo,dc=test",
            Scope::Subtree,
            "(sAMAccountName=dana)",
            vec!["1.1"],
        )
        .await
        .unwrap();
    let (mut entries, mut refs) = (0, 0);
    while let Some(re) = stream.next().await.unwrap() {
        if re.is_ref() {
            refs += 1;
        } else {
            entries += 1;
        }
    }
    assert_eq!((entries, refs), (1, 1));
    assert_eq!(stream.finish().await.rc, 0);
    // A server-side limit applies even when the client asks for none.
    dir.set_server_size_limit(2);
    let (rc, rs) = find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["1.1"]).await;
    assert_eq!(rc, 4);
    assert_eq!(rs.len(), 2);
}
