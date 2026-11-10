//! Roles and credential scopes on `/changes` and pushes (spec §2): a
//! Manager (`ada`), an Editor holding one credential (`bea`) and a Viewer
//! with scope None (`cy`).

mod common;

use common::shared::{grant_keys, Account};
use halo_server::testing::TestServer;
use halo_server_api::{Blob, ChangesResponse, PushRequest, PushResponse, PushResult, RecordIn};
use halo_vault_log::{Role, Scope};
use uuid::Uuid;

struct World {
    server: TestServer,
    vault: Uuid,
    /// The credential `bea` holds, and one she doesn't.
    held: Uuid,
    other: Uuid,
    ada: Account,
    bea: Account,
    cy: Account,
}

async fn world() -> World {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bea = Account::new(&server, "bea").await;
    let cy = Account::new(&server, "cy").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    let (held, other) = (Uuid::new_v4(), Uuid::new_v4());
    let scope = Scope::Selected(vec![held]);
    ada.append_ok(
        vault,
        ada.add_body(vault, &bea, Role::Editor, scope),
        Some(grant_keys(bea.id(), false, &[held])),
    )
    .await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &cy, Role::Viewer, Scope::None),
        Some(grant_keys(cy.id(), false, &[])),
    )
    .await;
    World {
        server,
        vault,
        held,
        other,
        ada,
        bea,
        cy,
    }
}

fn rec(id: impl ToString, rtype: &str, base_seq: u64) -> RecordIn {
    RecordIn {
        id: id.to_string(),
        rtype: rtype.into(),
        schema: 1,
        base_seq,
        envelope: Blob(vec![9; 8]),
        deleted: false,
        key_id: u32::from(rtype != "overlay"),
    }
}

fn tomb(id: impl ToString, rtype: &str, base_seq: u64) -> RecordIn {
    RecordIn {
        deleted: true,
        envelope: Blob::default(),
        ..rec(id, rtype, base_seq)
    }
}

impl World {
    async fn push(&self, who: &Account, records: Vec<RecordIn>) -> Vec<PushResult> {
        let resp = who
            .post(
                &format!("/vaults/{}/records", self.vault),
                &PushRequest { records },
            )
            .await;
        assert_eq!(resp.status(), 200);
        resp.json::<PushResponse>().await.unwrap().results
    }

    /// Pushes one record and returns its result.
    async fn push1(&self, who: &Account, record: RecordIn) -> PushResult {
        self.push(who, vec![record]).await.remove(0)
    }

    async fn changes(&self, who: &Account, query: &str) -> ChangesResponse {
        let resp = who
            .get(&format!("/vaults/{}/changes{query}", self.vault))
            .await;
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap()
    }

    /// The ids of everything `who` is served, following `more`.
    async fn visible(&self, who: &Account, limit: u32) -> (Vec<String>, u64) {
        let (mut cursor, mut ids) = (0, Vec::new());
        for _ in 0..100 {
            let page = self
                .changes(who, &format!("?cursor={cursor}&limit={limit}"))
                .await;
            assert!(page.next_cursor > cursor || !page.more, "stalled");
            ids.extend(page.records.iter().map(|r| r.id.clone()));
            cursor = page.next_cursor;
            if !page.more {
                return (ids, cursor);
            }
        }
        panic!("paging did not end");
    }

    async fn set_key_id(&self, key_id: u32) {
        let vault = self.vault;
        self.server
            .state
            .db()
            .run(move |conn| halo_server::store::set_vault_key_id(conn, vault, key_id))
            .await
            .unwrap();
    }
}

fn ok(result: &PushResult) -> bool {
    matches!(result, PushResult::Ok { .. })
}

fn forbidden(id: impl ToString) -> PushResult {
    PushResult::Forbidden { id: id.to_string() }
}

#[tokio::test]
async fn reads_are_filtered_by_scope_and_overlay_owner() {
    let w = world().await;
    let (held, other) = (w.held.to_string(), w.other.to_string());
    let pushed = w
        .push(
            &w.ada,
            vec![
                rec(&other, "credential", 0),
                rec(&held, "credential", 0),
                rec("n", "node", 0),
                rec("ada-o", "overlay", 0),
            ],
        )
        .await;
    assert!(pushed.iter().all(ok), "{pushed:?}");
    assert!(ok(&w.push1(&w.bea, rec("bea-o", "overlay", 0)).await));
    assert!(ok(&w.push1(&w.cy, rec("cy-o", "overlay", 0)).await));

    let (ids, cursor) = w.visible(&w.ada, 100).await;
    assert_eq!(ids, [other.as_str(), held.as_str(), "n", "ada-o"]);
    assert_eq!(cursor, 6);
    let (ids, cursor) = w.visible(&w.bea, 100).await;
    assert_eq!(ids, [held.as_str(), "n", "bea-o"]);
    assert_eq!(cursor, 6);
    let (ids, cursor) = w.visible(&w.cy, 100).await;
    assert_eq!(ids, ["n", "cy-o"]);
    assert_eq!(cursor, 6);
    // Every member sees the same head.
    for who in [&w.ada, &w.bea, &w.cy] {
        assert_eq!(w.changes(who, "").await.head, 6);
    }
}

#[tokio::test]
async fn paging_through_mostly_filtered_records_always_finishes() {
    let w = world().await;
    let mut batch: Vec<RecordIn> = (0..30)
        .map(|_| rec(Uuid::new_v4(), "credential", 0))
        .collect();
    batch.push(rec("n", "node", 0));
    assert!(w.push(&w.ada, batch).await.iter().all(ok));
    for limit in [1, 2, 50] {
        let (ids, cursor) = w.visible(&w.cy, limit).await;
        assert_eq!(ids, ["n"], "limit {limit}");
        assert_eq!(cursor, 31);
    }
    // One request skips all the hidden records to reach the visible one.
    let page = w.changes(&w.cy, "?cursor=0&limit=1").await;
    assert_eq!(
        (page.records.len(), page.next_cursor, page.more),
        (1, 31, false)
    );
    let page = w.changes(&w.cy, "?cursor=31").await;
    assert_eq!(
        (page.records.len(), page.next_cursor, page.more),
        (0, 31, false)
    );
}

#[tokio::test]
async fn viewers_create_trust_records_and_overlays_only() {
    let w = world().await;
    for rtype in ["known_host", "pinned_cert", "insecure_ack"] {
        let id = format!("t-{rtype}");
        let created = w.push1(&w.cy, rec(&id, rtype, 0)).await;
        let PushResult::Ok { seq, .. } = created else {
            panic!("{created:?}")
        };
        // Replacing or deleting needs an Editor.
        assert_eq!(w.push1(&w.cy, rec(&id, rtype, seq)).await, forbidden(&id));
        assert_eq!(w.push1(&w.cy, tomb(&id, rtype, seq)).await, forbidden(&id));
        assert!(ok(&w.push1(&w.bea, rec(&id, rtype, seq)).await));
    }
    for rtype in [
        "node",
        "credential",
        "vault_settings",
        "vault_header",
        "mystery",
    ] {
        let id = Uuid::new_v4();
        assert_eq!(w.push1(&w.cy, rec(id, rtype, 0)).await, forbidden(id));
    }
    assert!(ok(&w.push1(&w.cy, rec("o", "overlay", 0)).await));
    // A mixed batch is judged record by record.
    let results = w
        .push(&w.cy, vec![rec("n", "node", 0), rec("t", "known_host", 0)])
        .await;
    assert_eq!(results[0], forbidden("n"));
    assert!(ok(&results[1]));
    // Forbidden writes wrote nothing.
    assert_eq!(w.changes(&w.ada, "").await.records.len(), 3 + 1);
}

#[tokio::test]
async fn editors_write_everything_but_settings_header_and_unknown_types() {
    let w = world().await;
    let (held, other) = (w.held.to_string(), w.other.to_string());
    for rtype in ["node", "known_host", "pinned_cert", "insecure_ack"] {
        let id = format!("e-{rtype}");
        let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec(&id, rtype, 0)).await else {
            panic!()
        };
        assert!(ok(&w.push1(&w.bea, rec(&id, rtype, seq)).await));
        assert!(ok(&w.push1(&w.bea, tomb(&id, rtype, seq + 1)).await));
    }
    for rtype in ["vault_settings", "vault_header", "mystery"] {
        assert_eq!(
            w.push1(&w.bea, rec(rtype, rtype, 0)).await,
            forbidden(rtype)
        );
    }
    // The Manager writes them, and an Editor can't replace or delete them.
    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec("settings", "vault_settings", 0)).await
    else {
        panic!()
    };
    assert_eq!(
        w.push1(&w.bea, rec("settings", "vault_settings", seq))
            .await,
        forbidden("settings")
    );
    assert_eq!(
        w.push1(&w.bea, tomb("settings", "vault_settings", seq))
            .await,
        forbidden("settings")
    );

    // Credentials: create and delete need scope All; edit needs the id in scope.
    assert_eq!(
        w.push1(&w.bea, rec(&held, "credential", 0)).await,
        forbidden(&held),
        "creating, even one she holds the key of"
    );
    let PushResult::Ok { seq: held_seq, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await
    else {
        panic!()
    };
    let PushResult::Ok { seq: other_seq, .. } = w.push1(&w.ada, rec(&other, "credential", 0)).await
    else {
        panic!()
    };
    assert!(ok(&w
        .push1(&w.bea, rec(&held, "credential", held_seq))
        .await));
    assert_eq!(
        w.push1(&w.bea, rec(&other, "credential", other_seq)).await,
        forbidden(&other)
    );
    assert_eq!(
        w.push1(&w.bea, tomb(&held, "credential", held_seq + 2))
            .await,
        forbidden(&held)
    );
    // A stale edit of a credential she can't read doesn't leak it either.
    assert_eq!(
        w.push1(&w.bea, rec(&other, "credential", 0)).await,
        forbidden(&other)
    );
}

#[tokio::test]
async fn an_editor_with_scope_all_creates_and_deletes_credentials() {
    let w = world().await;
    let id = Uuid::new_v4();
    w.ada
        .append_ok(
            w.vault,
            Account::change_body(w.vault, w.bea.id(), Role::Editor, Scope::All),
            Some(grant_keys(w.bea.id(), true, &[])),
        )
        .await;
    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec(id, "credential", 0)).await else {
        panic!()
    };
    assert!(ok(&w.push1(&w.bea, tomb(id, "credential", seq)).await));
}

#[tokio::test]
async fn managers_write_everything() {
    let w = world().await;
    for rtype in [
        "node",
        "credential",
        "known_host",
        "vault_settings",
        "vault_header",
        "mystery",
    ] {
        let id = Uuid::new_v4();
        let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(id, rtype, 0)).await else {
            panic!("{rtype}")
        };
        assert!(ok(&w.push1(&w.ada, rec(id, rtype, seq)).await), "{rtype}");
        assert!(
            ok(&w.push1(&w.ada, tomb(id, rtype, seq + 1)).await),
            "{rtype}"
        );
    }
}

#[tokio::test]
async fn a_delete_is_judged_by_the_record_it_deletes() {
    let w = world().await;
    let held = w.held.to_string();
    let PushResult::Ok { seq: node, .. } = w.push1(&w.ada, rec("n", "node", 0)).await else {
        panic!()
    };
    let PushResult::Ok { seq: cred, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await
    else {
        panic!()
    };
    let PushResult::Ok { seq: settings, .. } = w.push1(&w.ada, rec("s", "vault_settings", 0)).await
    else {
        panic!()
    };
    // Mislabelled tombstones.
    assert_eq!(
        w.push1(&w.cy, tomb("n", "known_host", node)).await,
        forbidden("n")
    );
    assert_eq!(
        w.push1(&w.cy, tomb("n", "overlay", node)).await,
        forbidden("n")
    );
    assert_eq!(
        w.push1(&w.bea, tomb(&held, "node", cred)).await,
        forbidden(&held)
    );
    assert_eq!(
        w.push1(&w.bea, tomb("s", "node", settings)).await,
        forbidden("s")
    );
    // Honest or not, an Editor may delete a node.
    let result = w.push1(&w.bea, tomb("n", "known_host", node)).await;
    assert!(ok(&result), "{result:?}");
    // The tombstone kept the node type, so everyone still gets it.
    let page = w.changes(&w.cy, "").await;
    let n = page.records.iter().find(|r| r.id == "n").unwrap();
    assert_eq!((n.rtype.as_str(), n.deleted), ("node", true));
}

#[tokio::test]
async fn overlays_belong_to_their_owner_and_never_leak_in_conflicts() {
    let w = world().await;
    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec("o", "overlay", 0)).await else {
        panic!()
    };
    // Another member, a Manager included, gets `forbidden`: not a conflict
    // carrying the owner's envelope, nor an overwrite.
    for who in [&w.cy, &w.ada] {
        assert_eq!(w.push1(who, rec("o", "overlay", 0)).await, forbidden("o"));
        assert_eq!(w.push1(who, rec("o", "overlay", seq)).await, forbidden("o"));
        assert_eq!(
            w.push1(who, tomb("o", "overlay", seq)).await,
            forbidden("o")
        );
        assert_eq!(w.push1(who, rec("o", "node", seq)).await, forbidden("o"));
    }
    // The owner's stale write is an ordinary conflict.
    assert!(matches!(
        w.push1(&w.bea, rec("o", "overlay", 0)).await,
        PushResult::Conflict { .. }
    ));
    assert!(ok(&w.push1(&w.bea, rec("o", "overlay", seq)).await));
    // An overlay's key_id is 0.
    for key_id in [1, 2] {
        let record = RecordIn {
            key_id,
            ..rec("o2", "overlay", 0)
        };
        assert_eq!(w.push1(&w.bea, record).await, forbidden("o2"));
    }
    assert!(w.cy.vaults().await.vaults.len() == 1);
    assert!(w.visible(&w.cy, 10).await.0.is_empty());
}

#[tokio::test]
async fn a_tombstone_cannot_be_retyped_to_hide_a_delete() {
    let w = world().await;
    let held = w.held.to_string();
    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await else {
        panic!()
    };
    let PushResult::Ok { seq: tomb_seq, .. } =
        w.push1(&w.ada, tomb(&held, "credential", seq)).await
    else {
        panic!()
    };
    // A Viewer and an Editor can't turn the tombstone into a live record of
    // another type; others would then never see the delete.
    for who in [&w.cy, &w.bea] {
        for rtype in ["overlay", "node", "known_host"] {
            assert_eq!(
                w.push1(who, rec(&held, rtype, tomb_seq)).await,
                forbidden(&held),
                "{rtype}"
            );
        }
    }
    // The tombstone is intact for every member who may read it.
    for who in [&w.ada, &w.bea] {
        let page = w.changes(who, "").await;
        let r = page.records.iter().find(|r| r.id == held).unwrap();
        assert_eq!((r.rtype.as_str(), r.deleted), ("credential", true));
    }
    // A Manager may still re-type it, but not into an overlay.
    assert_eq!(
        w.push1(&w.ada, rec(&held, "overlay", tomb_seq)).await,
        forbidden(&held)
    );
    assert!(ok(&w.push1(&w.ada, rec(&held, "node", tomb_seq)).await));
}

#[tokio::test]
async fn overlay_ids_are_not_reusable_across_owners_or_kinds() {
    let w = world().await;
    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec("o", "overlay", 0)).await else {
        panic!()
    };
    let PushResult::Ok { seq: tomb_seq, .. } = w.push1(&w.bea, tomb("o", "overlay", seq)).await
    else {
        panic!()
    };
    // Another member's overlay tombstone, even for a Manager.
    for who in [&w.cy, &w.ada] {
        assert_eq!(
            w.push1(who, rec("o", "overlay", tomb_seq)).await,
            forbidden("o")
        );
        assert_eq!(
            w.push1(who, rec("o", "node", tomb_seq)).await,
            forbidden("o")
        );
    }
    // Nor does the owner turn it into another kind of record.
    assert_eq!(
        w.push1(&w.bea, rec("o", "node", tomb_seq)).await,
        forbidden("o")
    );
    // The owner may reuse it as an overlay.
    assert!(ok(&w.push1(&w.bea, rec("o", "overlay", tomb_seq)).await));
    // An overlay over a live non-overlay record is refused for everyone.
    let PushResult::Ok { seq: n, .. } = w.push1(&w.ada, rec("n", "node", 0)).await else {
        panic!()
    };
    for who in [&w.ada, &w.bea, &w.cy] {
        assert_eq!(w.push1(who, rec("n", "overlay", n)).await, forbidden("n"));
    }
}

#[tokio::test]
async fn conflicts_on_unreadable_records_do_not_leak_the_server_copy() {
    let w = world().await;
    let other = w.other.to_string();
    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(&other, "credential", 0)).await else {
        panic!()
    };
    for who in [&w.bea, &w.cy] {
        for base in [0, seq + 5] {
            assert_eq!(
                w.push1(who, rec(&other, "credential", base)).await,
                forbidden(&other)
            );
        }
    }
    // A reader of the record still gets the ordinary conflict.
    let result = w.push1(&w.ada, rec(&other, "credential", 0)).await;
    assert!(matches!(result, PushResult::Conflict { .. }), "{result:?}");
}

#[tokio::test]
async fn key_ids_must_match_the_vaults() {
    let w = world().await;
    w.set_key_id(2).await;
    let at = |id: &str, key_id: u32| RecordIn {
        key_id,
        ..rec(id, "node", 0)
    };
    assert!(ok(&w.push1(&w.ada, at("a", 2)).await));
    assert_eq!(
        w.push1(&w.ada, at("b", 1)).await,
        PushResult::StaleKey {
            id: "b".into(),
            key_id: 2
        }
    );
    assert_eq!(
        w.push1(&w.ada, at("c", 0)).await,
        PushResult::StaleKey {
            id: "c".into(),
            key_id: 2
        }
    );
    assert_eq!(w.push1(&w.ada, at("d", 3)).await, forbidden("d"));
    // Roles are judged first, so a Viewer's stale node is plain forbidden.
    assert_eq!(w.push1(&w.cy, at("e", 1)).await, forbidden("e"));
    // Overlays are exempt.
    assert!(ok(&w.push1(&w.cy, rec("o", "overlay", 0)).await));
    // Stale and fresh records in one batch.
    let results = w.push(&w.bea, vec![at("f", 1), at("g", 2)]).await;
    assert!(matches!(results[0], PushResult::StaleKey { key_id: 2, .. }));
    assert!(ok(&results[1]));
}

#[tokio::test]
async fn a_non_member_gets_not_found() {
    let w = world().await;
    let outsider = Account::new(&w.server, "dee").await;
    let resp = outsider
        .post(
            &format!("/vaults/{}/records", w.vault),
            &PushRequest {
                records: vec![rec("n", "node", 0)],
            },
        )
        .await;
    assert_eq!(resp.status(), 404);
    assert_eq!(
        outsider
            .get(&format!("/vaults/{}/changes", w.vault))
            .await
            .status(),
        404
    );
}
