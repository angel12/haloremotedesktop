use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable};
use crate::protocol::{Defaults, Protocol, ProtocolDefaults, ProtocolSettings};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: Uuid,
    /// `None` = top level of the tree.
    pub parent_id: Option<Uuid>,
    /// Fractional index among siblings (see `sort_key`).
    pub sort_key: String,
    pub name: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub notes: String,
    pub tags: Vec<String>,
    /// Shown in the sidebar's Favorites group. Synced.
    #[serde(default)]
    pub favorite: bool,
    /// Unix milliseconds when moved to Trash.
    pub deleted_at: Option<i64>,
    pub kind: NodeKind,
}

/// The record schema a node needs. 5 for a computer with a GL.iNet / PiKVM
/// endpoint, and for a folder whose PiKVM defaults are set; 3 likewise for
/// Proxmox; otherwise 2. A node needing several takes the highest.
///
/// A folder with Proxmox defaults needs 3 because an older app doesn't know
/// the `proxmox` key in `Defaults`: it drops the key when it re-saves the
/// folder (a rename, move or note), which would silently reset the folder's
/// Proxmox credential, port and console settings on every device. Older apps
/// also show an unreadable folder's children at the top level, so the
/// folder is kept out of their reach rather than read without its defaults.
/// A folder whose Proxmox defaults are empty stays at 2, as it always was.
/// The same reasoning gives PiKVM defaults, and the `pikvm` key, schema 5.
pub fn node_schema(node: &Node) -> u32 {
    match &node.kind {
        NodeKind::Host(h) => h
            .endpoints
            .values()
            .map(|e| match e.settings {
                ProtocolSettings::PiKvm(_) => crate::PIKVM_SCHEMA_VERSION,
                ProtocolSettings::Proxmox(_) => crate::PROXMOX_SCHEMA_VERSION,
                _ => crate::BASE_SCHEMA_VERSION,
            })
            .fold(crate::BASE_SCHEMA_VERSION, u32::max),
        NodeKind::Folder(f) => {
            let mut schema = crate::BASE_SCHEMA_VERSION;
            if f.defaults.proxmox != ProtocolDefaults::default() {
                schema = schema.max(crate::PROXMOX_SCHEMA_VERSION);
            }
            if f.defaults.pikvm != ProtocolDefaults::default() {
                schema = schema.max(crate::PIKVM_SCHEMA_VERSION);
            }
            schema
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
// A folder carries a set of defaults per protocol; boxing it would touch every
// match on `NodeKind` for no gain, as nodes are few and mostly held in one map.
#[allow(clippy::large_enum_variant)]
pub enum NodeKind {
    Folder(Folder),
    Host(Host),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Folder {
    pub defaults: Defaults,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub address: String,
    pub credential: CredRef,
    /// What a double-click opens.
    pub default_endpoint: Option<Uuid>,
    pub endpoints: BTreeMap<Uuid, Endpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub id: Uuid,
    pub label: Option<String>,
    pub port: Inheritable<u16>,
    pub address_override: Option<String>,
    pub credential: CredRef,
    pub settings: ProtocolSettings,
}

impl Node {
    fn new(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
        kind: NodeKind,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            parent_id,
            sort_key: sort_key.into(),
            name: name.into(),
            icon: None,
            color: None,
            notes: String::new(),
            tags: Vec::new(),
            favorite: false,
            deleted_at: None,
            kind,
        }
    }

    pub fn new_folder(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
    ) -> Self {
        Self::new(
            name,
            parent_id,
            sort_key,
            NodeKind::Folder(Folder::default()),
        )
    }

    pub fn new_host(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
        address: impl Into<String>,
    ) -> Self {
        Self::new(
            name,
            parent_id,
            sort_key,
            NodeKind::Host(Host::new(address)),
        )
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, NodeKind::Folder(_))
    }

    pub fn as_folder(&self) -> Option<&Folder> {
        match &self.kind {
            NodeKind::Folder(f) => Some(f),
            NodeKind::Host(_) => None,
        }
    }

    pub fn as_folder_mut(&mut self) -> Option<&mut Folder> {
        match &mut self.kind {
            NodeKind::Folder(f) => Some(f),
            NodeKind::Host(_) => None,
        }
    }

    pub fn as_host(&self) -> Option<&Host> {
        match &self.kind {
            NodeKind::Host(h) => Some(h),
            NodeKind::Folder(_) => None,
        }
    }

    pub fn as_host_mut(&mut self) -> Option<&mut Host> {
        match &mut self.kind {
            NodeKind::Host(h) => Some(h),
            NodeKind::Folder(_) => None,
        }
    }
}

impl Host {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            credential: CredRef::Inherit,
            default_endpoint: None,
            endpoints: BTreeMap::new(),
        }
    }

    /// Adds an endpoint; the first one added becomes the default.
    pub fn add_endpoint(&mut self, endpoint: Endpoint) -> Uuid {
        let id = endpoint.id;
        self.endpoints.insert(id, endpoint);
        if self.default_endpoint.is_none() {
            self.default_endpoint = Some(id);
        }
        id
    }

    pub fn primary_endpoint(&self) -> Option<&Endpoint> {
        self.default_endpoint.and_then(|id| self.endpoints.get(&id))
    }
}

impl Endpoint {
    pub fn new(settings: ProtocolSettings) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: None,
            port: Inheritable::Inherit,
            address_override: None,
            credential: CredRef::Inherit,
            settings,
        }
    }

    pub fn protocol(&self) -> Protocol {
        self.settings.protocol()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn favorite_defaults_to_false_and_old_json_still_parses() {
        let node = Node::new_folder("Prod", None, "V");
        assert!(!node.favorite);
        let mut json: serde_json::Value = serde_json::to_value(&node).unwrap();
        json.as_object_mut().unwrap().remove("favorite");
        let back: Node = serde_json::from_value(json).unwrap();
        assert!(!back.favorite);
    }

    use super::*;
    use crate::protocol::Protocol;

    #[test]
    fn first_endpoint_becomes_default() {
        let mut host = Host::new("10.99.4.21");
        let ssh = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let vnc = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
        assert_eq!(host.default_endpoint, Some(ssh));
        assert_eq!(host.primary_endpoint().unwrap().id, ssh);
        assert_eq!(host.endpoints[&vnc].protocol(), Protocol::Vnc);
    }

    #[test]
    fn host_node_roundtrips_with_two_endpoints() {
        let mut node = Node::new_host("db01", None, "V", "10.99.4.21");
        let h = node.as_host_mut().unwrap();
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
        let json = serde_json::to_string(&node).unwrap();
        let back: Node = serde_json::from_str(&json).unwrap();
        assert_eq!(back, node);
        assert_eq!(back.as_host().unwrap().endpoints.len(), 2);
    }

    #[test]
    fn folder_accessors() {
        let f = Node::new_folder("Prod", None, "V");
        assert!(f.is_folder());
        assert!(f.as_host().is_none());
        assert_eq!(f.as_folder().unwrap().defaults, Defaults::default());
    }

    #[test]
    fn node_schema_follows_proxmox_endpoints_and_folder_proxmox_defaults() {
        use crate::{BASE_SCHEMA_VERSION, PROXMOX_SCHEMA_VERSION};
        let mut folder = Node::new_folder("Prod", None, "V");
        assert_eq!(super::node_schema(&folder), BASE_SCHEMA_VERSION);
        folder.as_folder_mut().unwrap().defaults.vnc.port = crate::Inheritable::Value(5901);
        assert_eq!(super::node_schema(&folder), BASE_SCHEMA_VERSION);
        folder.as_folder_mut().unwrap().defaults.proxmox.port = crate::Inheritable::Value(8007);
        assert_eq!(super::node_schema(&folder), PROXMOX_SCHEMA_VERSION);
        folder.as_folder_mut().unwrap().defaults.proxmox = ProtocolDefaults::default();
        assert_eq!(super::node_schema(&folder), BASE_SCHEMA_VERSION);

        let mut host = Node::new_host("pve", None, "V", "10.0.0.5");
        assert_eq!(super::node_schema(&host), BASE_SCHEMA_VERSION);
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::Proxmox,
            )));
        assert_eq!(super::node_schema(&host), PROXMOX_SCHEMA_VERSION);
    }

    #[test]
    fn node_schema_follows_pikvm_endpoints_and_folder_pikvm_defaults() {
        use crate::{BASE_SCHEMA_VERSION, PIKVM_SCHEMA_VERSION, PROXMOX_SCHEMA_VERSION};
        let mut folder = Node::new_folder("Prod", None, "V");
        folder.as_folder_mut().unwrap().defaults.pikvm.port = crate::Inheritable::Value(8443);
        assert_eq!(super::node_schema(&folder), PIKVM_SCHEMA_VERSION);
        // A folder with both takes the higher.
        folder.as_folder_mut().unwrap().defaults.proxmox.port = crate::Inheritable::Value(8007);
        assert_eq!(super::node_schema(&folder), PIKVM_SCHEMA_VERSION);
        folder.as_folder_mut().unwrap().defaults.pikvm = ProtocolDefaults::default();
        assert_eq!(super::node_schema(&folder), PROXMOX_SCHEMA_VERSION);

        let mut host = Node::new_host("kvm", None, "V", "10.0.0.6");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
        assert_eq!(super::node_schema(&host), BASE_SCHEMA_VERSION);
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::Proxmox,
            )));
        assert_eq!(super::node_schema(&host), PROXMOX_SCHEMA_VERSION);
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::PiKvm,
            )));
        assert_eq!(super::node_schema(&host), PIKVM_SCHEMA_VERSION);
    }
}
