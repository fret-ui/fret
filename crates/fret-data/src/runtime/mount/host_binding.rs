//! ABI-facing operations shared by source and binary mounts.

use std::marker::PhantomData;

use fret_core::{NodeId, UiTree, layout::Length};
use fret_loader::{
    ENTRY_PORT_FLAG_INOUT, EXTERN_FLAG_READONLY, EntryPortKind, OP_LOAD_PARAM, blake3_64,
};
use fret_render::Color;

use crate::{DataStore, MountId, PathId, UiValue, patch::MountedBlueprint};

use super::{ExternType, MountedBundle, build, pools, vm};

/// Bundle-local token coordinates and the stable authored key they identify.
#[derive(Debug, Clone, Copy)]
pub struct RawTokenHandle {
    schema: u16,
    slot: u16,
    key: &'static str,
}

impl RawTokenHandle {
    /// Creates a handle for the emitted schema and slot, with its qualified authored key.
    pub const fn new(schema: u16, slot: u16, key: &'static str) -> Self {
        Self { schema, slot, key }
    }

    /// Returns the ABI schema ID.
    pub const fn schema(self) -> u16 {
        self.schema
    }
    /// Returns the slot within the schema.
    pub const fn slot(self) -> u16 {
        self.slot
    }
    /// Returns the fully qualified authored key.
    pub const fn key(self) -> &'static str {
        self.key
    }
}

/// A typed token address emitted once for reuse across frames.
#[derive(Debug)]
pub struct TokenHandle<T>(RawTokenHandle, PhantomData<fn() -> T>);

impl<T> Copy for TokenHandle<T> {}
impl<T> Clone for TokenHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> TokenHandle<T> {
    /// Creates a query address for a token declared by the mounted package.
    pub const fn new(schema: u16, slot: u16, key: &'static str) -> Self {
        Self(RawTokenHandle::new(schema, slot, key), PhantomData)
    }

    /// Returns the underlying ABI address.
    pub const fn raw(self) -> RawTokenHandle {
        self.0
    }
}

/// A typed result decoded from the mounted theme cascade.
pub trait TokenValue: Sized {
    /// Decodes the canonical scalar and rejects a mismatched token kind.
    fn decode_token(value: UiValue) -> Option<Self>;
}

macro_rules! token_values {
    ($($ty:ty => $variant:ident),+ $(,)?) => {$(
        impl TokenValue for $ty {
            fn decode_token(value: UiValue) -> Option<Self> {
                match value {
                    UiValue::$variant(value) => Some(value),
                    _ => None,
                }
            }
        }
    )+};
}

token_values!(Color => Color, Length => Length, f64 => F64, i64 => I64, bool => Bool);

/// A retained entry that can supply generated host bindings.
pub trait HostBindableMount {
    /// Returns the namespace identifying this entry instance on its surface.
    fn mount_id(&self) -> MountId;
    /// Returns the selected entry name, including an authored public alias, when live.
    /// A package can expose several entries under the same host schema hash.
    fn mounted_entry_name(&self) -> Option<&str> {
        None
    }
    /// Returns the live App's binding ABI fingerprint.
    fn host_schema_hash(&self) -> Option<[u8; 16]>;
    /// Resolves a node handle declared by the entry instance.
    fn named_node(&self, name: &str) -> Option<NodeId>;
    /// Resolves a token through the live lexical cascade without allocating.
    fn resolve_raw_token(
        &self,
        tree: &UiTree,
        scope_node: NodeId,
        handle: RawTokenHandle,
    ) -> Option<UiValue>;
    /// Resolves and decodes a typed scalar token in the node's scope.
    fn resolve_token<T: TokenValue>(
        &self,
        tree: &UiTree,
        scope_node: NodeId,
        handle: TokenHandle<T>,
    ) -> Option<T>
    where
        Self: Sized,
    {
        T::decode_token(self.resolve_raw_token(tree, scope_node, handle.raw())?)
    }
    /// Checks that this live entry admits the path as a host write destination.
    fn owns_extern(&self, tree: &UiTree, store: &DataStore, path: PathId) -> bool;
    /// Checks the source and root destination of a published host proposal.
    /// Implementations that expose entry ports should also admit their own backings.
    fn owns_published_write(
        &self,
        tree: &UiTree,
        store: &DataStore,
        _source: NodeId,
        path: PathId,
    ) -> bool {
        self.owns_extern(tree, store, path)
    }
    /// Resolves the live backing path of a writable entry inout port.
    fn entry_port_path(&self, tree: &UiTree, store: &DataStore, port_id: u16) -> Option<PathId>;
    /// Assigns a defaulted entry inout port to the host before processing edits.
    fn claim_entry_port(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        port_id: u16,
    ) -> Option<PathId>;
}

impl HostBindableMount for MountedBundle {
    fn mounted_entry_name(&self) -> Option<&str> {
        (!self.instances.is_empty()).then(|| self.entry_name())
    }

    fn mount_id(&self) -> MountId {
        self.entry.namespace.clone()
    }

    fn host_schema_hash(&self) -> Option<[u8; 16]> {
        (!self.instances.is_empty()).then(|| MountedBundle::host_schema_hash(self))
    }

    fn named_node(&self, name: &str) -> Option<NodeId> {
        MountedBundle::named_node(self, name)
    }

    fn resolve_raw_token(
        &self,
        tree: &UiTree,
        scope_node: NodeId,
        handle: RawTokenHandle,
    ) -> Option<UiValue> {
        if self.tree != tree.id() || tree.kind(self.root).is_none() {
            return None;
        }
        tree.kind(scope_node)?;
        let index = if scope_node == self.root {
            None
        } else {
            Some(self.live_node_index(scope_node)?)
        };
        let image = self.style_image();
        let address = (handle.schema, handle.slot);
        if !image.pools.matches_token_key(address, handle.key) {
            return None;
        }
        let scope = tree.node_theme_scope(scope_node);
        let index = if scope.is_some() { index } else { None };
        let (token, _, _) = self.cascaded_token(image, index, handle.schema, handle.slot)?;
        match token.tag {
            0 => Some(UiValue::Color(vm::straight_color(
                token.words.map(f32::from_bits),
            ))),
            1 => pools::length(
                token.bits(),
                self.environment
                    .map_or(1.0, |env| env.effective_hud_scale()),
            )
            .map(UiValue::Length),
            2 | 4..=7 => Some(UiValue::F64(f64::from_bits(token.bits()))),
            3 => Some(UiValue::I64(token.bits() as i64)),
            8 => Some(UiValue::Bool(token.bits() != 0)),
            _ => None,
        }
    }

    fn owns_extern(&self, tree: &UiTree, store: &DataStore, path: PathId) -> bool {
        self.check_owner(tree, store).is_ok()
            && self
                .bus
                .externs
                .values()
                .any(|slot| slot.path == path && slot.descriptor.flags & EXTERN_FLAG_READONLY == 0)
    }

    fn owns_published_write(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        path: PathId,
    ) -> bool {
        self.check_owner(tree, store).is_ok()
            && (source == self.root || self.live_node_index(source).is_some())
            && (self.owns_extern(tree, store, path)
                || self
                    .publication_owner()
                    .is_some_and(|token| store.owns_bundle_state(token, path)))
    }

    fn entry_port_path(&self, tree: &UiTree, store: &DataStore, port_id: u16) -> Option<PathId> {
        self.check_owner(tree, store).ok()?;
        self.diagnostic_input_path(Some(0), OP_LOAD_PARAM, self.entry_parameter_slot(port_id)?)
    }

    fn claim_entry_port(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        port_id: u16,
    ) -> Option<PathId> {
        let path = self.entry_port_path(tree, store, port_id)?;
        store
            .claim_bundle_entry_port(self.publication_owner()?, path)
            .then_some(path)
    }
}

impl MountedBundle {
    pub(super) fn entry_port_contracts(&self) -> rustc_hash::FxHashMap<u16, crate::store::Extern> {
        let mut contracts = rustc_hash::FxHashMap::default();
        if self
            .entry_ports()
            .iter()
            .any(|port| port.flags & ENTRY_PORT_FLAG_INOUT != 0)
            && let Ok(ports) = self.reflected_entry_ports()
        {
            for port in ports {
                let Some((slot, ty)) = self
                    .entry_parameter_slot(port.descriptor.port_id)
                    .zip(port.type_id)
                else {
                    continue;
                };
                contracts.insert(
                    slot,
                    crate::store::Extern {
                        read_only: false,
                        secret: self
                            .bundle
                            .taint(ty)
                            .is_some_and(|taint| taint != fret_loader::TAINT_PUBLIC),
                        bundle_type: ExternType {
                            bundle: self.bundle.clone(),
                            record_fields: self.record_fields.clone(),
                            ty,
                            hash: port.descriptor.type_layout_hash,
                        },
                    },
                );
            }
        }
        contracts
    }

    fn entry_parameter_slot(&self, port_id: u16) -> Option<u16> {
        let descriptor = self.entry_ports().iter().find(|port| {
            port.port_id == port_id
                && port.port_kind == EntryPortKind::CompParam
                && port.flags & ENTRY_PORT_FLAG_INOUT != 0
        })?;
        let owner = self.rom.owners.get(&self.instances.first()?.owner)?;
        build::parameter_records(owner).find_map(|(_, record)| {
            let name = self.bundle.string(record.symbol)?;
            let &[slot] = owner.payload(record) else {
                return None;
            };
            (blake3_64(name.as_bytes()) == descriptor.port_name_hash)
                .then(|| u16::try_from(slot).ok())
                .flatten()
        })
    }
}

impl MountedBlueprint {
    /// Looks up a source token by its qualified name. Resolution checks the scalar type
    /// and revalidates the name against the live schema after a reload.
    pub fn token_handle<T: TokenValue>(&self, key: &'static str) -> Option<TokenHandle<T>> {
        let pools = &self.mounted_bundle()?.style_image().pools;
        let &(schema, slot) = pools.token_names.get(key.trim_start_matches('$'))?;
        Some(TokenHandle::new(schema, slot, key))
    }
}

impl HostBindableMount for MountedBlueprint {
    fn mounted_entry_name(&self) -> Option<&str> {
        self.mounted_bundle()?.mounted_entry_name()
    }

    fn mount_id(&self) -> MountId {
        self.namespace().clone()
    }
    fn host_schema_hash(&self) -> Option<[u8; 16]> {
        MountedBlueprint::host_schema_hash(self)
    }
    fn named_node(&self, name: &str) -> Option<NodeId> {
        MountedBlueprint::named_node(self, name)
    }

    fn resolve_raw_token(
        &self,
        tree: &UiTree,
        scope_node: NodeId,
        handle: RawTokenHandle,
    ) -> Option<UiValue> {
        self.mounted_bundle()?
            .resolve_raw_token(tree, scope_node, handle)
    }

    fn owns_extern(&self, tree: &UiTree, store: &DataStore, path: PathId) -> bool {
        self.mounted_bundle()
            .is_some_and(|mount| mount.owns_extern(tree, store, path))
    }

    fn owns_published_write(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        path: PathId,
    ) -> bool {
        self.mounted_bundle()
            .is_some_and(|mount| mount.owns_published_write(tree, store, source, path))
    }

    fn entry_port_path(&self, tree: &UiTree, store: &DataStore, port_id: u16) -> Option<PathId> {
        self.mounted_bundle()?.entry_port_path(tree, store, port_id)
    }

    fn claim_entry_port(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        port_id: u16,
    ) -> Option<PathId> {
        self.mounted_bundle()?
            .claim_entry_port(tree, store, port_id)
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use crate::{
        parse_blueprint,
        runtime::{BundleMountOptions, FretBundle},
    };

    #[test]
    fn claiming_a_record_routes_existing_fields_to_the_host_across_reload() {
        use crate::{
            EditMode, MountSettleContext, PathStep, SettleBackend, SettleToken, StackPath,
            TargetSlot, UiAction, ValueTaint, WriteContext, WriteLens, WriteRejection,
            WriterAuthority,
        };
        use fret_core::{
            ChangeReason, ChangeSource, CoreEditProposal, EditPhase, SeatId, TransactionId,
        };
        struct Toggle<'s>(bool, SettleToken<'s>);

        impl<'s> WriteLens<'s> for Toggle<'s> {
            type Target = bool;

            fn into_token(self) -> SettleToken<'s> {
                self.1
            }

            fn apply_and_extract(
                self,
                staged: &mut bool,
            ) -> Result<(SettleToken<'s>, crate::ExtractLeaf<bool>), WriteRejection> {
                *staged = self.0;
                Ok((self.1, |value, steps| {
                    steps.is_empty().then_some((*value).into())
                }))
            }
        }

        const SOURCE: &str = r#"@fret(1)
struct Settings { checked: Bool, count: Int }
export component Main(inout prefs: Settings = { checked: false, count: 7 }) {
    col {
        row &toggle(value <=>? prefs.checked)
        text("stable")
    }
}"#;
        let bundle = FretBundle::compile_single_module(SOURCE).unwrap();
        let next = FretBundle::compile_single_module(&SOURCE.replace("stable", "updated")).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default();
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let other = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let port = mount.entry_ports()[0].port_id;
        let node = mount.named_node("toggle").unwrap();
        let leaf = mount.node_write_binding(node, "value").unwrap().path;
        assert_eq!(
            store.writer_authority(leaf),
            WriterAuthority::MountedLocalPath(leaf)
        );
        let root = mount.claim_entry_port(&tree, &mut store, port).unwrap();
        assert_eq!(
            store.writer_authority(leaf),
            WriterAuthority::HostPath(leaf)
        );
        let mut domain = false;
        for accept in [true, false] {
            let node = mount.named_node("toggle").unwrap();
            let leaf = mount.node_write_binding(node, "value").unwrap().path;
            assert_eq!(
                store.writer_authority(leaf),
                WriterAuthority::HostPath(leaf)
            );
            assert_eq!(store.get(leaf), Some(&UiValue::Bool(!accept)));
            let occupant = tree.occupant_id(node).unwrap();
            let tx = TransactionId::allocate();
            let mut proposal = CoreEditProposal::absolute(
                tx,
                EditPhase::Commit,
                accept.into(),
                ChangeReason::Drag,
                SeatId::PRIMARY,
                tree.surface_origin(mount.root()),
            )
            .with_occupant(occupant);
            proposal.writer = Some(store.writer_authority(leaf));
            assert!(tree.queue_path_proposal(
                occupant,
                leaf,
                None,
                ChangeSource::Mouse,
                proposal,
                false
            ));
            let batch = store.publish_frame(&mut tree, []).unwrap();
            assert!(batch.settlements.is_empty());
            let [published] = batch.actions.as_slice() else {
                panic!("{:?}", batch.actions)
            };
            assert!(
                matches!(&published.action, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::List(values)), .. }
                if *path == root && values.as_ref() == [UiValue::Bool(accept), UiValue::I64(7)])
            );
            assert_eq!(store.get(leaf), Some(&UiValue::Bool(!accept)));
            assert!(published.resolve_write(&UiTree::new(), &store).is_none());
            let mut missing = published.clone();
            missing.edit = None;
            assert!(missing.resolve_write(&tree, &store).is_none());
            let mut unrelated = published.clone();
            unrelated.writer = Some(WriterAuthority::HostPath(store.path("unrelated")));
            assert!(unrelated.resolve_write(&tree, &store).is_none());
            let mut direct = published.clone();
            direct.writer = Some(WriterAuthority::HostPath(root));
            assert_eq!(
                direct.resolve_write(&tree, &store).as_ref(),
                Some(&direct.action)
            );
            let wrong =
                MountSettleContext::new(&other, &mut tree, &mut store, |_, _, _, _| unreachable!());
            assert!(wrong.resolve_published_write(published).is_none());
            let mut receipts = Vec::new();
            let mut backend =
                MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, key, outcome| {
                    receipts.push((key.clone(), outcome))
                });
            assert_eq!(backend.mounted_entry_name(), Some("Main"));
            let action = backend.resolve_published_write(published).unwrap();
            assert!(
                matches!(action, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::Bool(value)), tx: id, .. }
                if path == leaf && value == accept && id == tx)
            );
            let ctx = WriteContext::new(EditPhase::Commit, SeatId::PRIMARY, tx, ValueTaint::Public)
                .with_edit_key(&action);
            let token = SettleToken::new(
                &mut backend,
                TargetSlot::EntryPort {
                    mount: mount.mount_id(),
                    port_id: port,
                },
                StackPath::default().descend(PathStep::Index(0)).unwrap(),
                ctx,
            );
            let result =
                Toggle(accept, token.at_subtree()).settle_commit_only(&mut domain, ctx, |staged| {
                    assert_eq!(*staged, accept);
                    if accept {
                        return Ok(());
                    }
                    Err(WriteRejection {
                        code: "denied".into(),
                        message: "Rejected".into(),
                    })
                });
            assert_eq!(result.is_ok(), accept);
            assert!(domain);
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].0, action);
            if accept {
                assert_eq!(
                    receipts[0].1,
                    Ok((true.into(), store.revision(root).unwrap()))
                );
            } else {
                assert_eq!(receipts[0].1.as_ref().unwrap_err().code, "denied");
            }
            assert_eq!(store.get(leaf), Some(&UiValue::Bool(true)));
            if accept {
                mount
                    .reload(&next, "Main", &mut tree, &mut store, options)
                    .unwrap();
                assert_eq!(mount.entry_port_path(&tree, &store, port), Some(root));
            }
        }
    }

    #[test]
    fn typed_tokens_match_the_lexical_cascade_without_allocating() {
        const SOURCE: &str = r##"@fret(1)
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
theme dark for Palette { ink = #333 }
export component App() {
    col &outer @theme(apply: light) {
        col &inner @theme(apply: dark) {
            frame &leaf(bg: $Palette.ink)
        }
    }
}
"##;
        let check = |tree: &UiTree, mount: &dyn HostBindableMount| {
            assert_eq!(mount.mounted_entry_name(), Some("App"));
            let outer = mount.named_node("outer").unwrap();
            let leaf = mount.named_node("leaf").unwrap();
            let ink = TokenHandle::<Color>::new(2, 0, "Palette.ink");
            let expected = tree.style(leaf).unwrap().background;
            let bytes = allocation_counter::measure(|| {
                let query = |node| {
                    Color::decode_token(mount.resolve_raw_token(tree, node, ink.raw()).unwrap())
                };
                assert_eq!(query(outer), Some(Color::WHITE));
                assert_eq!(query(leaf), Some(expected));
                assert!(
                    mount
                        .resolve_raw_token(tree, leaf, RawTokenHandle::new(2, 0, "Palette.missing"))
                        .is_none()
                );
            });
            assert_ne!(expected, Color::WHITE);
            assert_eq!(bytes.bytes_total, 0);
        };
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let bundle = FretBundle::compile_single_module(SOURCE).unwrap();
        let mount = bundle
            .mount("App", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        check(&tree, &mount);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mount = crate::patch::mount_blueprint(
            &mut tree,
            &mut store,
            parse_blueprint(SOURCE).unwrap(),
            "App",
            None,
        )
        .unwrap();
        check(&tree, &mount);
        let leaf = mount.named_node("leaf").unwrap();
        assert!(
            mount
                .resolve_token(&tree, leaf, TokenHandle::<bool>::new(2, 0, "Palette.ink"))
                .is_none()
        );
    }
}
