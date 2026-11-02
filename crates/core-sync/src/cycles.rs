use std::collections::{BTreeSet, HashSet};

use halo_core_model::Tree;
use uuid::Uuid;

use crate::hlc::Hlc;

/// Nodes to move to the root so no parent chain loops (spec §3, "Moves").
///
/// In each loop, the node whose `parent_id` changed most recently (by its
/// clock, then by id) is the one moved, so every device picks the same node.
pub fn cycle_breaks(tree: &Tree, parent_clock: impl Fn(Uuid) -> Hlc) -> Vec<Uuid> {
    let mut done: HashSet<Uuid> = HashSet::new();
    let mut breaks = BTreeSet::new();
    let mut ids: Vec<Uuid> = tree.iter().map(|n| n.id).collect();
    ids.sort();
    for start in ids {
        let mut path: Vec<Uuid> = Vec::new();
        let mut on_path: HashSet<Uuid> = HashSet::new();
        let mut current = Some(start);
        while let Some(id) = current {
            if done.contains(&id) {
                break;
            }
            if on_path.contains(&id) {
                let at = path.iter().position(|p| *p == id).expect("on path");
                let pick = path[at..]
                    .iter()
                    .copied()
                    .max_by_key(|n| (parent_clock(*n), *n))
                    .expect("a loop has nodes");
                breaks.insert(pick);
                break;
            }
            on_path.insert(id);
            path.push(id);
            current = tree.get(id).and_then(|n| n.parent_id);
        }
        done.extend(path);
    }
    breaks.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_model::Node;
    use std::collections::HashMap;

    #[test]
    fn breaks_a_two_folder_loop_at_the_newest_move() {
        let mut a = Node::new_folder("a", None, "V");
        let mut b = Node::new_folder("b", None, "V");
        a.parent_id = Some(b.id);
        b.parent_id = Some(a.id);
        let child = Node::new_host("h", Some(a.id), "V", "10.0.0.1");
        let clocks = HashMap::from([(a.id, Hlc::from((5, 0, 1))), (b.id, Hlc::from((7, 0, 2)))]);
        let mut t = Tree::new();
        let b_id = b.id;
        t.upsert(a);
        t.upsert(b);
        t.upsert(child);
        let picks = cycle_breaks(&t, |id| clocks.get(&id).copied().unwrap_or_default());
        assert_eq!(picks, vec![b_id]);
    }

    #[test]
    fn a_self_parent_and_two_separate_loops() {
        let mut s = Node::new_folder("self", None, "V");
        s.parent_id = Some(s.id);
        let mut a = Node::new_folder("a", None, "V");
        let mut b = Node::new_folder("b", None, "V");
        let mut c = Node::new_folder("c", None, "V");
        a.parent_id = Some(b.id);
        b.parent_id = Some(c.id);
        c.parent_id = Some(a.id);
        let (s_id, a_id) = (s.id, a.id);
        let mut t = Tree::new();
        for n in [s, a, b, c] {
            t.upsert(n);
        }
        let clocks = HashMap::from([(a_id, Hlc::from((9, 0, 1)))]);
        let mut picks = cycle_breaks(&t, |id| clocks.get(&id).copied().unwrap_or_default());
        picks.sort();
        let mut want = vec![s_id, a_id];
        want.sort();
        assert_eq!(picks, want);
    }

    #[test]
    fn a_tree_without_loops_needs_nothing() {
        let a = Node::new_folder("a", None, "V");
        let b = Node::new_folder("b", Some(a.id), "V");
        let orphan = Node::new_folder("o", Some(Uuid::new_v4()), "V");
        let mut t = Tree::new();
        for n in [a, b, orphan] {
            t.upsert(n);
        }
        assert!(cycle_breaks(&t, |_| Hlc::default()).is_empty());
    }
}
