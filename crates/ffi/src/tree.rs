use std::collections::HashSet;

use halo_core_model::{key_between, Endpoint, Node, NodeKind, Protocol, ProtocolSettings, Tree};
use halo_core_store::{Repository, RTYPE_NODE};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NodeKindTag {
    Folder,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum ProtocolTag {
    Rdp,
    Ssh,
    Vnc,
    ScreenSharing,
    Proxmox,
    PiKvm,
}

impl From<Protocol> for ProtocolTag {
    fn from(p: Protocol) -> Self {
        match p {
            Protocol::Rdp => Self::Rdp,
            Protocol::Ssh => Self::Ssh,
            Protocol::Vnc => Self::Vnc,
            Protocol::ScreenSharing => Self::ScreenSharing,
            Protocol::Proxmox => Self::Proxmox,
            Protocol::PiKvm => Self::PiKvm,
        }
    }
}

impl From<ProtocolTag> for Protocol {
    fn from(p: ProtocolTag) -> Self {
        match p {
            ProtocolTag::Rdp => Self::Rdp,
            ProtocolTag::Ssh => Self::Ssh,
            ProtocolTag::Vnc => Self::Vnc,
            ProtocolTag::ScreenSharing => Self::ScreenSharing,
            ProtocolTag::Proxmox => Self::Proxmox,
            ProtocolTag::PiKvm => Self::PiKvm,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EndpointRow {
    pub id: String,
    pub protocol: ProtocolTag,
    pub label: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NodeRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: NodeKindTag,
    pub name: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub address: Option<String>,
    pub protocols: Vec<ProtocolTag>,
    pub endpoints: Vec<EndpointRow>,
    pub has_children: bool,
    pub favorite: bool,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SearchHit {
    pub row: NodeRow,
    /// Ancestor folder names, root first.
    pub path: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Position {
    Start,
    End,
    Before { id: String },
    After { id: String },
}

pub(crate) fn parse_id(s: &str) -> Result<Uuid, HaloError> {
    Uuid::parse_str(s).map_err(|_| HaloError::invalid("That item id isn't valid."))
}

fn parse_ids(ids: &[String]) -> Result<Vec<Uuid>, HaloError> {
    ids.iter().map(|s| parse_id(s)).collect()
}

fn opt_id(s: Option<String>) -> Result<Option<Uuid>, HaloError> {
    s.as_deref().map(parse_id).transpose()
}

pub(crate) fn clean(text: &str, empty_message: &str) -> Result<String, HaloError> {
    let t = text.trim();
    if t.is_empty() {
        Err(HaloError::invalid(empty_message))
    } else {
        Ok(t.to_owned())
    }
}

pub(crate) fn row(tree: &Tree, node: &Node) -> NodeRow {
    let (kind, address, protocols, endpoints) = match &node.kind {
        NodeKind::Folder(_) => (NodeKindTag::Folder, None, Vec::new(), Vec::new()),
        NodeKind::Host(h) => {
            let mut protocols: Vec<ProtocolTag> =
                h.endpoints.values().map(|e| e.protocol().into()).collect();
            protocols.sort();
            protocols.dedup();
            let endpoints = h
                .endpoints
                .values()
                .map(|e| EndpointRow {
                    id: e.id.to_string(),
                    protocol: e.protocol().into(),
                    label: e.label.clone(),
                    is_default: h.default_endpoint == Some(e.id),
                })
                .collect();
            (
                NodeKindTag::Host,
                Some(h.address.clone()),
                protocols,
                endpoints,
            )
        }
    };
    NodeRow {
        id: node.id.to_string(),
        parent_id: node.parent_id.map(|p| p.to_string()),
        kind,
        name: node.name.clone(),
        icon: node.icon.clone(),
        color: node.color.clone(),
        address,
        protocols,
        endpoints,
        has_children: !tree.children(Some(node.id)).is_empty(),
        favorite: node.favorite,
        deleted: node.deleted_at.is_some(),
    }
}

fn path_names(tree: &Tree, id: Uuid) -> Vec<String> {
    tree.ancestors(id)
        .iter()
        .rev()
        .map(|n| n.name.clone())
        .collect()
}

fn matches(node: &Node, query: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(query);
    has(&node.name)
        || has(&node.notes)
        || node.tags.iter().any(|t| has(t))
        || node.as_host().is_some_and(|h| has(&h.address))
}

pub(crate) fn save(repo: &mut Repository, node: &Node, now: i64) -> Result<(), HaloError> {
    repo.save_node(node, now).map_err(HaloError::from_repo)
}

/// Clones the node, applies `f`, persists it, then updates the tree.
pub(crate) fn update_node(
    repo: &mut Repository,
    tree: &mut Tree,
    id: Uuid,
    now: i64,
    f: impl FnOnce(&mut Node) -> Result<(), HaloError>,
) -> Result<(), HaloError> {
    let mut node = tree.get(id).cloned().ok_or_else(HaloError::not_found)?;
    f(&mut node)?;
    save(repo, &node, now)?;
    tree.upsert(node);
    Ok(())
}

pub(crate) fn check_parent(tree: &Tree, parent: Option<Uuid>) -> Result<(), HaloError> {
    if let Some(p) = parent {
        let node = tree.get(p).ok_or_else(HaloError::not_found)?;
        if !node.is_folder() {
            return Err(HaloError::invalid("Items can only go inside folders."));
        }
        if !tree.is_live(p) {
            return Err(HaloError::invalid("That folder is in the Trash."));
        }
    }
    Ok(())
}

pub(crate) fn sibling_keys(
    tree: &Tree,
    parent: Option<Uuid>,
    exclude: &[Uuid],
) -> Vec<(Uuid, String)> {
    tree.children(parent)
        .into_iter()
        .filter(|n| !exclude.contains(&n.id))
        .map(|n| (n.id, n.sort_key.clone()))
        .collect()
}

/// Sort keys for `count` consecutive new items at `position` among ordered `siblings`.
fn keys_at(
    siblings: &[(Uuid, String)],
    position: &Position,
    count: usize,
) -> Result<Vec<String>, HaloError> {
    let anchor = |id: &str| -> Result<usize, HaloError> {
        let id = parse_id(id)?;
        siblings
            .iter()
            .position(|s| s.0 == id)
            .ok_or_else(|| HaloError::invalid("The position anchor isn't in that folder."))
    };
    let (mut before, after): (Option<String>, Option<String>) = match position {
        Position::Start => (None, siblings.first().map(|s| s.1.clone())),
        Position::End => (siblings.last().map(|s| s.1.clone()), None),
        Position::Before { id } => {
            let i = anchor(id)?;
            (
                i.checked_sub(1).map(|j| siblings[j].1.clone()),
                Some(siblings[i].1.clone()),
            )
        }
        Position::After { id } => {
            let i = anchor(id)?;
            (
                Some(siblings[i].1.clone()),
                siblings.get(i + 1).map(|s| s.1.clone()),
            )
        }
    };
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let key = key_between(before.as_deref(), after.as_deref())
            .map_err(|e| HaloError::unexpected(&e.to_string()))?;
        before = Some(key.clone());
        keys.push(key);
    }
    Ok(keys)
}

/// `NotFound` unless every id names a node, so a batch fails before its first write.
fn require_all(tree: &Tree, ids: &[Uuid]) -> Result<(), HaloError> {
    for id in ids {
        tree.get(*id).ok_or_else(HaloError::not_found)?;
    }
    Ok(())
}

/// Whether `id` can stay under its parent once every node in `batch` is
/// restored: its parent exists, and walking up, a node in the batch is reached
/// before any node still in the Trash. A batch node never stays in the Trash
/// (it is restored in place or moved to the root), so it counts as live.
fn restored_parent_ok(tree: &Tree, id: Uuid, batch: &HashSet<Uuid>) -> bool {
    let Some(parent) = tree.get(id).and_then(|n| n.parent_id) else {
        return true;
    };
    if tree.get(parent).is_none() {
        return false;
    }
    for a in tree.ancestors(id) {
        if batch.contains(&a.id) {
            return true;
        }
        if a.deleted_at.is_some() {
            return false;
        }
    }
    true
}

fn changed(ids: &[Uuid], structure: bool) -> ChangeSet {
    ChangeSet {
        nodes: ids.iter().map(Uuid::to_string).collect(),
        structure,
        ..ChangeSet::default()
    }
}

#[uniffi::export]
impl HaloCore {
    pub fn children(&self, parent: Option<String>) -> Result<Vec<NodeRow>, HaloError> {
        let parent = opt_id(parent)?;
        self.read(|tree, _| {
            Ok(tree
                .children(parent)
                .into_iter()
                .map(|n| row(tree, n))
                .collect())
        })
    }

    pub fn orphans(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| Ok(tree.orphans().into_iter().map(|n| row(tree, n)).collect()))
    }

    pub fn favorites(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| {
            Ok(tree
                .favorites()
                .into_iter()
                .filter(|n| tree.is_live(n.id))
                .map(|n| row(tree, n))
                .collect())
        })
    }

    pub fn trash(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| Ok(tree.trashed().into_iter().map(|n| row(tree, n)).collect()))
    }

    /// Case-insensitive match on name, address, tags and notes of live nodes.
    pub fn search(&self, text: String) -> Result<Vec<SearchHit>, HaloError> {
        let query = text.trim().to_lowercase();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|tree, _| {
            let mut hits: Vec<SearchHit> = tree
                .iter()
                .filter(|n| tree.is_live(n.id) && matches(n, &query))
                .map(|n| SearchHit {
                    row: row(tree, n),
                    path: path_names(tree, n.id),
                })
                .collect();
            hits.sort_by(|a, b| {
                a.row
                    .name
                    .to_lowercase()
                    .cmp(&b.row.name.to_lowercase())
                    .then(a.row.id.cmp(&b.row.id))
            });
            Ok(hits)
        })
    }

    /// One node's row by id, including a node in the Trash (`deleted` is then true).
    pub fn node(&self, id: String) -> Result<NodeRow, HaloError> {
        let id = parse_id(&id)?;
        self.read(|tree, _| {
            let node = tree.get(id).ok_or_else(HaloError::not_found)?;
            Ok(row(tree, node))
        })
    }

    pub fn path(&self, id: String) -> Result<Vec<String>, HaloError> {
        let id = parse_id(&id)?;
        self.read(|tree, _| {
            tree.get(id).ok_or_else(HaloError::not_found)?;
            Ok(path_names(tree, id))
        })
    }

    pub fn create_folder(
        &self,
        parent: Option<String>,
        name: String,
        position: Position,
    ) -> Result<String, HaloError> {
        let parent = opt_id(parent)?;
        let name = clean(&name, "Enter a name.")?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            let key = keys_at(&sibling_keys(tree, parent, &[]), &position, 1)?.remove(0);
            let node = Node::new_folder(name, parent, key);
            save(repo, &node, now)?;
            let id = node.id;
            tree.upsert(node);
            Ok((id.to_string(), changed(&[id], true)))
        })
    }

    pub fn create_host(
        &self,
        parent: Option<String>,
        name: String,
        address: String,
        protocols: Vec<ProtocolTag>,
        position: Position,
    ) -> Result<String, HaloError> {
        let parent = opt_id(parent)?;
        let name = clean(&name, "Enter a name.")?;
        let address = clean(&address, "Enter an address.")?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            let key = keys_at(&sibling_keys(tree, parent, &[]), &position, 1)?.remove(0);
            let mut node = Node::new_host(name, parent, key, address);
            let mut seen = Vec::new();
            if let Some(host) = node.as_host_mut() {
                for p in protocols {
                    if !seen.contains(&p) {
                        seen.push(p);
                        host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(p.into())));
                    }
                }
            }
            save(repo, &node, now)?;
            let id = node.id;
            tree.upsert(node);
            Ok((id.to_string(), changed(&[id], true)))
        })
    }

    pub fn add_endpoint(&self, host: String, protocol: ProtocolTag) -> Result<String, HaloError> {
        let host = parse_id(&host)?;
        self.write(move |repo, tree, _, now| {
            let mut endpoint_id = String::new();
            update_node(repo, tree, host, now, |n| {
                let h = n
                    .as_host_mut()
                    .ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                endpoint_id = h
                    .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                        protocol.into(),
                    )))
                    .to_string();
                Ok(())
            })?;
            Ok((endpoint_id, changed(&[host], false)))
        })
    }

    pub fn remove_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError> {
        let host = parse_id(&host)?;
        let endpoint = parse_id(&endpoint)?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, host, now, |n| {
                let h = n
                    .as_host_mut()
                    .ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                h.endpoints
                    .remove(&endpoint)
                    .ok_or_else(HaloError::not_found)?;
                if h.default_endpoint == Some(endpoint) {
                    h.default_endpoint = h.endpoints.keys().next().copied();
                }
                Ok(())
            })?;
            // The endpoint may have referenced a credential, so usage counts change.
            let change = ChangeSet {
                credentials: true,
                ..changed(&[host], false)
            };
            Ok(((), change))
        })
    }

    pub fn set_default_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError> {
        let host = parse_id(&host)?;
        let endpoint = parse_id(&endpoint)?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, host, now, |n| {
                let h = n
                    .as_host_mut()
                    .ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                if !h.endpoints.contains_key(&endpoint) {
                    return Err(HaloError::not_found());
                }
                h.default_endpoint = Some(endpoint);
                Ok(())
            })?;
            Ok(((), changed(&[host], false)))
        })
    }

    pub fn rename(&self, id: String, name: String) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        let name = clean(&name, "Enter a name.")?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, id, now, |n| {
                n.name = name;
                Ok(())
            })?;
            Ok(((), changed(&[id], true)))
        })
    }

    /// Validates every node first, then moves them in order to `position` under `parent`.
    pub fn move_nodes(
        &self,
        ids: Vec<String>,
        parent: Option<String>,
        position: Position,
    ) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        let parent = opt_id(parent)?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            for id in &ids {
                tree.get(*id).ok_or_else(HaloError::not_found)?;
                if let Some(p) = parent {
                    if *id == p || tree.ancestors(p).iter().any(|a| a.id == *id) {
                        return Err(HaloError::invalid("A folder can't move inside itself."));
                    }
                }
            }
            let keys = keys_at(&sibling_keys(tree, parent, &ids), &position, ids.len())?;
            for (id, key) in ids.iter().zip(keys) {
                update_node(repo, tree, *id, now, |n| {
                    n.parent_id = parent;
                    n.sort_key = key;
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Checks every node exists before changing any of them.
    pub fn set_favorite(&self, ids: Vec<String>, favorite: bool) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        self.write(move |repo, tree, _, now| {
            require_all(tree, &ids)?;
            for id in &ids {
                update_node(repo, tree, *id, now, |n| {
                    n.favorite = favorite;
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Moves nodes to the Trash. Their descendants are hidden, not marked.
    /// Checks every node exists before changing any of them.
    pub fn trash_nodes(&self, ids: Vec<String>) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        self.write(move |repo, tree, _, now| {
            require_all(tree, &ids)?;
            for id in &ids {
                update_node(repo, tree, *id, now, |n| {
                    n.deleted_at = Some(now);
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Restores nodes; one whose parent is gone, or still in the Trash after
    /// the whole batch is restored, moves to the end of the root. The result
    /// doesn't depend on the order of `ids`. Checks every node exists before
    /// changing any of them.
    pub fn restore_nodes(&self, ids: Vec<String>) -> Result<(), HaloError> {
        let mut ids = parse_ids(&ids)?;
        let mut unique = HashSet::new();
        ids.retain(|id| unique.insert(*id));
        self.write(move |repo, tree, _, now| {
            require_all(tree, &ids)?;
            let to_root: Vec<Uuid> = ids
                .iter()
                .copied()
                .filter(|id| !restored_parent_ok(tree, *id, &unique))
                .collect();
            // `to_root` keeps the batch order, so its keys are taken in the same order.
            let mut root_keys = keys_at(
                &sibling_keys(tree, None, &to_root),
                &Position::End,
                to_root.len(),
            )?
            .into_iter();
            for id in &ids {
                let root_key = if to_root.contains(id) {
                    root_keys.next()
                } else {
                    None
                };
                update_node(repo, tree, *id, now, |n| {
                    n.deleted_at = None;
                    if let Some(key) = root_key {
                        n.parent_id = None;
                        n.sort_key = key;
                    }
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Permanently removes every Trash entry and its subtree (sync tombstones). Returns the count.
    pub fn empty_trash(&self) -> Result<u32, HaloError> {
        self.write(|repo, tree, _, now| {
            let roots: Vec<Uuid> = tree.trashed().iter().map(|n| n.id).collect();
            let mut seen = HashSet::new();
            let mut removed = Vec::new();
            for root in roots {
                for id in tree.subtree(root) {
                    if !seen.insert(id) {
                        continue;
                    }
                    repo.delete_record(id, RTYPE_NODE, now)
                        .map_err(HaloError::from_repo)?;
                    tree.remove(id);
                    removed.push(id);
                }
            }
            // Removed nodes may have referenced credentials, so usage counts change.
            let change = ChangeSet {
                credentials: true,
                ..changed(&removed, true)
            };
            Ok((removed.len() as u32, change))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::ErrorKind;
    use std::sync::Arc;

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    fn names(rows: &[NodeRow]) -> Vec<String> {
        rows.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn create_with_positions_and_children_order() {
        let (_d, c) = unlocked_test_core();
        let b = c.create_folder(None, "B".into(), Position::End).unwrap();
        c.create_folder(None, "D".into(), Position::End).unwrap();
        c.create_folder(None, "A".into(), Position::Start).unwrap();
        c.create_folder(None, "C".into(), Position::After { id: b.clone() })
            .unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["A", "B", "C", "D"]);
        assert_eq!(
            kind(c.create_folder(None, "  ".into(), Position::End)),
            ErrorKind::Invalid
        );
        assert_eq!(kind(c.children(Some("nope".into()))), ErrorKind::Invalid);
    }

    #[test]
    fn hosts_have_rows_with_protocols_and_endpoints() {
        let (_d, c) = unlocked_test_core();
        let f = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        let h = c
            .create_host(
                Some(f.clone()),
                "db01".into(),
                "10.99.4.21".into(),
                vec![ProtocolTag::Vnc, ProtocolTag::Ssh, ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        let rows = c.children(Some(f.clone())).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, h);
        assert_eq!(row.kind, NodeKindTag::Host);
        assert_eq!(row.address.as_deref(), Some("10.99.4.21"));
        assert_eq!(row.protocols, vec![ProtocolTag::Ssh, ProtocolTag::Vnc]);
        assert_eq!(row.endpoints.len(), 2);
        assert_eq!(row.endpoints.iter().filter(|e| e.is_default).count(), 1);
        assert!(c.children(None).unwrap()[0].has_children);

        let rdp = c.add_endpoint(h.clone(), ProtocolTag::Rdp).unwrap();
        c.set_default_endpoint(h.clone(), rdp.clone()).unwrap();
        let row = c.children(Some(f.clone())).unwrap().remove(0);
        assert!(row.endpoints.iter().any(|e| e.id == rdp && e.is_default));
        c.remove_endpoint(h.clone(), rdp).unwrap();
        let row = c.children(Some(f)).unwrap().remove(0);
        assert_eq!(row.endpoints.iter().filter(|e| e.is_default).count(), 1);
        assert_eq!(
            kind(c.create_host(None, "x".into(), " ".into(), vec![], Position::End)),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn move_rename_and_cycles() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let b = c.create_folder(None, "B".into(), Position::End).unwrap();
        let h = c
            .create_host(
                None,
                "h".into(),
                "h.local".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        c.move_nodes(vec![b.clone(), h.clone()], Some(a.clone()), Position::End)
            .unwrap();
        assert_eq!(names(&c.children(Some(a.clone())).unwrap()), ["B", "h"]);
        assert_eq!(
            kind(c.move_nodes(vec![a.clone()], Some(b.clone()), Position::End)),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(c.move_nodes(vec![b.clone()], Some(h.clone()), Position::End)),
            ErrorKind::Invalid
        );
        c.rename(b.clone(), " Bee ".into()).unwrap();
        assert_eq!(names(&c.children(Some(a.clone())).unwrap()), ["Bee", "h"]);
        assert_eq!(c.path(h).unwrap(), vec!["A".to_string()]);
    }

    #[test]
    fn favorites_trash_restore_and_empty() {
        let (dir, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let h = c
            .create_host(
                Some(a.clone()),
                "h".into(),
                "h.local".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        c.set_favorite(vec![h.clone()], true).unwrap();
        assert_eq!(names(&c.favorites().unwrap()), ["h"]);

        c.trash_nodes(vec![a.clone()]).unwrap();
        assert!(c.children(None).unwrap().is_empty());
        assert!(
            c.favorites().unwrap().is_empty(),
            "hidden under a trashed folder"
        );
        assert_eq!(names(&c.trash().unwrap()), ["A"]);
        assert!(c.search("h.local".into()).unwrap().is_empty());

        c.restore_nodes(vec![a.clone()]).unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["A"]);

        c.trash_nodes(vec![a.clone()]).unwrap();
        assert_eq!(c.empty_trash().unwrap(), 2);
        assert!(c.trash().unwrap().is_empty());

        // Persisted: reopen and unlock.
        let key = {
            c.lock();
            c.unlock_with_passphrase("pw".into()).unwrap()
        };
        assert!(c.children(None).unwrap().is_empty());
        drop(c);
        let reopened =
            HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
                .unwrap();
        reopened.unlock_with_key(key.bytes).unwrap();
        assert!(reopened.children(None).unwrap().is_empty());
    }

    #[test]
    fn restore_under_trashed_parent_goes_to_root() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let h = c
            .create_host(
                Some(a.clone()),
                "h".into(),
                "h.local".into(),
                vec![],
                Position::End,
            )
            .unwrap();
        c.trash_nodes(vec![h.clone()]).unwrap();
        c.trash_nodes(vec![a.clone()]).unwrap();
        c.restore_nodes(vec![h.clone()]).unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["h"]);
    }

    #[test]
    fn search_matches_name_address_tags_case_insensitively() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        c.create_host(
            Some(a),
            "DB01".into(),
            "10.99.4.21".into(),
            vec![ProtocolTag::Ssh],
            Position::End,
        )
        .unwrap();
        let hits = c.search("db0".into()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, vec!["Prod".to_string()]);
        assert_eq!(c.search("10.99.4".into()).unwrap().len(), 1);
        assert!(c.search("   ".into()).unwrap().is_empty());
    }

    #[test]
    fn commands_notify_with_structure() {
        use crate::{ChangeSet, CoreListener};
        use std::sync::Mutex;
        struct Rec(Mutex<Vec<ChangeSet>>);
        impl CoreListener for Rec {
            fn changed(&self, change: ChangeSet) {
                self.0.lock().unwrap().push(change);
            }
        }
        let (_d, c) = unlocked_test_core();
        let rec = Arc::new(Rec(Mutex::new(Vec::new())));
        c.set_listener(Some(rec.clone() as Arc<dyn CoreListener>));
        let id = c.create_folder(None, "A".into(), Position::End).unwrap();
        c.rename(id.clone(), "B".into()).unwrap();
        {
            let seen = rec.0.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert!(seen[0].structure);
            assert!(
                seen[1].structure,
                "a name change reorders name-sorted lists"
            );
            assert_eq!(seen[1].nodes, vec![id.clone()]);
        }
        let host = c
            .create_host(
                None,
                "h".into(),
                "h.local".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        let ssh = c
            .children(None)
            .unwrap()
            .into_iter()
            .find(|r| r.id == host)
            .unwrap()
            .endpoints[0]
            .id
            .clone();
        rec.0.lock().unwrap().clear();
        c.remove_endpoint(host.clone(), ssh).unwrap();
        c.trash_nodes(vec![host]).unwrap();
        c.empty_trash().unwrap();
        let seen = rec.0.lock().unwrap();
        assert_eq!(seen.len(), 3, "one ChangeSet per command");
        assert!(
            seen[0].credentials,
            "remove_endpoint can change credential usage"
        );
        assert!(seen[2].credentials, "empty_trash changes credential usage");
        assert!(seen[2].structure);
    }

    #[test]
    fn empty_trash_counts_nested_trash_once() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let b = c
            .create_folder(Some(a.clone()), "B".into(), Position::End)
            .unwrap();
        let h = c
            .create_host(Some(b), "h".into(), "h.local".into(), vec![], Position::End)
            .unwrap();
        c.trash_nodes(vec![h]).unwrap();
        c.trash_nodes(vec![a]).unwrap();
        assert_eq!(names(&c.trash().unwrap()), ["A"]);
        assert_eq!(c.empty_trash().unwrap(), 3);
        assert!(c.trash().unwrap().is_empty());
    }

    #[test]
    fn batches_check_every_id_before_writing() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let unknown = Uuid::new_v4().to_string();
        assert_eq!(
            kind(c.set_favorite(vec![a.clone(), unknown.clone()], true)),
            ErrorKind::NotFound
        );
        assert!(c.favorites().unwrap().is_empty(), "nothing was favorited");
        assert_eq!(
            kind(c.trash_nodes(vec![a.clone(), unknown.clone()])),
            ErrorKind::NotFound
        );
        assert!(c.trash().unwrap().is_empty(), "nothing was trashed");
        c.trash_nodes(vec![a.clone()]).unwrap();
        assert_eq!(
            kind(c.restore_nodes(vec![a.clone(), unknown])),
            ErrorKind::NotFound
        );
        assert_eq!(names(&c.trash().unwrap()), ["A"], "nothing was restored");
    }

    #[test]
    fn restore_order_does_not_matter() {
        for parent_first in [false, true] {
            let (_d, c) = unlocked_test_core();
            let a = c.create_folder(None, "A".into(), Position::End).unwrap();
            let h = c
                .create_host(
                    Some(a.clone()),
                    "h".into(),
                    "h.local".into(),
                    vec![],
                    Position::End,
                )
                .unwrap();
            c.trash_nodes(vec![h.clone()]).unwrap();
            c.trash_nodes(vec![a.clone()]).unwrap();
            let batch = if parent_first {
                vec![a.clone(), h.clone()]
            } else {
                vec![h.clone(), a.clone()]
            };
            c.restore_nodes(batch).unwrap();
            assert_eq!(names(&c.children(None).unwrap()), ["A"], "{parent_first}");
            assert_eq!(
                names(&c.children(Some(a)).unwrap()),
                ["h"],
                "{parent_first}"
            );
            assert!(c.trash().unwrap().is_empty());
        }
    }

    #[test]
    fn restore_with_a_trashed_grandparent_keeps_the_batch_together() {
        for parent_first in [false, true] {
            let (_d, c) = unlocked_test_core();
            let g = c.create_folder(None, "G".into(), Position::End).unwrap();
            let p = c
                .create_folder(Some(g.clone()), "P".into(), Position::End)
                .unwrap();
            let h = c
                .create_host(
                    Some(p.clone()),
                    "h".into(),
                    "h.local".into(),
                    vec![],
                    Position::End,
                )
                .unwrap();
            c.trash_nodes(vec![h.clone()]).unwrap();
            c.trash_nodes(vec![p.clone()]).unwrap();
            c.trash_nodes(vec![g.clone()]).unwrap();
            let batch = if parent_first {
                vec![p.clone(), h.clone()]
            } else {
                vec![h.clone(), p.clone()]
            };
            c.restore_nodes(batch).unwrap();
            assert_eq!(names(&c.children(None).unwrap()), ["P"], "{parent_first}");
            assert_eq!(
                names(&c.children(Some(p)).unwrap()),
                ["h"],
                "{parent_first}"
            );
            assert_eq!(names(&c.trash().unwrap()), ["G"]);
        }
    }

    #[test]
    fn node_returns_any_row_by_id() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let row = c.node(a.clone()).unwrap();
        assert_eq!(row.name, "A");
        assert!(!row.deleted);
        c.trash_nodes(vec![a.clone()]).unwrap();
        let row = c.node(a).unwrap();
        assert!(row.deleted, "trashed nodes are still returned");
        assert_eq!(kind(c.node("nope".into())), ErrorKind::Invalid);
        assert_eq!(
            kind(c.node(Uuid::new_v4().to_string())),
            ErrorKind::NotFound
        );
    }
}
