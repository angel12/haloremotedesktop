use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::node::Node;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error("node {0} not found")]
    NotFound(Uuid),
    #[error("node {0} is not a host")]
    NotAHost(Uuid),
    #[error("endpoint {0} not found")]
    EndpointNotFound(Uuid),
    #[error("parent {0} is not a folder")]
    ParentNotFolder(Uuid),
    #[error("moving {node} under {new_parent} would create a cycle")]
    WouldCycle { node: Uuid, new_parent: Uuid },
}

/// In-memory view of all decrypted nodes.
#[derive(Debug, Default, Clone)]
pub struct Tree {
    nodes: HashMap<Uuid, Node>,
}

impl Tree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, node: Node) {
        self.nodes.insert(node.id, node);
    }

    /// Live favorites, sorted by name.
    pub fn favorites(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.favorite && n.deleted_at.is_none())
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    pub fn get(&self, id: Uuid) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn remove(&mut self, id: Uuid) -> Option<Node> {
        self.nodes.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// Live children of `parent` (`None` = root), in display order.
    pub fn children(&self, parent: Option<Uuid>) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.parent_id == parent && n.deleted_at.is_none())
            .collect();
        out.sort_by(|a, b| a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id)));
        out
    }

    /// Live nodes whose parent has not arrived (yet); shown under "Unfiled".
    pub fn orphans(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.deleted_at.is_none())
            .filter(|n| n.parent_id.is_some_and(|p| !self.nodes.contains_key(&p)))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    /// Parents of `id`, nearest first. Stops at a missing parent or a loop.
    pub fn ancestors(&self, id: Uuid) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([id]);
        let mut current = self.nodes.get(&id).and_then(|n| n.parent_id);
        while let Some(pid) = current {
            if !seen.insert(pid) {
                break;
            }
            let Some(parent) = self.nodes.get(&pid) else {
                break;
            };
            out.push(parent);
            current = parent.parent_id;
        }
        out
    }

    /// The node exists, isn't in the Trash, and no ancestor is in the Trash.
    pub fn is_live(&self, id: Uuid) -> bool {
        match self.get(id) {
            Some(node) if node.deleted_at.is_none() => {
                self.ancestors(id).iter().all(|a| a.deleted_at.is_none())
            }
            _ => false,
        }
    }

    /// `id` and every descendant (including trashed ones). Safe against cycles.
    pub fn subtree(&self, id: Uuid) -> Vec<Uuid> {
        let mut out = vec![id];
        let mut seen = HashSet::from([id]);
        let mut i = 0;
        while i < out.len() {
            let current = out[i];
            i += 1;
            for n in self.nodes.values() {
                if n.parent_id == Some(current) && seen.insert(n.id) {
                    out.push(n.id);
                }
            }
        }
        out
    }

    /// Top-level Trash entries: trashed nodes with no trashed ancestor. A node
    /// whose parent is missing still counts as top-level.
    pub fn trashed(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.deleted_at.is_some())
            .filter(|n| self.ancestors(n.id).iter().all(|a| a.deleted_at.is_none()))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    pub fn move_node(
        &mut self,
        id: Uuid,
        new_parent: Option<Uuid>,
        sort_key: String,
    ) -> Result<(), TreeError> {
        if !self.nodes.contains_key(&id) {
            return Err(TreeError::NotFound(id));
        }
        if let Some(p) = new_parent {
            let parent = self.nodes.get(&p).ok_or(TreeError::NotFound(p))?;
            if !parent.is_folder() {
                return Err(TreeError::ParentNotFolder(p));
            }
            if p == id || self.ancestors(p).iter().any(|a| a.id == id) {
                return Err(TreeError::WouldCycle {
                    node: id,
                    new_parent: p,
                });
            }
        }
        let node = self.nodes.get_mut(&id).expect("checked above");
        node.parent_id = new_parent;
        node.sort_key = sort_key;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn favorites_are_live_and_sorted() {
        let mut t = Tree::new();
        let mut b = folder("b", None, "V");
        let mut a = folder("a", None, "k");
        let mut gone = folder("gone", None, "F");
        b.favorite = true;
        a.favorite = true;
        gone.favorite = true;
        gone.deleted_at = Some(1);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(b);
        t.upsert(a);
        t.upsert(gone);
        t.upsert(folder("plain", None, "z"));
        let ids: Vec<Uuid> = t.favorites().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![a_id, b_id]);
    }

    use super::*;

    #[test]
    fn liveness_subtree_and_trash() {
        let mut t = Tree::new();
        let a = folder("a", None, "V");
        let b = folder("b", Some(a.id), "V");
        let c = Node::new_host("c", Some(b.id), "V", "10.0.0.1");
        let (a_id, b_id, c_id) = (a.id, b.id, c.id);
        t.upsert(a);
        t.upsert(b);
        t.upsert(c);
        assert!(t.is_live(c_id));
        t.get_mut(b_id).unwrap().deleted_at = Some(1);
        assert!(!t.is_live(b_id));
        assert!(!t.is_live(c_id), "descendant of a trashed folder is hidden");
        assert!(t.is_live(a_id));
        let ids: Vec<Uuid> = t.trashed().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![b_id]);
        let mut sub = t.subtree(a_id);
        sub.sort();
        let mut expected = vec![a_id, b_id, c_id];
        expected.sort();
        assert_eq!(sub, expected);
        assert!(!t.is_live(Uuid::new_v4()));
    }

    fn folder(name: &str, parent: Option<Uuid>, key: &str) -> Node {
        Node::new_folder(name, parent, key)
    }

    #[test]
    fn trashed_skips_entries_under_a_trashed_ancestor() {
        let mut t = Tree::new();
        let mut a = folder("a", None, "V");
        a.deleted_at = Some(2);
        let b = folder("b", Some(a.id), "V");
        let mut h = Node::new_host("h", Some(b.id), "V", "10.0.0.1");
        h.deleted_at = Some(1);
        let mut lost = Node::new_host("lost", Some(Uuid::new_v4()), "V", "10.0.0.2");
        lost.deleted_at = Some(1);
        let (a_id, lost_id) = (a.id, lost.id);
        t.upsert(a);
        t.upsert(b);
        t.upsert(h);
        t.upsert(lost);
        let ids: Vec<Uuid> = t.trashed().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![a_id, lost_id], "nested h is covered by a");
    }

    #[test]
    fn children_are_sorted_and_skip_trash() {
        let mut t = Tree::new();
        let b = folder("b", None, "k");
        let a = folder("a", None, "F");
        let mut gone = folder("gone", None, "V");
        gone.deleted_at = Some(1);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(b);
        t.upsert(a);
        t.upsert(gone);
        let ids: Vec<Uuid> = t.children(None).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![a_id, b_id]);
    }

    #[test]
    fn orphans_are_listed() {
        let mut t = Tree::new();
        let lost = Node::new_host("lost", Some(Uuid::new_v4()), "V", "10.0.0.1");
        let lost_id = lost.id;
        t.upsert(lost);
        t.upsert(folder("root", None, "V"));
        let ids: Vec<Uuid> = t.orphans().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![lost_id]);
    }

    #[test]
    fn ancestors_nearest_first() {
        let mut t = Tree::new();
        let prod = folder("Prod", None, "V");
        let linux = folder("Linux", Some(prod.id), "V");
        let db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let (prod_id, linux_id, db_id) = (prod.id, linux.id, db01.id);
        t.upsert(prod);
        t.upsert(linux);
        t.upsert(db01);
        let ids: Vec<Uuid> = t.ancestors(db_id).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![linux_id, prod_id]);
    }

    #[test]
    fn ancestors_stop_at_a_loop() {
        let mut t = Tree::new();
        let mut a = folder("a", None, "V");
        let mut b = folder("b", None, "k");
        a.parent_id = Some(b.id);
        b.parent_id = Some(a.id);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(a);
        t.upsert(b);
        let ids: Vec<Uuid> = t.ancestors(a_id).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![b_id]);
    }

    #[test]
    fn move_rejects_cycles_and_non_folder_parents() {
        let mut t = Tree::new();
        let prod = folder("Prod", None, "V");
        let linux = folder("Linux", Some(prod.id), "V");
        let host = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let (prod_id, linux_id, host_id) = (prod.id, linux.id, host.id);
        t.upsert(prod);
        t.upsert(linux);
        t.upsert(host);

        assert_eq!(
            t.move_node(prod_id, Some(linux_id), "V".into()),
            Err(TreeError::WouldCycle {
                node: prod_id,
                new_parent: linux_id
            })
        );
        assert_eq!(
            t.move_node(prod_id, Some(prod_id), "V".into()),
            Err(TreeError::WouldCycle {
                node: prod_id,
                new_parent: prod_id
            })
        );
        assert_eq!(
            t.move_node(linux_id, Some(host_id), "V".into()),
            Err(TreeError::ParentNotFolder(host_id))
        );

        t.move_node(host_id, None, "k".into()).unwrap();
        let moved = t.get(host_id).unwrap();
        assert_eq!(moved.parent_id, None);
        assert_eq!(moved.sort_key, "k");
    }
}
