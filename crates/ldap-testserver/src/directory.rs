//! The directory model: users, groups, and the entries they appear as.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rand::Rng;

/// The service account's password ([`Directory::service_dn`]).
pub const SERVICE_PASSWORD: &str = "service-pass";
/// The password of the seeded users `dana`, `eli` and `fay`.
pub const SEED_PASSWORD: &str = "directory-pass";

/// Which kind of directory the server imitates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// `sAMAccountName`, `objectGUID`, `userAccountControl`, `memberOf`.
    ActiveDirectory,
    /// `uid`, `entryUUID`, `groupOfNames`, `pwdAccountLockedTime`.
    Generic,
}

/// A user as a test sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirUser {
    /// The user's current DN.
    pub dn: String,
    /// The login name (`sAMAccountName` or `uid`).
    pub username: String,
    /// AD: the 16-byte `objectGUID`; generic: the `entryUUID` string's bytes.
    pub id: Vec<u8>,
}

#[derive(Clone)]
pub(crate) struct UserRec {
    pub id: Vec<u8>,
    pub username: String,
    pub password: String,
    pub disabled: bool,
}

#[derive(Clone)]
pub(crate) struct GroupRec {
    pub name: String,
    pub members: Vec<String>,
}

pub(crate) struct State {
    pub profile: Profile,
    pub base: String,
    pub users: Vec<UserRec>,
    pub groups: Vec<GroupRec>,
    pub bind_count: u64,
    pub referrals: Vec<(String, String)>,
    pub server_size_limit: usize,
}

/// One directory entry as a search sees it.
#[derive(Clone)]
pub(crate) struct Entry {
    pub dn: String,
    pub attrs: Vec<(String, Vec<Vec<u8>>)>,
}

impl Entry {
    pub fn get(&self, name: &str) -> Option<&Vec<Vec<u8>>> {
        self.attrs
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }
}

/// Lower-case, no spaces around `,` and `=`: for comparing DNs only.
pub(crate) fn norm_dn(dn: &str) -> String {
    dn.split(',')
        .map(|rdn| {
            rdn.split_once('=')
                .map(|(k, v)| format!("{}={}", k.trim(), v.trim()))
                .unwrap_or_else(|| rdn.trim().to_string())
        })
        .collect::<Vec<_>>()
        .join(",")
        .to_lowercase()
}

/// The live directory a test controls. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Directory {
    pub(crate) state: Arc<Mutex<State>>,
}

impl Directory {
    /// An empty directory with the given base DN, e.g. `dc=halo,dc=test`.
    pub fn new(profile: Profile, base_dn: &str) -> Directory {
        Directory {
            state: Arc::new(Mutex::new(State {
                profile,
                base: base_dn.to_string(),
                users: Vec::new(),
                groups: Vec::new(),
                bind_count: 0,
                referrals: Vec::new(),
                server_size_limit: 0,
            })),
        }
    }

    /// The spec §9.1 seed data under `dc=halo,dc=test`: users `dana`, `eli`,
    /// `fay` ([`SEED_PASSWORD`]); groups `halo-users` (all three), `halo-ops`
    /// (`dana` and the group `ops-inner`), `ops-inner` (`eli`), `halo-admins`
    /// (`fay`).
    pub fn seeded(profile: Profile) -> Directory {
        let d = Directory::new(profile, "dc=halo,dc=test");
        let dana = d.add_user("dana", SEED_PASSWORD);
        let eli = d.add_user("eli", SEED_PASSWORD);
        let fay = d.add_user("fay", SEED_PASSWORD);
        let users = d.add_group("halo-users");
        let ops = d.add_group("halo-ops");
        let inner = d.add_group("ops-inner");
        let admins = d.add_group("halo-admins");
        let _ = users;
        for u in [&dana, &eli, &fay] {
            d.add_member("halo-users", &u.dn);
        }
        d.add_member("halo-ops", &dana.dn);
        d.add_member("halo-ops", &inner);
        d.add_member("ops-inner", &eli.dn);
        d.add_member("halo-admins", &fay.dn);
        let _ = (ops, admins);
        d
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The profile.
    pub fn profile(&self) -> Profile {
        self.lock().profile
    }

    /// The base DN.
    pub fn base_dn(&self) -> String {
        self.lock().base.clone()
    }

    /// `cn=halo-svc,ou=service,<base>`; its password is [`SERVICE_PASSWORD`].
    pub fn service_dn(&self) -> String {
        format!("cn=halo-svc,ou=service,{}", self.base_dn())
    }

    /// Adds an enabled user under `ou=people,<base>`. Panics if the name is
    /// taken (a test bug).
    pub fn add_user(&self, username: &str, password: &str) -> DirUser {
        let mut s = self.lock();
        assert!(
            !s.users
                .iter()
                .any(|u| u.username.eq_ignore_ascii_case(username)),
            "user {username} exists"
        );
        let id = match s.profile {
            Profile::ActiveDirectory => {
                // Random bytes; the first is forced to be an invalid UTF-8 start
                // byte, so the GUID is always genuinely binary (a client that
                // reads it as text fails the way it would against real AD).
                let mut id: Vec<u8> = rand::thread_rng().gen::<[u8; 16]>().to_vec();
                id[0] |= 0x80;
                id[0] &= 0xbf;
                id
            }
            Profile::Generic => uuid::Uuid::new_v4().to_string().into_bytes(),
        };
        s.users.push(UserRec {
            id,
            username: username.to_string(),
            password: password.to_string(),
            disabled: false,
        });
        let rec = s.users.last().expect("just pushed").clone();
        dir_user(&s, &rec)
    }

    /// Changes a user's password.
    pub fn set_password(&self, username: &str, password: &str) {
        self.with_user(username, |u| u.password = password.to_string());
    }

    /// Disables or enables a user. AD: `userAccountControl` 0x202 / 0x200;
    /// generic: `pwdAccountLockedTime` present / absent.
    pub fn set_disabled(&self, username: &str, disabled: bool) {
        self.with_user(username, |u| u.disabled = disabled);
    }

    /// Renames a user: the DN (`cn`) and the username attribute change, the id
    /// stays, and group memberships follow the new DN.
    pub fn rename(&self, username: &str, new_username: &str) {
        let mut s = self.lock();
        let old_dn = user_dn(&s.base, username);
        let new_dn = user_dn(&s.base, new_username);
        let rec = s
            .users
            .iter_mut()
            .find(|u| u.username.eq_ignore_ascii_case(username))
            .unwrap_or_else(|| panic!("no user {username}"));
        rec.username = new_username.to_string();
        let old = norm_dn(&old_dn);
        for g in &mut s.groups {
            for m in &mut g.members {
                if norm_dn(m) == old {
                    *m = new_dn.clone();
                }
            }
        }
    }

    /// Deletes a user and removes them from every group.
    pub fn delete_user(&self, username: &str) {
        let mut s = self.lock();
        let dn = norm_dn(&user_dn(&s.base, username));
        s.users
            .retain(|u| !u.username.eq_ignore_ascii_case(username));
        for g in &mut s.groups {
            g.members.retain(|m| norm_dn(m) != dn);
        }
    }

    /// Adds an empty group; returns its DN `cn=<name>,ou=groups,<base>`.
    pub fn add_group(&self, name: &str) -> String {
        let mut s = self.lock();
        assert!(
            !s.groups.iter().any(|g| g.name.eq_ignore_ascii_case(name)),
            "group {name} exists"
        );
        s.groups.push(GroupRec {
            name: name.to_string(),
            members: Vec::new(),
        });
        group_dn(&s.base, name)
    }

    /// Adds a member (a user DN or a group DN, for nesting) to the group named
    /// `group`.
    pub fn add_member(&self, group: &str, member_dn: &str) {
        let mut s = self.lock();
        let g = s
            .groups
            .iter_mut()
            .find(|g| g.name.eq_ignore_ascii_case(group))
            .unwrap_or_else(|| panic!("no group {group}"));
        if !g.members.iter().any(|m| norm_dn(m) == norm_dn(member_dn)) {
            g.members.push(member_dn.to_string());
        }
    }

    /// Removes a member from the group named `group`.
    pub fn remove_member(&self, group: &str, member_dn: &str) {
        let mut s = self.lock();
        let g = s
            .groups
            .iter_mut()
            .find(|g| g.name.eq_ignore_ascii_case(group))
            .unwrap_or_else(|| panic!("no group {group}"));
        g.members.retain(|m| norm_dn(m) != norm_dn(member_dn));
    }

    /// The user with this username, if any.
    pub fn user(&self, username: &str) -> Option<DirUser> {
        let s = self.lock();
        s.users
            .iter()
            .find(|u| u.username.eq_ignore_ascii_case(username))
            .map(|u| dir_user(&s, u))
    }

    /// Makes every subtree search whose scope covers `base_dn` also return a
    /// search result reference to `url` (as AD does at a domain root).
    pub fn add_referral(&self, base_dn: &str, url: &str) {
        self.lock()
            .referrals
            .push((base_dn.to_string(), url.to_string()));
    }

    /// A server-side size limit applied to every search (0 = none), like AD's
    /// MaxPageSize: the effective limit is the smaller of this and the client's.
    pub fn set_server_size_limit(&self, n: usize) {
        self.lock().server_size_limit = n;
    }

    /// Bind requests seen so far (successful, failed and anonymous).
    pub fn bind_count(&self) -> u64 {
        self.lock().bind_count
    }

    fn with_user(&self, username: &str, f: impl FnOnce(&mut UserRec)) {
        let mut s = self.lock();
        let u = s
            .users
            .iter_mut()
            .find(|u| u.username.eq_ignore_ascii_case(username))
            .unwrap_or_else(|| panic!("no user {username}"));
        f(u);
    }
}

fn user_dn(base: &str, username: &str) -> String {
    format!("cn={username},ou=people,{base}")
}

fn group_dn(base: &str, name: &str) -> String {
    format!("cn={name},ou=groups,{base}")
}

fn dir_user(s: &State, u: &UserRec) -> DirUser {
    DirUser {
        dn: user_dn(&s.base, &u.username),
        username: u.username.clone(),
        id: u.id.clone(),
    }
}

fn attr(name: &str, vals: &[&str]) -> (String, Vec<Vec<u8>>) {
    (
        name.to_string(),
        vals.iter().map(|v| v.as_bytes().to_vec()).collect(),
    )
}

impl State {
    /// The DN of the user a bind names, if any, with their record.
    pub fn user_by_dn(&self, dn: &str) -> Option<&UserRec> {
        let want = norm_dn(dn);
        self.users
            .iter()
            .find(|u| norm_dn(&user_dn(&self.base, &u.username)) == want)
    }

    /// Every entry, in a stable order.
    pub fn entries(&self) -> Vec<Entry> {
        let ad = self.profile == Profile::ActiveDirectory;
        let base = &self.base;
        let first_rdn_value = base
            .split(',')
            .next()
            .and_then(|r| r.split_once('='))
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default();
        let mut out = vec![Entry {
            dn: base.clone(),
            attrs: vec![
                attr(
                    "objectClass",
                    if ad {
                        &["top", "domain", "domainDNS"]
                    } else {
                        &["top", "dcObject", "organization"]
                    },
                ),
                attr("dc", &[&first_rdn_value]),
            ],
        }];
        for ou in ["people", "groups", "service"] {
            out.push(Entry {
                dn: format!("ou={ou},{base}"),
                attrs: vec![
                    attr("objectClass", &["top", "organizationalUnit"]),
                    attr("ou", &[ou]),
                ],
            });
        }
        // The service account: a plain user entry that is not under `ou=people`.
        let svc = UserRec {
            id: match self.profile {
                // Fixed; the AD one starts with a non-UTF-8 byte like every GUID here.
                Profile::ActiveDirectory => {
                    let mut g = *b"\x00halo-svc-guid!!";
                    g[0] = 0x80;
                    g.to_vec()
                }
                Profile::Generic => b"00000000-0000-4000-8000-00000000f5c0".to_vec(),
            },
            username: "halo-svc".into(),
            password: SERVICE_PASSWORD.into(),
            disabled: false,
        };
        out.push(self.user_entry(format!("cn=halo-svc,ou=service,{base}"), &svc));
        for u in &self.users {
            out.push(self.user_entry(user_dn(base, &u.username), u));
        }
        for g in &self.groups {
            let dn = group_dn(base, &g.name);
            let mut attrs = vec![
                attr(
                    "objectClass",
                    if ad {
                        &["top", "group"]
                    } else {
                        &["top", "groupOfNames"]
                    },
                ),
                attr("cn", &[&g.name]),
                (
                    "member".into(),
                    g.members.iter().map(|m| m.as_bytes().to_vec()).collect(),
                ),
            ];
            if ad {
                let parents = self.direct_groups_of(&dn);
                if !parents.is_empty() {
                    attrs.push(("memberOf".into(), parents));
                }
            }
            out.push(Entry { dn, attrs });
        }
        out
    }

    fn direct_groups_of(&self, dn: &str) -> Vec<Vec<u8>> {
        let want = norm_dn(dn);
        self.groups
            .iter()
            .filter(|g| g.members.iter().any(|m| norm_dn(m) == want))
            .map(|g| group_dn(&self.base, &g.name).into_bytes())
            .collect()
    }

    fn user_entry(&self, dn: String, u: &UserRec) -> Entry {
        let attrs = match self.profile {
            Profile::ActiveDirectory => {
                let upn = format!("{}@halo.test", u.username);
                let mut a = vec![
                    attr(
                        "objectClass",
                        &["top", "person", "organizationalPerson", "user"],
                    ),
                    attr("objectCategory", &["person"]),
                    attr("cn", &[&u.username]),
                    attr("sAMAccountName", &[&u.username]),
                    attr("userPrincipalName", &[&upn]),
                    ("objectGUID".into(), vec![u.id.clone()]),
                    attr(
                        "userAccountControl",
                        &[if u.disabled { "514" } else { "512" }],
                    ),
                ];
                let groups = self.direct_groups_of(&dn);
                if !groups.is_empty() {
                    a.push(("memberOf".into(), groups));
                }
                a
            }
            Profile::Generic => {
                let mut a = vec![
                    attr("objectClass", &["top", "person", "inetOrgPerson"]),
                    attr("cn", &[&u.username]),
                    attr("uid", &[&u.username]),
                    ("entryUUID".into(), vec![u.id.clone()]),
                ];
                if u.disabled {
                    a.push(attr("pwdAccountLockedTime", &["20250101000000Z"]));
                }
                a
            }
        };
        Entry { dn, attrs }
    }

    /// Normalised DNs of every transitive member of the group `dn`.
    pub fn member_closure(&self, dn: &str) -> std::collections::HashSet<String> {
        let mut seen_groups = std::collections::HashSet::new();
        let mut members = std::collections::HashSet::new();
        let mut todo = vec![norm_dn(dn)];
        while let Some(g) = todo.pop() {
            if !seen_groups.insert(g.clone()) {
                continue;
            }
            let Some(rec) = self
                .groups
                .iter()
                .find(|r| norm_dn(&group_dn(&self.base, &r.name)) == g)
            else {
                continue;
            };
            for m in &rec.members {
                let n = norm_dn(m);
                members.insert(n.clone());
                todo.push(n);
            }
        }
        members
    }

    pub fn is_group(&self, dn: &str) -> bool {
        let n = norm_dn(dn);
        self.groups
            .iter()
            .any(|r| norm_dn(&group_dn(&self.base, &r.name)) == n)
    }
}
