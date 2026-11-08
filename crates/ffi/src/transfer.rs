//! Copying and moving nodes between two vaults (multiple-vaults spec 3.5).
//!
//! The work is three steps that never hold two core locks at once:
//! 1. read the target's tree and trust records (a snapshot),
//! 2. plan the copy from the source: fresh ids, credentials copied once and
//!    re-linked, inherited values pinned, trust records picked,
//! 3. write the plan to the target in one store transaction.
//!
//! A move then trashes the originals in the source, only after step 3 committed.
//! If the target changes between steps 1 and 3 the pinned values come from
//! the older snapshot; sort keys and the parent are checked again in step 3.

use std::collections::{BTreeMap, HashMap, HashSet};

use halo_core_model::{
    key_between, pin_inherited, CredRef, Credential, InsecureAck, KnownHost, Node, NodeKind,
    PinnedCert, Tree,
};
use halo_core_store::NewRecord;
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{check_parent, parse_id, sibling_keys};

/// A vault's trust records.
struct Trust {
    known_hosts: Vec<KnownHost>,
    pinned_certs: Vec<PinnedCert>,
    insecure_acks: Vec<InsecureAck>,
}

/// What step 1 reads from the target.
struct TargetView {
    tree: Tree,
    trust: Trust,
}

/// What step 2 hands to step 3.
struct Plan {
    /// The selected nodes after dropping those inside another selected node, in
    /// the order given. The ids are the source's.
    old_top: Vec<Uuid>,
    /// Every new node; the new top-level nodes first, in selection order.
    nodes: Vec<Node>,
    top: Vec<Uuid>,
    credentials: Vec<Credential>,
    known_hosts: Vec<KnownHost>,
    pinned_certs: Vec<PinnedCert>,
    insecure_acks: Vec<InsecureAck>,
}

/// Every credential reference a node holds, for re-linking.
fn credential_refs(node: &mut Node) -> Vec<&mut CredRef> {
    match &mut node.kind {
        NodeKind::Host(h) => std::iter::once(&mut h.credential)
            .chain(h.endpoints.values_mut().map(|e| &mut e.credential))
            .collect(),
        NodeKind::Folder(f) => {
            let d = &mut f.defaults;
            vec![
                &mut d.credential,
                &mut d.rdp.credential,
                &mut d.ssh.credential,
                &mut d.vnc.credential,
                &mut d.screen_sharing.credential,
                &mut d.proxmox.credential,
                &mut d.pikvm.credential,
            ]
        }
    }
}

/// `id` and its live descendants, parents before children, in display order.
fn live_subtree(tree: &Tree, id: Uuid) -> Vec<Uuid> {
    let mut out = vec![id];
    let mut i = 0;
    while i < out.len() {
        let current = out[i];
        i += 1;
        out.extend(tree.children(Some(current)).into_iter().map(|n| n.id));
    }
    out
}

fn plan_copy(
    src: &Tree,
    src_credentials: &BTreeMap<Uuid, Credential>,
    src_trust: &Trust,
    ids: &[Uuid],
    dst: &TargetView,
    to_parent: Option<Uuid>,
) -> Result<Plan, HaloError> {
    let mut selected = Vec::new();
    for id in ids {
        if !src.is_live(*id) {
            return Err(HaloError::not_found());
        }
        if !selected.contains(id) {
            selected.push(*id);
        }
    }
    if selected.is_empty() {
        return Err(HaloError::invalid("Choose something to copy."));
    }
    // A node inside another selected node comes along with it.
    let old_top: Vec<Uuid> = selected
        .iter()
        .copied()
        .filter(|id| !src.ancestors(*id).iter().any(|a| selected.contains(&a.id)))
        .collect();

    let mut new_ids: HashMap<Uuid, Uuid> = HashMap::new();
    let mut order = Vec::new();
    for top in &old_top {
        for id in live_subtree(src, *top) {
            new_ids.insert(id, Uuid::new_v4());
            order.push(id);
        }
    }

    // The addresses the copies connect to, for their trust records.
    let mut endpoints: HashSet<(String, u16, halo_core_model::Protocol)> = HashSet::new();
    for id in &order {
        if let Some(host) = src.get(*id).and_then(Node::as_host) {
            for ep in host.endpoints.keys() {
                if let Ok(effective) = src.resolve(*id, *ep) {
                    endpoints.insert((
                        KnownHost::normalize_host(&effective.address.value),
                        effective.port.value,
                        effective.protocol,
                    ));
                }
            }
        }
    }

    let mut nodes = Vec::with_capacity(order.len());
    for id in &order {
        let mut node = src.get(*id).cloned().ok_or_else(HaloError::not_found)?;
        if old_top.contains(id) {
            let old_parent = node.parent_id;
            pin_inherited(&mut node, src, old_parent, &dst.tree, to_parent);
            node.parent_id = to_parent;
        } else {
            node.parent_id = node.parent_id.and_then(|p| new_ids.get(&p).copied());
        }
        node.id = new_ids[id];
        node.deleted_at = None;
        if let NodeKind::Host(h) = &mut node.kind {
            let mut fresh = BTreeMap::new();
            let mut renamed = HashMap::new();
            for (old, mut ep) in std::mem::take(&mut h.endpoints) {
                ep.id = Uuid::new_v4();
                renamed.insert(old, ep.id);
                fresh.insert(ep.id, ep);
            }
            h.endpoints = fresh;
            h.default_endpoint = h.default_endpoint.and_then(|d| renamed.get(&d).copied());
        }
        nodes.push(node);
    }

    // Each credential in use is copied once, whoever uses it.
    let mut copied: HashMap<Uuid, Uuid> = HashMap::new();
    let mut credentials = Vec::new();
    for node in &mut nodes {
        for reference in credential_refs(node) {
            let CredRef::Saved(old) = *reference else {
                continue;
            };
            let Some(source) = src_credentials.get(&old) else {
                // Missing or unreadable in the source: don't leave a dangling
                // id in the target; have the copy ask at connect instead.
                *reference = CredRef::Prompt;
                continue;
            };
            let fresh = *copied.entry(old).or_insert_with(|| {
                let mut copy = source.clone();
                copy.id = Uuid::new_v4();
                credentials.push(copy.clone());
                copy.id
            });
            *reference = CredRef::Saved(fresh);
        }
    }

    // Trust for those addresses, where the target has none yet.
    let mut known_hosts: Vec<KnownHost> = Vec::new();
    for k in &src_trust.known_hosts {
        let wanted = endpoints.iter().any(|(h, p, _)| k.matches(h, *p));
        let lacking = !dst
            .trust
            .known_hosts
            .iter()
            .any(|d| d.matches(&k.host, k.port))
            && !known_hosts.iter().any(|d| d.matches(&k.host, k.port));
        if wanted && lacking {
            known_hosts.push(KnownHost {
                id: Uuid::new_v4(),
                ..k.clone()
            });
        }
    }
    let mut pinned_certs: Vec<PinnedCert> = Vec::new();
    for c in &src_trust.pinned_certs {
        let wanted = endpoints.iter().any(|(h, p, pr)| c.matches(h, *p, *pr));
        let lacking = !dst
            .trust
            .pinned_certs
            .iter()
            .chain(&pinned_certs)
            .any(|d| d.matches(&c.host, c.port, c.protocol));
        if wanted && lacking {
            pinned_certs.push(PinnedCert {
                id: Uuid::new_v4(),
                ..c.clone()
            });
        }
    }
    let mut insecure_acks: Vec<InsecureAck> = Vec::new();
    for a in &src_trust.insecure_acks {
        let wanted = endpoints.iter().any(|(h, p, _)| a.matches(h, *p, a.kind));
        let lacking = !dst
            .trust
            .insecure_acks
            .iter()
            .chain(&insecure_acks)
            .any(|d| d.matches(&a.host, a.port, a.kind));
        if wanted && lacking {
            insecure_acks.push(InsecureAck {
                id: Uuid::new_v4(),
                ..a.clone()
            });
        }
    }

    let top = old_top.iter().map(|id| new_ids[id]).collect();
    Ok(Plan {
        old_top,
        nodes,
        top,
        credentials,
        known_hosts,
        pinned_certs,
        insecure_acks,
    })
}

/// Step 3: writes the plan to `target` in one transaction. Returns the new
/// top-level ids.
fn apply_plan(
    target: &HaloCore,
    mut plan: Plan,
    to_parent: Option<Uuid>,
) -> Result<Vec<String>, HaloError> {
    target.write(move |repo, tree, credentials, now| {
        check_parent(tree, to_parent)?;
        // New keys after the parent's last child, in selection order.
        let mut last = sibling_keys(tree, to_parent, &[]).pop().map(|s| s.1);
        for id in &plan.top {
            let key = key_between(last.as_deref(), None)
                .map_err(|e| HaloError::unexpected(&e.to_string()))?;
            if let Some(node) = plan.nodes.iter_mut().find(|n| n.id == *id) {
                node.sort_key = key.clone();
            }
            last = Some(key);
        }
        let mut records: Vec<NewRecord<'_>> = Vec::new();
        records.extend(plan.nodes.iter().map(NewRecord::Node));
        records.extend(plan.credentials.iter().map(NewRecord::Credential));
        records.extend(plan.known_hosts.iter().map(NewRecord::KnownHost));
        records.extend(plan.pinned_certs.iter().map(NewRecord::PinnedCert));
        records.extend(plan.insecure_acks.iter().map(NewRecord::InsecureAck));
        repo.save_batch(&records, now)
            .map_err(HaloError::from_repo)?;
        drop(records);
        let changed: Vec<String> = plan.nodes.iter().map(|n| n.id.to_string()).collect();
        let had_credentials = !plan.credentials.is_empty();
        for node in plan.nodes {
            tree.upsert(node);
        }
        for credential in plan.credentials {
            credentials.insert(credential.id, credential);
        }
        let top = plan.top.iter().map(Uuid::to_string).collect();
        Ok((
            top,
            ChangeSet {
                nodes: changed,
                structure: true,
                credentials: had_credentials,
                ..ChangeSet::default()
            },
        ))
    })
}

fn named_locked(e: HaloError, name: &str) -> HaloError {
    if e.kind() == ErrorKind::Locked {
        HaloError::new(
            ErrorKind::Locked,
            format!("Unlock \u{201c}{name}\u{201d} first."),
            false,
        )
    } else {
        e
    }
}

/// A vault taking part, with the name to show in errors.
pub(crate) struct Side<'a> {
    pub core: &'a HaloCore,
    pub name: &'a str,
}

fn load_trust(repo: &mut halo_core_store::Repository, now: i64) -> Result<Trust, HaloError> {
    Ok(Trust {
        known_hosts: repo.load_known_hosts(now).map_err(HaloError::from_repo)?,
        pinned_certs: repo.load_pinned_certs(now).map_err(HaloError::from_repo)?,
        insecure_acks: repo.load_insecure_acks(now).map_err(HaloError::from_repo)?,
    })
}

/// Copies `node_ids` (and what they carry) from `from` under `to_parent` in
/// `to`; with `trash_source`, then moves the originals to `from`'s Trash.
/// Returns the new top-level ids and whether the originals were trashed
/// (always false for a copy). A failure trashing the originals after the copy
/// committed is not an error: retrying would duplicate the copies.
pub(crate) fn transfer(
    from: Side<'_>,
    node_ids: &[String],
    to: Side<'_>,
    to_parent: Option<&str>,
    trash_source: bool,
) -> Result<(Vec<String>, bool), HaloError> {
    let ids = node_ids
        .iter()
        .map(|s| parse_id(s))
        .collect::<Result<Vec<_>, _>>()?;
    let to_parent = to_parent.map(parse_id).transpose()?;
    // Name a locked vault before doing anything.
    for side in [&from, &to] {
        if side.core.state() != crate::halo_core::VaultState::Unlocked {
            return Err(named_locked(HaloError::locked(), side.name));
        }
    }
    let target = to
        .core
        .with_unlocked(|repo, tree, _, now| {
            check_parent(tree, to_parent)?;
            Ok(TargetView {
                tree: tree.clone(),
                trust: load_trust(repo, now)?,
            })
        })
        .map_err(|e| named_locked(e, to.name))?;
    let plan = from
        .core
        .with_unlocked(|repo, tree, credentials, now| {
            let trust = load_trust(repo, now)?;
            plan_copy(tree, credentials, &trust, &ids, &target, to_parent)
        })
        .map_err(|e| named_locked(e, from.name))?;
    let old_top: Vec<String> = plan.old_top.iter().map(Uuid::to_string).collect();
    let new_ids = apply_plan(to.core, plan, to_parent).map_err(|e| named_locked(e, to.name))?;
    // The copy is committed; whatever happens to the source from here on is
    // reported in the outcome, never as an error that invites a retry.
    let source_trashed = trash_source && from.core.trash_nodes(old_top).is_ok();
    Ok((new_ids, source_trashed))
}
