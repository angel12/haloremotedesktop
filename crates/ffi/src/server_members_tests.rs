//! Managing a shared vault's members end to end, against the in-process
//! server with three accounts: ada (who creates the vault and manages it),
//! bob and cy.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use halo_core_vault::{fingerprint, UserKeyPair, UserPublicKeys};
use halo_server_api::{ApiError, ErrorCode};
use halo_sync_http::ClientError;
use uuid::Uuid;

use crate::server_account::from_client;
use crate::server_members::{Step, VaultMembers};
use crate::server_testing::{eventually, Device, Harness};
use crate::{
    CredentialInput, CredentialScope, ErrorKind, FingerprintInfo, HaloCore, HaloError, KeyTrust,
    MemberRole, MembersInfo, SecretInput, ServerAccount, VaultEntry,
};

pub(crate) fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
    r.err().expect("expected an error").kind()
}

pub(crate) fn add_credential(core: &HaloCore, name: &str) -> String {
    core.create_credential(CredentialInput {
        name: name.into(),
        username: "root".into(),
        domain: None,
        secret: SecretInput::Password {
            password: "hunter2".into(),
        },
    })
    .unwrap()
}

pub(crate) fn credential_names(core: &HaloCore) -> Vec<String> {
    core.credentials()
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect()
}

pub(crate) struct Trio {
    pub(crate) h: Harness,
    pub(crate) entry: VaultEntry,
    pub(crate) ada: Arc<ServerAccount>,
    pub(crate) bob: Arc<ServerAccount>,
    pub(crate) cy: Arc<ServerAccount>,
    pub(crate) bob_user: halo_server::testing::TestUser,
    pub(crate) cy_user: halo_server::testing::TestUser,
    /// The refresh token bob signed in with (before any rotation).
    pub(crate) bob_token: String,
    /// The refresh token cy signed in with (before any rotation).
    pub(crate) cy_token: String,
    pub(crate) d_ada: Device,
    pub(crate) d_bob: Device,
    pub(crate) d_cy: Device,
    pub(crate) ada_core: Arc<HaloCore>,
    /// Ada's members screen.
    pub(crate) m: Arc<VaultMembers>,
    pub(crate) root: String,
    pub(crate) db: String,
}

pub(crate) fn account_of(
    h: &Harness,
    user: &halo_server::testing::TestUser,
    device: &Device,
) -> Arc<ServerAccount> {
    let account = h.sign_in_as(user, device).account;
    account.setup_key_pair("pw".into()).unwrap();
    account
}

/// Ada's vault "Team" with two credentials; bob and cy have key pairs.
pub(crate) fn trio() -> Trio {
    let h = Harness::new();
    let (bob_u, cy_u) = (h.add_user("bob"), h.add_user("cy"));
    let (d_ada, d_bob, d_cy) = (
        Device::new("Mac"),
        Device::new("Bob's Mac"),
        Device::new("Cy's Mac"),
    );
    let ada = account_of(&h, &h.user, &d_ada);
    // Rotations don't start by themselves here, so a test can look at what a
    // change leaves behind; `server_rotation_tests` lets them run.
    ada.follow().pause_rotations(true);
    let bob_signed = h.sign_in_as(&bob_u, &d_bob);
    let bob_token = bob_signed.refresh_token.clone();
    let bob = bob_signed.account;
    bob.setup_key_pair("pw".into()).unwrap();
    let cy_signed = h.sign_in_as(&cy_u, &d_cy);
    let cy_token = cy_signed.refresh_token.clone();
    let cy = cy_signed.account;
    cy.setup_key_pair("pw".into()).unwrap();
    let entry = ada.create_vault("Team".into()).unwrap();
    let ada_core = d_ada.registry.core(entry.id.clone()).unwrap();
    let root = add_credential(&ada_core, "root login");
    let db = add_credential(&ada_core, "db login");
    let m = ada.vault_members(entry.id.clone()).unwrap();
    Trio {
        h,
        entry,
        ada,
        bob,
        cy,
        bob_user: bob_u,
        cy_user: cy_u,
        bob_token,
        cy_token,
        d_ada,
        d_bob,
        d_cy,
        ada_core,
        m,
        root,
        db,
    }
}

impl Trio {
    pub(crate) fn id(account: &ServerAccount) -> String {
        account.user_id().to_string()
    }

    /// Ada looks the person up and adds them.
    pub(crate) fn add(
        &self,
        who: &ServerAccount,
        role: MemberRole,
        scope: CredentialScope,
    ) -> Result<(), HaloError> {
        let name = if who.user_id() == self.bob.user_id() {
            "bob"
        } else {
            "cy"
        };
        self.m.search_users(name.into())?;
        self.m.add(Self::id(who), role, scope)
    }

    pub(crate) fn info(&self) -> MembersInfo {
        self.m.list().unwrap()
    }

    pub(crate) fn member(&self, who: &ServerAccount) -> Option<crate::MemberInfo> {
        let id = Self::id(who);
        self.info().members.into_iter().find(|m| m.user_id == id)
    }

    pub(crate) fn log_len(&self) -> usize {
        self.ada_core.stored_trust().unwrap().log.len()
    }

    /// The person attaches the vault and waits for its records.
    pub(crate) fn attach(
        &self,
        who: &ServerAccount,
        device: &Device,
        names: &[&str],
    ) -> (VaultEntry, Arc<HaloCore>) {
        let entry = who.attach_vault(self.entry.id.clone()).unwrap();
        let core = device.registry.core(entry.id.clone()).unwrap();
        eventually("the records arrived", || credential_names(&core) == names);
        (entry, core)
    }
}

pub(crate) fn all() -> CredentialScope {
    CredentialScope::All
}

pub(crate) fn selected(ids: &[&String]) -> CredentialScope {
    CredentialScope::Selected {
        credential_ids: ids.iter().map(|s| (*s).clone()).collect(),
    }
}

#[test]
fn searching_pins_people_and_leaves_out_the_searcher() {
    let t = trio();
    assert!(t.m.search_users("  ".into()).unwrap().is_empty());
    assert!(
        t.m.search_users("a".into()).unwrap().is_empty(),
        "ada is not offered to ada"
    );
    let found = t.m.search_users("B".into()).unwrap();
    assert_eq!(found.len(), 1);
    let bob = &found[0];
    assert_eq!((bob.username.as_str(), bob.trust), ("bob", KeyTrust::New));
    assert_eq!(bob.user_id, Trio::id(&t.bob));
    assert_eq!(bob.fingerprint.digits.split(' ').count(), 6);
    assert!(bob
        .fingerprint
        .qr_payload
        .starts_with(&format!("halo-fp:{}:", bob.user_id)));
    // Pinned on first sight, unverified, with the name for later messages.
    let pin = t.ada.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
    assert!(!pin.verified);
    assert_eq!(pin.username.as_deref(), Some("bob"));
    // The same keys again are still "New" until compared.
    assert_eq!(
        t.m.search_users("bo".into()).unwrap()[0].trust,
        KeyTrust::New
    );
    // My own fingerprint is the one others see for me.
    let mine = t.m.my_fingerprint();
    assert_eq!(mine.digits.split(' ').count(), 6);
    assert!(mine.qr_payload.contains(&Trio::id(&t.ada)));
}

#[test]
fn a_viewer_is_added_listed_verified_and_cannot_manage() {
    let t = trio();
    let before = t.info();
    assert_eq!(before.my_role, MemberRole::Manager);
    assert_eq!(before.members.len(), 1);
    assert!(before.members[0].is_me && before.members[0].trust == KeyTrust::Verified);
    assert!(!before.rotation_due && !before.rotating);

    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    assert_eq!(
        kind(t.add(&t.bob, MemberRole::Editor, all())),
        ErrorKind::Invalid
    );
    let info = t.info();
    assert_eq!(info.members.len(), 2);
    let bob = t.member(&t.bob).unwrap();
    assert_eq!(
        (
            bob.username.as_str(),
            bob.role,
            &bob.scope,
            bob.trust,
            bob.is_me,
            bob.departed
        ),
        (
            "bob",
            MemberRole::Viewer,
            &CredentialScope::All,
            KeyTrust::New,
            false,
            false
        )
    );
    assert!(!info.rotation_due);

    // Bob opens the vault (verifying the log with ada's entry) and reads it.
    let (entry, core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_m = t.bob.vault_members(entry.id).unwrap();
    let theirs = bob_m.list().unwrap();
    assert_eq!(theirs.my_role, MemberRole::Viewer);
    assert_eq!(theirs.members.len(), 2);
    assert!(theirs
        .members
        .iter()
        .any(|m| m.is_me && m.username == "bob"));
    assert!(core.status().unwrap().unreadable == 0);
    // A Viewer can't manage anyone.
    let cy_id = Trio::id(&t.cy);
    bob_m.search_users("cy".into()).unwrap();
    assert_eq!(
        kind(bob_m.add(cy_id.clone(), MemberRole::Viewer, all())),
        ErrorKind::NotAllowed
    );
    assert_eq!(kind(bob_m.remove(Trio::id(&t.ada))), ErrorKind::NotAllowed);
    assert_eq!(
        kind(bob_m.change(Trio::id(&t.ada), MemberRole::Viewer, all())),
        ErrorKind::NotAllowed
    );
    assert_eq!(t.log_len(), 2);

    // Verifying: a QR of bob's own key marks him; another key doesn't.
    let bobs_qr = bob_m.my_fingerprint().qr_payload;
    let other = fingerprint(&UserKeyPair::generate().public()).qr_payload(t.bob.user_id());
    assert!(!t.m.verify_qr(other).unwrap());
    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::New);
    let stranger = fingerprint(&UserKeyPair::generate().public()).qr_payload(Uuid::new_v4());
    assert!(!t.m.verify_qr(stranger).unwrap());
    assert_eq!(kind(t.m.verify_qr("nonsense".into())), ErrorKind::Invalid);
    assert!(t.m.verify_qr(bobs_qr).unwrap());
    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::Verified);
    // Marking by hand, and for someone this device never saw.
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let shown = t.member(&t.cy).unwrap().fingerprint;
    t.m.mark_verified(Trio::id(&t.cy), shown.clone()).unwrap();
    assert_eq!(t.member(&t.cy).unwrap().trust, KeyTrust::Verified);
    assert_eq!(
        kind(t.m.mark_verified("nope".into(), shown.clone())),
        ErrorKind::NotFound
    );
    let nobody = Uuid::new_v4();
    let unknown = FingerprintInfo {
        qr_payload: fingerprint(&UserKeyPair::generate().public()).qr_payload(nobody),
        ..shown.clone()
    };
    assert_eq!(
        kind(t.m.mark_verified(nobody.to_string(), unknown)),
        ErrorKind::NotFound
    );
    // Another person's fingerprint can't vouch for this one.
    assert_eq!(
        kind(t.m.mark_verified(Trio::id(&t.bob), shown)),
        ErrorKind::Invalid
    );
}

/// An approved key reset can move the pin while the Verify page is open. The
/// page still shows the old fingerprint, so its button must not vouch for
/// the new key nobody compared.
#[test]
fn marking_verified_vouches_only_for_the_fingerprint_shown() {
    let t = trio();
    let pins = t.ada.pins().unwrap();
    // Pinned here only: no background sync touches this pin.
    let person = Uuid::new_v4();
    let public = |keys: &UserPublicKeys| halo_vault_log::PublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    };
    let info = |keys: &UserPublicKeys| {
        let fp = fingerprint(keys);
        FingerprintInfo {
            digits: fp.display(),
            qr_payload: fp.qr_payload(person),
        }
    };
    let original = UserKeyPair::generate().public();
    let reset = UserKeyPair::generate().public();
    pins.observe_all(
        &BTreeMap::from([(person, public(&original))]),
        &HashMap::from([(person, "dee".to_owned())]),
    )
    .unwrap();
    pins.move_pin(person, &public(&reset), 123).unwrap();

    let stale =
        t.m.mark_verified(person.to_string(), info(&original))
            .unwrap_err();
    // Not `KeyChanged`: the apps would say to remove them.
    assert_eq!(stale.kind(), ErrorKind::Invalid);
    assert!(stale.to_string().contains("dee's fingerprint changed"));
    assert!(!pins.get(person).unwrap().unwrap().verified);

    // Comparing the new fingerprint does verify them.
    t.m.mark_verified(person.to_string(), info(&reset)).unwrap();
    assert!(pins.get(person).unwrap().unwrap().verified);
}

#[test]
fn a_selected_scope_holds_only_the_chosen_credentials_and_sharing_edits_it() {
    let t = trio();
    let choices = t.m.credentials().unwrap();
    assert_eq!(
        choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["db login", "root login"]
    );
    assert_eq!(choices[1].id, t.root);

    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root, &t.root]))
        .unwrap();
    let cy = t.member(&t.cy).unwrap();
    assert_eq!(cy.scope, selected(&[&t.root]));
    // Cy's vault holds one credential: the server never serves the other.
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
    assert_eq!(
        t.m.credential_sharing(t.root.clone()).unwrap(),
        [Trio::id(&t.cy)]
    );
    assert!(t.m.credential_sharing(t.db.clone()).unwrap().is_empty());

    // Sharing the other one grants cy its key; the next unlock reads both.
    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy), Trio::id(&t.ada)])
        .unwrap();
    assert_eq!(
        t.m.credential_sharing(t.db.clone()).unwrap(),
        [Trio::id(&t.cy)]
    );
    let mut both = vec![t.root.clone(), t.db.clone()];
    both.sort();
    match t.member(&t.cy).unwrap().scope {
        CredentialScope::Selected { mut credential_ids } => {
            credential_ids.sort();
            assert_eq!(credential_ids, both);
        }
        other => panic!("{other:?}"),
    }
    assert!(!t.info().rotation_due);
    // A device that attaches now gets both keys with its grant. (The first
    // device follows the widening by itself: server_rotation_tests.)
    let d_cy2 = Device::new("Cy's iPhone");
    let cy2 = t.h.sign_in_as(&t.cy_user, &d_cy2).account;
    cy2.unlock_key_pair("pw".into()).unwrap();
    let second = cy2.attach_vault(t.entry.id.clone()).unwrap();
    let second_core = d_cy2.registry.core(second.id).unwrap();
    eventually("the second device reads both", || {
        credential_names(&second_core) == ["db login", "root login"]
    });
    // Sharing again is a no-op: no new entry.
    let len = t.log_len();
    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    assert_eq!(t.log_len(), len);

    // Dropping one narrows cy's scope, which makes a rotation due.
    t.m.set_credential_sharing(t.root.clone(), vec![]).unwrap();
    assert_eq!(t.member(&t.cy).unwrap().scope, selected(&[&t.db]));
    assert!(t.info().rotation_due);
    // Dropping the last one leaves scope None.
    t.m.set_credential_sharing(t.db.clone(), vec![]).unwrap();
    assert_eq!(t.member(&t.cy).unwrap().scope, CredentialScope::None);

    // A member with no scope can be given one credential.
    t.m.set_credential_sharing(t.root.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    assert_eq!(t.member(&t.cy).unwrap().scope, selected(&[&t.root]));

    // Strangers and unknown credentials are refused.
    assert_eq!(
        kind(t.m.set_credential_sharing(t.root.clone(), vec![Trio::id(&t.bob)])),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(t.m.set_credential_sharing(Uuid::new_v4().to_string(), vec![])),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(t.add(
            &t.bob,
            MemberRole::Viewer,
            selected(&[&Uuid::new_v4().to_string()])
        )),
        ErrorKind::Invalid
    );
    assert_eq!(
        t.m.credential_sharing("nope".into()).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn a_deleted_credential_stays_in_a_selected_scope_and_later_changes_still_work() {
    let t = trio();
    let web = add_credential(&t.ada_core, "web login");
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root, &t.db]))
        .unwrap();
    // Root is deleted while cy holds it.
    t.ada_core.delete_credential(t.root.clone()).unwrap();
    eventually("the deletion reached the server", || {
        t.ada_core.clone().sync().status().unwrap().pending == 0
    });

    // Sharing another credential with cy, and unsharing one, still work: the
    // deleted id stays in the scope with a key nobody uses.
    t.m.set_credential_sharing(web.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    let mut held = [t.root.clone(), t.db.clone(), web.clone()];
    held.sort();
    assert_eq!(
        t.member(&t.cy).unwrap().scope,
        selected(&held.iter().collect::<Vec<_>>())
    );
    t.m.set_credential_sharing(t.db.clone(), vec![]).unwrap();
    let mut held = [t.root.clone(), web.clone()];
    held.sort();
    assert_eq!(
        t.member(&t.cy).unwrap().scope,
        selected(&held.iter().collect::<Vec<_>>())
    );
    // Cy's grant checks out against the log, and opens what is shared.
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["web login"]);
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
    // A credential that isn't the vault's is still refused.
    assert_eq!(
        kind(t.m.change(
            Trio::id(&t.cy),
            MemberRole::Editor,
            selected(&[&t.root, &web, &Uuid::new_v4().to_string()])
        )),
        ErrorKind::Invalid
    );
}

/// A Manager's device that hasn't pulled a credential yet must not mistake it
/// for a deleted one: editing a member's scope there keeps the credential's
/// real key, so the member can still read it.
#[test]
fn a_device_that_has_not_pulled_a_shared_credential_keeps_its_key() {
    let t = trio();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    // Ada's phone holds the vault, then stops syncing it (stale).
    let phone = Device::new("Ada's iPhone");
    let ada2 = t.h.sign_in_as(&t.h.user, &phone).account;
    ada2.unlock_key_pair("pw".into()).unwrap();
    let phone_entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
    let phone_core = phone.registry.core(phone_entry.id.clone()).unwrap();
    eventually("the phone has everything", || {
        credential_names(&phone_core) == ["db login", "root login"]
    });
    let vault = phone_core.header_vault_id().unwrap();
    ada2.with_driver(|d| d.remove_vault(vault)).unwrap();

    // On the Mac ada adds a credential and shares it with cy.
    let web = add_credential(&t.ada_core, "web login");
    eventually("the credential reached the server", || {
        t.ada_core.clone().sync().status().unwrap().pending == 0
    });
    t.m.set_credential_sharing(web.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    assert_eq!(
        credential_names(&phone_core),
        ["db login", "root login"],
        "the phone hasn't pulled it"
    );

    // On the phone ada shares another credential with cy.
    let m2 = ada2.vault_members(phone_entry.id.clone()).unwrap();
    m2.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    let mut held = [t.root.clone(), t.db.clone(), web.clone()];
    held.sort();
    assert_eq!(
        t.member(&t.cy).unwrap().scope,
        selected(&held.iter().collect::<Vec<_>>())
    );
    // Cy still reads the one the phone hadn't pulled.
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login", "web login"]);
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
}

#[test]
fn roles_and_scopes_change_and_the_last_manager_stays() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let bob_id = Trio::id(&t.bob);
    t.m.change(bob_id.clone(), MemberRole::Editor, all())
        .unwrap();
    assert_eq!(t.member(&t.bob).unwrap().role, MemberRole::Editor);
    // Asking for what is already so posts nothing.
    let len = t.log_len();
    t.m.change(bob_id.clone(), MemberRole::Editor, all())
        .unwrap();
    assert_eq!(t.log_len(), len);
    // A Manager always holds everything.
    t.m.change(bob_id.clone(), MemberRole::Manager, CredentialScope::None)
        .unwrap();
    let bob = t.member(&t.bob).unwrap();
    assert_eq!(
        (bob.role, bob.scope),
        (MemberRole::Manager, CredentialScope::All)
    );
    // A role change alone needs no rotation; narrowing the scope does.
    t.m.change(bob_id.clone(), MemberRole::Viewer, all())
        .unwrap();
    assert!(!t.info().rotation_due);
    t.m.change(bob_id.clone(), MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    assert!(t.info().rotation_due);
    t.m.change(bob_id.clone(), MemberRole::Viewer, all())
        .unwrap();
    assert_eq!(t.member(&t.bob).unwrap().scope, CredentialScope::All);

    // Ada is the only Manager: she can't demote herself, leave or be removed.
    let ada_id = Trio::id(&t.ada);
    assert_eq!(
        kind(t.m.change(ada_id.clone(), MemberRole::Editor, all())),
        ErrorKind::LastManager
    );
    assert_eq!(kind(t.m.leave()), ErrorKind::LastManager);
    assert_eq!(kind(t.m.remove(ada_id)), ErrorKind::Invalid);
    // Not a member, nor an id.
    assert_eq!(
        kind(t.m.change(Trio::id(&t.cy), MemberRole::Viewer, all())),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(t.m.change("x".into(), MemberRole::Viewer, all())),
        ErrorKind::NotFound
    );
    // With a second Manager she can step down.
    t.m.change(bob_id, MemberRole::Manager, all()).unwrap();
    t.m.change(Trio::id(&t.ada), MemberRole::Editor, all())
        .unwrap();
    assert_eq!(t.m.list().unwrap().my_role, MemberRole::Editor);
}

#[test]
fn removing_and_leaving_end_membership() {
    let t = trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    let cy_m = t.cy.vault_members(cy_entry.id.clone()).unwrap();
    assert_eq!(t.info().members.len(), 3);

    t.m.remove(Trio::id(&t.bob)).unwrap();
    assert!(t.member(&t.bob).is_none());
    assert!(t.info().rotation_due);
    assert_eq!(kind(t.m.remove(Trio::id(&t.bob))), ErrorKind::NotFound);
    assert_eq!(kind(t.m.remove(Trio::id(&t.ada))), ErrorKind::Invalid);

    // A member leaves with their own signed removal.
    cy_m.leave().unwrap();
    assert_eq!(t.info().members.len(), 1);
    eventually("cy was told the vault is gone", || {
        t.d_cy.listener.gone.lock().unwrap().contains(&cy_entry.id)
    });
    assert!(t.info().members[0].is_me);
}

#[test]
fn a_changed_key_refuses_to_add_and_to_verify() {
    let t = trio();
    // This device pinned other keys for cy earlier.
    let other = UserKeyPair::generate().public();
    let seen = BTreeMap::from([(
        t.cy.user_id(),
        halo_vault_log::PublicKeys {
            x25519: other.x25519,
            ed25519: other.ed25519,
        },
    )]);
    t.ada
        .pins()
        .unwrap()
        .observe_all(&seen, &HashMap::from([(t.cy.user_id(), "cy".to_owned())]))
        .unwrap();
    assert_eq!(
        t.m.search_users("cy".into()).unwrap()[0].trust,
        KeyTrust::KeyChanged
    );

    let err =
        t.m.add(Trio::id(&t.cy), MemberRole::Viewer, all())
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::KeyChanged);
    assert!(err.to_string().contains("cy"), "{err}");
    assert_eq!(t.log_len(), 1, "nothing was signed");
    assert!(t.member(&t.cy).is_none());
    assert_eq!(
        kind(t.m.mark_verified(
            Trio::id(&t.cy),
            t.m.search_users("cy".into()).unwrap().remove(0).fingerprint
        )),
        ErrorKind::KeyChanged
    );
    // Even a scan of cy's real key doesn't verify the pinned one.
    let real = t.cy.keys_copy().unwrap().public();
    assert!(!t
        .m
        .verify_qr(fingerprint(&real).qr_payload(t.cy.user_id()))
        .unwrap());
    // Someone never looked up can't be added either.
    assert_eq!(
        kind(t.m.add(Uuid::new_v4().to_string(), MemberRole::Viewer, all())),
        ErrorKind::Invalid
    );
}

#[test]
fn a_changed_key_of_a_member_shows_in_the_list_and_blocks_changes() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    // Bob's pinned keys on this device are replaced behind the app's back.
    let mut file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(t.d_ada.dir.path().join("pins.json")).unwrap())
            .unwrap();
    let account = t.ada.account_id();
    let bob_pin = &mut file["accounts"][account.as_str()][Trio::id(&t.bob)];
    bob_pin["x25519"] = serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
    std::fs::write(
        t.d_ada.dir.path().join("pins.json"),
        serde_json::to_vec(&file).unwrap(),
    )
    .unwrap();
    // Bob never signed an entry, so the vault stays open and shows the warning.
    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::KeyChanged);
    assert_eq!(
        kind(t.m.change(Trio::id(&t.bob), MemberRole::Editor, all())),
        ErrorKind::KeyChanged
    );
    // Removing them is the way out.
    t.m.remove(Trio::id(&t.bob)).unwrap();
}

#[test]
fn sharing_retry_preserves_a_concurrent_demotion() {
    let t = trio();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let db = Uuid::parse_str(&t.db).unwrap();
    let calls = Cell::new(0);
    t.m.mutate(|fresh| {
        let step = t.m.sharing_step(fresh, t.cy.user_id(), db, true)?;
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            t.m.change(Trio::id(&t.cy), MemberRole::Viewer, selected(&[&t.root]))
                .unwrap();
        }
        Ok(step)
    })
    .unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(t.member(&t.cy).unwrap().role, MemberRole::Viewer);
    assert_eq!(
        t.m.credential_sharing(t.db.clone()).unwrap(),
        [Trio::id(&t.cy)]
    );
}

#[test]
fn a_log_conflict_is_retried_once() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (bob, cy) = (Trio::id(&t.bob), t.cy.user_id());
    let all_scope = halo_vault_log::Scope::All;

    // Another Manager appends between our fetch and our post: the stale
    // entry is refused (log_conflict) and rebuilt from a fresh fetch.
    let calls = Cell::new(0);
    let posted =
        t.m.mutate(|fresh| {
            calls.set(calls.get() + 1);
            let step =
                t.m.change_step(fresh, cy, halo_vault_log::Role::Editor, &all_scope)?;
            if calls.get() == 1 {
                t.m.change(bob.clone(), MemberRole::Editor, all()).unwrap();
            }
            Ok(step)
        })
        .unwrap();
    assert!(posted);
    assert_eq!(calls.get(), 2);
    assert_eq!(t.member(&t.cy).unwrap().role, MemberRole::Editor);
    assert_eq!(t.member(&t.bob).unwrap().role, MemberRole::Editor);

    // Twice in a row is reported, retryable.
    let calls = Cell::new(0);
    let err =
        t.m.mutate(|fresh| {
            calls.set(calls.get() + 1);
            let step =
                t.m.change_step(fresh, cy, halo_vault_log::Role::Viewer, &all_scope)?;
            let role = if calls.get() % 2 == 1 {
                MemberRole::Viewer
            } else {
                MemberRole::Editor
            };
            t.m.change(bob.clone(), role, all()).unwrap();
            Ok(step)
        })
        .unwrap_err();
    assert_eq!(calls.get(), 2);
    assert_eq!(err.kind(), ErrorKind::Unexpected);
    assert!(matches!(
        err,
        HaloError::Failed {
            retryable: true,
            ..
        }
    ));
    // A step with nothing to do posts nothing.
    assert!(!t.m.mutate(|_| Ok(Step::Nothing)).unwrap());
}

#[test]
fn a_locked_vault_or_account_cannot_manage_members() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    t.ada_core.lock();
    assert_eq!(kind(t.m.list()), ErrorKind::Locked);
    assert_eq!(kind(t.m.credentials()), ErrorKind::Locked);
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    assert_eq!(t.m.list().unwrap().members.len(), 2);
    assert_eq!(
        kind(t.ada.vault_members("nope".into())),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(t.bob.vault_members(t.entry.id.clone())),
        ErrorKind::NotFound
    );
    t.ada.lock_key_pair();
    assert!(t.ada.vault_members(t.entry.id.clone()).is_err());
}

#[test]
fn server_refusals_have_their_own_kinds() {
    let api = |code| ClientError::Api {
        status: 409,
        error: ApiError::new(code, "no"),
    };
    let map = |code| from_client(api(code), "host").kind();
    assert_eq!(map(ErrorCode::Forbidden), ErrorKind::NotAllowed);
    assert_eq!(map(ErrorCode::LastManager), ErrorKind::LastManager);
    assert_eq!(map(ErrorCode::KeyMismatch), ErrorKind::KeyChanged);
    assert_eq!(map(ErrorCode::RotationRequired), ErrorKind::Invalid);
    assert_eq!(map(ErrorCode::NotAMember), ErrorKind::NotFound);
    let conflict = from_client(api(ErrorCode::LogConflict), "host");
    assert!(matches!(
        conflict,
        HaloError::Failed {
            kind: ErrorKind::Unexpected,
            retryable: true,
            ..
        }
    ));
}

#[test]
fn the_members_screen_fetches_and_stores_under_the_key_lock() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let m = t.m.clone();
    let vault = t.ada_core.header_vault_id().unwrap();
    let info =
        crate::server_rotation_tests::waits_for_the_key_lock(&t.ada, vault, move || m.list())
            .unwrap();
    assert_eq!(info.members.len(), 2);
}

/// A grant that widened is first seen by the members screen when the device
/// didn't hear of the change live: the screen adopts the wider keys and the
/// pull starts over, or the credential hidden before would never arrive.
#[test]
fn a_widening_seen_first_by_list_pulls_the_hidden_credential() {
    let t = trio();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    let private = t.cy.keys_copy().unwrap().private_bytes().to_vec();
    // The device isn't listening while ada shares the other credential.
    t.cy.sign_out_locally_for_tests();
    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy)])
        .unwrap();
    t.cy.resume(t.cy_token.clone(), Some(private)).unwrap();
    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 1);
    assert_eq!(credential_names(&cy_core), ["root login"]);

    let screen = t.cy.vault_members(entry.id).unwrap();
    assert_eq!(screen.list().unwrap().my_role, MemberRole::Editor);
    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 2);
    eventually("the hidden credential is pulled", || {
        credential_names(&cy_core) == ["db login", "root login"]
    });
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
}

#[test]
fn the_vault_list_says_who_shared_a_vault_and_what_is_known_of_them() {
    let t = trio();
    let ada_id = Trio::id(&t.ada);
    // Nothing shared yet: bob sees no vaults, and ada's own vault names no sharer.
    t.bob.unlock_key_pair("pw".into()).unwrap();
    assert!(t.bob.list_vaults().unwrap().is_empty());
    let own = t.ada.list_vaults().unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(
        (
            own[0].shared_by.clone(),
            own[0].shared_by_id.clone(),
            own[0].shared_by_trust
        ),
        (None, None, None)
    );

    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    let listed = t.bob.list_vaults().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].entry_id, None);
    assert_eq!(listed[0].shared_by.as_deref(), Some("ada"));
    assert_eq!(listed[0].shared_by_id.as_deref(), Some(ada_id.as_str()));
    assert_eq!(
        listed[0].shared_by_trust, None,
        "nothing looks verified before the vault is added"
    );

    // Once the vault is on this device it isn't "shared" any more in the list.
    t.bob.attach_vault(t.entry.id.clone()).unwrap();
    let after = t.bob.list_vaults().unwrap();
    assert!(after[0].entry_id.is_some());
    assert_eq!(after[0].shared_by, None);
}

#[test]
fn the_sharer_is_whoever_signed_my_add_not_always_the_creator() {
    let t = trio();
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let bob_entry = t.bob.attach_vault(t.entry.id.clone()).unwrap();
    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
    bob_m.search_users("cy".into()).unwrap();
    bob_m
        .add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    t.cy.unlock_key_pair("pw".into()).unwrap();
    let listed = t.cy.list_vaults().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].shared_by.as_deref(), Some("bob"));
    assert_eq!(
        listed[0].shared_by_id.as_deref(),
        Some(Trio::id(&t.bob).as_str())
    );
}

fn fake_keys(byte: u8) -> halo_vault_log::PublicKeys {
    halo_vault_log::PublicKeys {
        x25519: [byte; 32],
        ed25519: [byte.wrapping_add(1); 32],
    }
}

fn pin_ada_as(t: &Trio, name: &str, keys: halo_vault_log::PublicKeys) {
    let mut seen = BTreeMap::new();
    seen.insert(t.ada.user_id(), keys);
    let mut names = HashMap::new();
    names.insert(t.ada.user_id(), name.to_owned());
    t.bob.pins().unwrap().observe_all(&seen, &names).unwrap();
}

#[test]
fn a_verified_sharer_shows_no_trust_before_the_vault_is_added() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    t.bob.unlock_key_pair("pw".into()).unwrap();
    pin_ada_as(&t, "ada-as-pinned", fake_keys(1));
    t.bob
        .pins()
        .unwrap()
        .set_verified(t.ada.user_id(), true)
        .unwrap();
    let listed = t.bob.list_vaults().unwrap();
    assert_eq!(
        listed[0].shared_by.as_deref(),
        Some("ada-as-pinned"),
        "the pinned name wins over the server's"
    );
    assert_eq!(
        listed[0].shared_by_trust, None,
        "verified is never shown here"
    );
}

#[test]
fn a_changed_pin_of_the_sharer_is_a_key_changed_warning() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    t.bob.unlock_key_pair("pw".into()).unwrap();
    pin_ada_as(&t, "ada", fake_keys(1));
    pin_ada_as(&t, "ada", fake_keys(7));
    let listed = t.bob.list_vaults().unwrap();
    assert_eq!(listed[0].shared_by.as_deref(), Some("ada"));
    assert_eq!(listed[0].shared_by_trust, Some(KeyTrust::KeyChanged));
}

#[test]
fn the_sharer_falls_back_to_the_creator_without_a_log_and_to_nobody_on_a_bad_one() {
    use crate::server_trust::pick_sharer;
    use halo_server_api::Blob;
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    let (ada, bob) = (t.ada.user_id(), t.bob.user_id());
    let vault: Uuid = t.entry.id.parse().unwrap();
    let log = t
        .bob
        .call(|api, access| async move { api.log(&access, vault, None).await })
        .unwrap()
        .entries;
    assert_eq!(pick_sharer(bob, ada, Some(log.clone())), Some(ada));
    // The creator signed the genesis only, so a user without an entry falls back to them too.
    let cy = t.cy.user_id();
    assert_eq!(pick_sharer(cy, ada, Some(log)), Some(ada));
    // The log couldn't be fetched: the creator, from the vault summary.
    assert_eq!(pick_sharer(bob, ada, None), Some(ada));
    // Bytes that aren't entries say nothing.
    assert_eq!(pick_sharer(bob, ada, Some(vec![Blob(vec![1, 2, 3])])), None);
}
