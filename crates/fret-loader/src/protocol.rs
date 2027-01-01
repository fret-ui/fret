//! Nominal controller contracts shared by authoring and host registration.
use crate::{WireEdgeKind, blake3_64};

/// One behavioral role with its host, cardinality and routing constraints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolRole {
    name: String,
    min: u16,
    max: Option<u16>,
    hosts: Vec<String>,
    edges: Vec<(WireEdgeKind, String)>,
}
impl ProtocolRole {
    /// Defines a role on a closed set of permitted node kinds.
    pub fn new(name: &str, min: u16, max: Option<u16>, hosts: &[&str]) -> Self {
        let mut hosts: Vec<_> = hosts.iter().map(|s| s.to_string()).collect();
        hosts.sort();
        hosts.dedup();
        Self {
            name: name.into(),
            min,
            max,
            hosts,
            edges: Vec::new(),
        }
    }
    /// Adds a relationship to a named role in this protocol.
    #[must_use]
    pub fn with_edge(mut self, kind: WireEdgeKind, target: &str) -> Self {
        self.edges.push((kind, target.into()));
        self.edges.sort();
        self.edges.dedup();
        self
    }
    /// Authored role name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Whether this node kind can host the role.
    pub fn accepts(&self, tag: &str) -> bool {
        self.hosts.iter().any(|s| s == tag)
    }
    /// Checks the entire range of possible active occurrences.
    pub fn accepts_range(&self, min: u32, max: u32) -> bool {
        min >= u32::from(self.min) && self.max.is_none_or(|m| max <= u32::from(m))
    }
    /// Outgoing sparse edges in deterministic order.
    pub fn edges(&self) -> impl Iterator<Item = (WireEdgeKind, &str)> {
        self.edges.iter().map(|(k, s)| (*k, s.as_str()))
    }
}

/// One declared controller input or output.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProtocolPort {
    name: String,
    ty: String,
    output: bool,
    writable: bool,
}
impl ProtocolPort {
    /// Wrapper member name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Canonical type label.
    pub fn ty(&self) -> &str {
        &self.ty
    }
    /// Whether the member is a projected output.
    pub fn is_output(&self) -> bool {
        self.output
    }
    /// Whether the input supports writeback.
    pub fn writable(&self) -> bool {
        self.writable
    }
}

/// Full contract registered by a compiler catalog and by a controller host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerProtocol {
    namespace: String,
    controller: String,
    roles: Vec<ProtocolRole>,
    ports: Vec<ProtocolPort>,
    hash: u64,
    tag_hash: u64,
}
impl ControllerProtocol {
    /// Builds a nominal controller from its ordered role declarations.
    pub fn new(namespace: &str, controller: &str, roles: Vec<ProtocolRole>) -> Self {
        let mut protocol = Self {
            namespace: namespace.into(),
            controller: controller.into(),
            roles,
            ports: Vec::new(),
            hash: 0,
            tag_hash: blake3_64(format!("{namespace}::{controller}").as_bytes()),
        };
        protocol.hash = protocol.compute_hash();
        protocol
    }
    /// Adds an input or output with a canonical type and write permission.
    #[must_use]
    pub fn with_port(mut self, name: &str, ty: &str, output: bool, writable: bool) -> Self {
        self.ports.push(ProtocolPort {
            name: name.into(),
            ty: ty.into(),
            output,
            writable,
        });
        self.ports.sort();
        self.hash = self.compute_hash();
        self
    }
    /// Declared ports in canonical name order.
    pub fn ports(&self) -> &[ProtocolPort] {
        &self.ports
    }
    /// Protocol namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }
    /// Controller type name.
    pub fn controller(&self) -> &str {
        &self.controller
    }
    /// Ordered role table.
    pub fn roles(&self) -> &[ProtocolRole] {
        &self.roles
    }
    /// Looks up a role relative to this protocol.
    pub fn role_index(&self, name: &str) -> Option<usize> {
        self.roles.iter().position(|r| r.name == name)
    }
    /// Rejects ambiguous identities, impossible cardinalities and unresolved routes.
    pub fn is_valid(&self) -> bool {
        let ident = |s: &str| {
            !s.is_empty()
                && s.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_alphabetic() || b == b'_' || i > 0 && b.is_ascii_digit()
                })
        };
        self.namespace != "headless"
            && ident(&self.namespace)
            && ident(&self.controller)
            && !self.roles.is_empty()
            && self.roles.len() <= 32768
            && self.roles.iter().enumerate().all(|(i, r)| {
                ident(&r.name)
                    && self.role_index(&r.name) == Some(i)
                    && !r.hosts.is_empty()
                    && r.max.is_none_or(|max| max >= r.min)
                    && r.edges()
                        .filter(|(kind, _)| *kind == WireEdgeKind::KitMultiRole)
                        .count()
                        <= 1
                    && r.edges().all(|(kind, target)| {
                        self.role_index(target).is_some_and(|index| match kind {
                            WireEdgeKind::KitMultiRole => {
                                target != r.name
                                    && r.hosts.iter().all(|host| {
                                        self.roles.get(index).is_some_and(|dest| dest.accepts(host))
                                    })
                            }
                            WireEdgeKind::PairedRole => target != r.name,
                            _ => true,
                        })
                    })
            })
            && self
                .ports
                .iter()
                .all(|p| ident(&p.name) && !p.ty.is_empty() && !(p.output && p.writable))
            && self
                .ports
                .windows(2)
                .all(|p| matches!(p,[a,b] if a.name!=b.name))
    }
    /// Host bus identity of this fully qualified controller.
    pub fn tag_hash(&self) -> u64 {
        self.tag_hash
    }
    /// Domain-separated fingerprint of the complete contract including routing and ports.
    pub fn protocol_hash(&self) -> u64 {
        self.hash
    }
    fn compute_hash(&self) -> u64 {
        fn string(buf: &mut Vec<u8>, s: &str) {
            buf.extend((s.len() as u64).to_le_bytes());
            buf.extend(s.as_bytes());
        }
        let mut buf = b"fret.controller.protocol\0".to_vec();
        string(&mut buf, &self.namespace);
        string(&mut buf, &self.controller);
        buf.extend((self.roles.len() as u64).to_le_bytes());
        for role in &self.roles {
            string(&mut buf, &role.name);
            buf.extend(role.min.to_le_bytes());
            buf.extend(role.max.map_or(u32::MAX, u32::from).to_le_bytes());
            buf.extend((role.hosts.len() as u64).to_le_bytes());
            for host in &role.hosts {
                string(&mut buf, host);
            }
            buf.extend((role.edges.len() as u64).to_le_bytes());
            for (kind, target) in role.edges() {
                buf.push(kind as u8);
                string(&mut buf, target);
            }
        }
        buf.extend((self.ports.len() as u64).to_le_bytes());
        for ProtocolPort {
            name,
            ty,
            output,
            writable,
        } in &self.ports
        {
            string(&mut buf, name);
            string(&mut buf, ty);
            buf.extend([u8::from(*output), u8::from(*writable)]);
        }
        blake3_64(&buf)
    }
}
