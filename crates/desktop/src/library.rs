//! Library panes: a vault's Trash, and moving or copying items.

use std::collections::HashSet;
use std::sync::Arc;

use halo_ffi::{HaloCore, NodeKindTag, NodeRow, Position, VaultRegistry};
use iced::widget::{button, checkbox, column, row, rule, scrollable, space, text};
use iced::{Element, Fill, Task};

pub enum Outcome {
    Stay,
    /// The vault's tree changed.
    Changed,
    /// Items were moved or copied; select `selected` (a vault and node) if any.
    Moved {
        vault: String,
        selected: Option<String>,
    },
    Close,
}

pub struct TrashPane {
    pub vault: String,
    core: Arc<HaloCore>,
    rows: Vec<NodeRow>,
    confirm_empty: bool,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TrashMessage {
    Restore(String),
    Empty,
    ConfirmEmpty,
    Cancel,
    Close,
}

impl TrashPane {
    pub fn open(vault: String, core: Arc<HaloCore>) -> Self {
        let mut pane = Self {
            vault,
            core,
            rows: Vec::new(),
            confirm_empty: false,
            error: None,
        };
        pane.reload();
        pane
    }

    fn reload(&mut self) {
        match self.core.trash() {
            Ok(rows) => self.rows = rows,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn update(&mut self, message: TrashMessage) -> (Task<TrashMessage>, Outcome) {
        let outcome = match message {
            TrashMessage::Restore(id) => match self.core.restore_nodes(vec![id]) {
                Ok(()) => {
                    self.reload();
                    Outcome::Changed
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    Outcome::Stay
                }
            },
            TrashMessage::Empty => {
                self.confirm_empty = true;
                Outcome::Stay
            }
            TrashMessage::ConfirmEmpty => {
                self.confirm_empty = false;
                match self.core.empty_trash() {
                    Ok(_) => {
                        self.reload();
                        Outcome::Changed
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        Outcome::Stay
                    }
                }
            }
            TrashMessage::Cancel => {
                self.confirm_empty = false;
                Outcome::Stay
            }
            TrashMessage::Close => Outcome::Close,
        };
        (Task::none(), outcome)
    }

    pub fn view(&self) -> Element<'_, TrashMessage> {
        let mut header = row![text("Trash").size(24).width(Fill)]
            .spacing(8)
            .align_y(iced::Center);
        // A shared vault's Viewer can look but not restore or delete.
        let can_edit = self.core.access().is_none_or(|a| a.can_edit);
        if can_edit && !self.rows.is_empty() && !self.confirm_empty {
            header = header.push(
                button("Empty Trash")
                    .style(button::danger)
                    .on_press(TrashMessage::Empty),
            );
        }
        header = header.push(button("Done").on_press(TrashMessage::Close));
        let mut body = column![header].spacing(10).max_width(620);
        if let Some(e) = &self.error {
            body = body.push(text(e.as_str()));
        }
        if self.confirm_empty {
            body = body.push(
                column![
                    text(format!(
                        "Delete {} for good? This can't be undone.",
                        match self.rows.len() {
                            1 => "the item in the Trash".to_owned(),
                            n => format!("all {n} items in the Trash"),
                        }
                    )),
                    row![
                        button("Cancel")
                            .style(button::secondary)
                            .on_press(TrashMessage::Cancel),
                        button("Delete")
                            .style(button::danger)
                            .on_press(TrashMessage::ConfirmEmpty),
                    ]
                    .spacing(12),
                ]
                .spacing(8),
            );
        }
        body = body.push(rule::horizontal(1));
        if self.rows.is_empty() {
            body = body.push(text("The Trash is empty."));
        }
        for r in &self.rows {
            let kind = match r.kind {
                NodeKindTag::Folder => "Folder".to_owned(),
                NodeKindTag::Host => r.address.clone().unwrap_or_default(),
            };
            body = body.push(
                row![
                    column![text(r.name.as_str()), text(kind).size(12)]
                        .spacing(2)
                        .width(Fill),
                    button(text("Restore").size(13))
                        .style(button::secondary)
                        .on_press_maybe(can_edit.then(|| TrashMessage::Restore(r.id.clone()))),
                ]
                .align_y(iced::Center),
            );
        }
        scrollable(body).into()
    }
}

/// Somewhere items can go: a vault's top level or one of its folders.
struct Destination {
    vault: String,
    parent: Option<String>,
    label: String,
    depth: u16,
}

pub struct MovePane {
    pub vault: String,
    registry: Arc<VaultRegistry>,
    core: Arc<HaloCore>,
    nodes: Vec<String>,
    title: String,
    destinations: Vec<Destination>,
    /// Across vaults: copy, leaving the originals.
    copy: bool,
    /// Whether any other vault is unlocked, to offer copying.
    other_vaults: bool,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum MoveMessage {
    Pick(usize),
    Copy(bool),
    Close,
}

/// `vault`'s folders under `parent`, depth first, leaving out `skip` and what's in it.
fn folders(
    core: &HaloCore,
    vault: &str,
    parent: Option<String>,
    depth: u16,
    skip: &HashSet<String>,
    out: &mut Vec<Destination>,
) {
    for r in core.children(parent).unwrap_or_default() {
        if r.kind != NodeKindTag::Folder || skip.contains(&r.id) {
            continue;
        }
        out.push(Destination {
            vault: vault.to_owned(),
            parent: Some(r.id.clone()),
            label: r.name.clone(),
            depth,
        });
        folders(core, vault, Some(r.id), depth + 1, skip, out);
    }
}

impl MovePane {
    /// Moves `nodes` out of `vault`; `vaults` are the unlocked vaults (id, name,
    /// core), this one included, that they can go to.
    pub fn open(
        registry: Arc<VaultRegistry>,
        vault: String,
        nodes: Vec<String>,
        vaults: Vec<(String, String, Arc<HaloCore>)>,
    ) -> Option<Self> {
        let core = vaults.iter().find(|v| v.0 == vault)?.2.clone();
        let title = match nodes.as_slice() {
            [one] => core.node(one.clone()).map(|r| r.name).unwrap_or_default(),
            many => format!("{} items", many.len()),
        };
        let skip: HashSet<String> = nodes.iter().cloned().collect();
        let mut destinations = Vec::new();
        for (id, name, vault_core) in &vaults {
            destinations.push(Destination {
                vault: id.clone(),
                parent: None,
                label: format!("{name} (top level)"),
                depth: 0,
            });
            folders(vault_core, id, None, 1, &skip, &mut destinations);
        }
        let other_vaults = vaults.iter().any(|v| v.0 != vault);
        Some(Self {
            vault,
            registry,
            core,
            nodes,
            title,
            destinations,
            copy: false,
            other_vaults,
            error: None,
        })
    }

    pub fn update(&mut self, message: MoveMessage) -> (Task<MoveMessage>, Outcome) {
        let outcome = match message {
            MoveMessage::Copy(on) => {
                self.copy = on;
                Outcome::Stay
            }
            MoveMessage::Close => Outcome::Close,
            MoveMessage::Pick(i) => {
                let Some(d) = self.destinations.get(i) else {
                    return (Task::none(), Outcome::Stay);
                };
                let (to, parent) = (d.vault.clone(), d.parent.clone());
                let result = if to == self.vault {
                    self.core
                        .move_nodes(self.nodes.clone(), parent, Position::End)
                        .map(|()| self.nodes.first().cloned())
                } else if self.copy {
                    self.registry
                        .copy_nodes(self.vault.clone(), self.nodes.clone(), to.clone(), parent)
                        .map(|ids| ids.into_iter().next())
                } else {
                    self.registry
                        .move_nodes(self.vault.clone(), self.nodes.clone(), to.clone(), parent)
                        .map(|outcome| outcome.new_ids.into_iter().next())
                };
                match result {
                    Ok(selected) => Outcome::Moved {
                        vault: to,
                        selected,
                    },
                    Err(e) => {
                        self.error = Some(e.to_string());
                        Outcome::Stay
                    }
                }
            }
        };
        (Task::none(), outcome)
    }

    pub fn view(&self) -> Element<'_, MoveMessage> {
        let mut body = column![row![
            text(format!("Move {}", self.title)).size(24).width(Fill),
            button("Cancel")
                .style(button::secondary)
                .on_press(MoveMessage::Close),
        ]
        .align_y(iced::Center)]
        .spacing(10)
        .max_width(620);
        if self.other_vaults {
            body = body
                .push(text(
                    "Choose where it goes. To another vault, it can be copied instead.",
                ))
                .push(
                    checkbox(self.copy)
                        .label("Copy to another vault, keeping the original")
                        .on_toggle(MoveMessage::Copy),
                );
        } else {
            body = body.push(text("Choose where it goes."));
        }
        if let Some(e) = &self.error {
            body = body.push(text(e.as_str()));
        }
        body = body.push(rule::horizontal(1));
        for (i, d) in self.destinations.iter().enumerate() {
            body = body.push(
                row![
                    space().width(f32::from(d.depth) * 16.0),
                    button(text(d.label.as_str()).size(14))
                        .style(button::text)
                        .width(Fill)
                        .on_press(MoveMessage::Pick(i)),
                ]
                .align_y(iced::Center),
            );
        }
        scrollable(body).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(registry: &VaultRegistry, name: &str) -> (String, Arc<HaloCore>) {
        let entry = registry.create_local(name.into()).unwrap();
        let core = registry.core(entry.id.clone()).unwrap();
        core.create_vault("correct horse battery staple 42".into())
            .unwrap();
        (entry.id, core)
    }

    fn host(core: &HaloCore, name: &str, parent: Option<String>) -> String {
        core.create_host(
            parent,
            name.into(),
            "10.0.0.1".into(),
            vec![],
            Position::End,
        )
        .unwrap()
    }

    #[test]
    fn trashed_items_are_restored_and_the_trash_emptied() {
        let dir = tempfile::tempdir().unwrap();
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let (id, core) = vault(&registry, "Home");
        let a = host(&core, "a", None);
        let b = host(&core, "b", None);
        core.trash_nodes(vec![a.clone(), b]).unwrap();
        let mut trash = TrashPane::open(id, core.clone());
        assert_eq!(trash.rows.len(), 2);
        let _ = trash.update(TrashMessage::Restore(a));
        assert_eq!(trash.rows.len(), 1);
        assert_eq!(core.children(None).unwrap().len(), 1);
        let _ = trash.update(TrashMessage::Empty);
        assert!(trash.confirm_empty, "emptying asks first");
        let _ = trash.update(TrashMessage::ConfirmEmpty);
        assert!(trash.rows.is_empty() && core.trash().unwrap().is_empty());
    }

    #[test]
    fn items_move_into_folders_and_copy_or_move_between_vaults() {
        let dir = tempfile::tempdir().unwrap();
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let (home, home_core) = vault(&registry, "Home");
        let (work, work_core) = vault(&registry, "Work");
        let lab = home_core
            .create_folder(None, "Lab".into(), Position::End)
            .unwrap();
        let nas = host(&home_core, "nas", None);
        let vaults = || {
            vec![
                (home.clone(), "Home".to_owned(), home_core.clone()),
                (work.clone(), "Work".to_owned(), work_core.clone()),
            ]
        };

        // Into a folder in the same vault.
        let mut pane =
            MovePane::open(registry.clone(), home.clone(), vec![nas.clone()], vaults()).unwrap();
        let into_lab = pane
            .destinations
            .iter()
            .position(|d| d.parent.as_deref() == Some(lab.as_str()))
            .unwrap();
        let (_, outcome) = pane.update(MoveMessage::Pick(into_lab));
        assert!(matches!(outcome, Outcome::Moved { .. }));
        assert_eq!(
            home_core.node(nas.clone()).unwrap().parent_id,
            Some(lab.clone())
        );

        // A folder can't go into itself.
        let pane =
            MovePane::open(registry.clone(), home.clone(), vec![lab.clone()], vaults()).unwrap();
        assert!(pane
            .destinations
            .iter()
            .all(|d| d.parent.as_deref() != Some(lab.as_str())));

        // Copied to the other vault: both have it.
        let mut pane =
            MovePane::open(registry.clone(), home.clone(), vec![nas.clone()], vaults()).unwrap();
        let work_top = pane
            .destinations
            .iter()
            .position(|d| d.vault == work && d.parent.is_none())
            .unwrap();
        let _ = pane.update(MoveMessage::Copy(true));
        let _ = pane.update(MoveMessage::Pick(work_top));
        assert_eq!(work_core.children(None).unwrap()[0].name, "nas");
        assert!(home_core.node(nas.clone()).is_ok_and(|r| !r.deleted));

        // Moved: the original goes to the Trash.
        let mut pane = MovePane::open(registry, home.clone(), vec![nas.clone()], vaults()).unwrap();
        let (_, outcome) = pane.update(MoveMessage::Pick(work_top));
        let Outcome::Moved { vault, selected } = outcome else {
            panic!("moved");
        };
        assert_eq!(vault, work);
        assert!(selected.is_some());
        assert_eq!(work_core.children(None).unwrap().len(), 2);
        assert!(home_core.node(nas).unwrap().deleted);
    }
}
