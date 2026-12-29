use std::{collections::BTreeSet, ptr, time::Duration};

use fret_base::{
    BaseRuntime, CONTROL_TAGS, EditKey, UiSurfaceRuntime, WriteOutcome, WriteRejection,
};
use fret_core::{
    ChangeReason, Direction, FrameClockSample, InputEvent, NodeEligibility, NodeId, NodeKind,
    NodeStyle, OccupantId, SeatId, UiAction, UiTree,
    input::DispatchOptions,
    layout::ViewportMetrics,
    paint::PaintCache,
    semantics::{A11yAnnouncementCursor, A11yCursor, LiveRegion, SemanticsFlags},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, PathId, SurfaceEnvironment,
    frame::{PublishedAction, PublishedBatch, SettlementOutcome, SurfaceFrame, SurfaceFrameInput},
    patch::VirtualAdapters,
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
};
use fret_loader::{
    DOMAIN_HOSTABI, EXTERN_FLAG_CONTAINS_SECRET, EXTERN_FLAG_IS_OUTER_SECRET, MountProfile,
    SectionKind, blake3_64, blake3_128_domain,
};
use fret_render::DrawList;

use crate::{
    abi::*,
    arena::{Allocator, Buffer, Owned},
    packet::{FretRenderPacket, PacketBuilder},
    sync::*,
    telemetry::{FretTelemetryIngress, TelemetryBindings},
    virtual_rows::{FretVirtualWindowDesc, build_virtual_window, virtual_adapter_status},
};

const DEFAULT_ASSET_BYTES: u32 = 8 * 1024 * 1024;
const DEFAULT_WINDOW_ROWS: u32 = 1024;

pub(crate) struct Session {
    pub(crate) ingress: Owned<FretTelemetryIngress>,
    pub(crate) symbols: Symbols,
    pub(crate) actions: ActionTape,
    ui: Ui,
    exposures: Exposures,
    bindings: TelemetryBindings,
    packet: PacketBuilder,
    size: SurfaceSize,
    clock: FrameClockSample,
    rows: FretVirtualSource,
    staged_rows: VirtualAdapters,
    max_rows: u32,
    pub(crate) max_asset: usize,
    active: Buffer<Lease>,
    pending: Buffer<Lease>,
    next_receipt: u64,
    a11y: A11yStream,
    suspended: bool,
}

pub(crate) struct AppAsset<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) entry: &'a str,
    pub(crate) host_schema_hash: [u8; 16],
    pub(crate) externs: &'a [&'a str],
    pub(crate) actions: &'a [&'a str],
    pub(crate) input_roles: &'a [(&'a str, SeatId)],
}

struct App {
    mount: MountedBundle,
    extern_paths: Vec<PathId>,
}

#[derive(Clone, Copy)]
enum Exposure {
    Live {
        occupant: OccupantId,
        generation: u32,
    },
    Free(Option<usize>),
}

struct Exposures {
    slots: Buffer<Exposure>,
    by_node: ReverseIndex,
    free: Option<usize>,
    cursor: Option<A11yCursor>,
}

impl Exposures {
    fn new(allocator: Allocator) -> Self {
        Self {
            slots: Buffer::new(allocator),
            by_node: ReverseIndex::new(allocator),
            free: None,
            cursor: None,
        }
    }

    fn find(&self, node: NodeId) -> Option<usize> {
        self.by_node.find(self.by_node.hash(node), |index| {
            matches!(self.slots[index], Exposure::Live { occupant, .. } if occupant.node == node)
        })
    }

    fn reclaim_slot(&mut self, index: usize, tree: &UiTree) {
        if let Exposure::Live { occupant, .. } = self.slots[index]
            && !occupant.is_live_in(tree)
        {
            self.by_node.remove(self.by_node.hash(occupant.node), index);
            self.slots[index] = Exposure::Free(self.free);
            self.free = Some(index);
        }
    }

    fn reclaim(&mut self, tree: &UiTree) {
        let Some(cursor) = &mut self.cursor else {
            return;
        };
        // Removal and occupant rotation are both published by the retained tree. A lagged
        // cursor can recover once from the live slots without scanning on every exposure.
        match cursor.changes(tree) {
            Ok(changes) => {
                for (node, _) in changes {
                    if let Some(index) = self.find(node) {
                        self.reclaim_slot(index, tree);
                    }
                }
            }
            Err(_) => {
                for index in 0..self.slots.len() {
                    self.reclaim_slot(index, tree);
                }
            }
        }
        if self.by_node.is_empty() {
            self.cursor = None;
        }
    }

    fn expose(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        issue: impl FnOnce() -> FretResult<u32>,
    ) -> FretResult<FretNodeHandle> {
        if tree.is_exiting_snapshot(node) {
            return Err(FRET_ERR_STALE_HANDLE);
        }
        let occupant = tree.occupant_id(node).ok_or(FRET_ERR_STALE_HANDLE)?;
        if let Some(index) = self.find(node) {
            if let Exposure::Live {
                occupant: previous,
                generation,
            } = self.slots[index]
                && previous == occupant
            {
                return Ok(FretNodeHandle {
                    id: handle_id(generation, index),
                });
            }
            self.reclaim_slot(index, tree);
        }
        let index = self.free.unwrap_or(self.slots.len());
        if index >= u32::MAX as usize {
            return Err(FRET_ERR_CAPACITY);
        }
        if self.free.is_none() {
            self.slots.reserve(1)?;
        }
        self.by_node.reserve_insert()?;
        let generation = issue()?;
        let entry = Exposure::Live {
            occupant,
            generation,
        };
        if let Some(Exposure::Free(next)) = self.slots.get_mut(index) {
            self.free = *next;
            self.slots[index] = entry;
        } else {
            self.slots.push_reserved(entry);
        }
        self.by_node.insert_reserved(self.by_node.hash(node), index);
        // Keep history storage warm across mutations while handles are live.
        self.cursor
            .get_or_insert_with(|| tree.subscribe_a11y_structure());
        Ok(FretNodeHandle {
            id: handle_id(generation, index),
        })
    }

    fn resolve(&self, tree: &UiTree, node: FretNodeHandle) -> FretResult<OccupantId> {
        let (generation, index) = split_handle(node.id)?;
        match self.slots.get(index).copied() {
            Some(Exposure::Live {
                occupant,
                generation: issued,
            }) if generation == issued
                && occupant.is_live_in(tree)
                && !tree.is_exiting_snapshot(occupant.node) =>
            {
                Ok(occupant)
            }
            _ => Err(FRET_ERR_STALE_HANDLE),
        }
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.by_node.clear();
        self.free = None;
        self.cursor = None;
    }
}

#[derive(Clone, Copy)]
struct Lease {
    receipt_id: u64,
    tx: u64,
    source_identity: u64,
    source: NodeId,
    kind: u32,
    mode: u32,
    seat: u32,
    source_kind: u32,
    channel: u32,
    action: Option<fret_core::ActionId>,
    path: Option<fret_data::PathId>,
    key: Option<EditKey>,
}

impl Lease {
    fn matches(self, other: Self) -> bool {
        self.tx == other.tx
            && self.source_identity == other.source_identity
            && self.action == other.action
            && self.path == other.path
            && self.channel == other.channel
    }

    fn is_current(self, controls: &BaseRuntime) -> bool {
        self.key.is_some_and(|key| {
            controls
                .state(key.control)
                .and_then(|state| state.edit_key())
                == Some(key)
        })
    }

    fn name(self, store: &DataStore) -> &str {
        self.action
            .and_then(|action| store.action_interner().resolve(action))
            .or_else(|| self.path.and_then(|path| store.resolve_path(path)))
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy)]
struct SurfaceSize {
    logical: [f32; 2],
    scale: f32,
}

impl SurfaceSize {
    const DEFAULT: Self = Self {
        logical: [640.0, 480.0],
        scale: 1.0,
    };

    fn changed(self, [width, height, scale]: [f32; 3]) -> FretResult<Self> {
        if [width, height, scale]
            .into_iter()
            .any(|v| !v.is_finite() || v < 0.0)
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let next = Self {
            logical: [
                if width == 0.0 { self.logical[0] } else { width },
                if height == 0.0 {
                    self.logical[1]
                } else {
                    height
                },
            ],
            scale: if scale == 0.0 { self.scale } else { scale },
        };
        if next
            .logical
            .into_iter()
            .any(|side| side * next.scale > 16_384.0 || side * next.scale < 1.0)
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        Ok(next)
    }

    fn metrics(self, root: NodeId, clock: FrameClockSample) -> SurfaceFrameInput {
        SurfaceFrameInput::new(
            root,
            ViewportMetrics::new(self.logical),
            self.scale,
            clock.dt_seconds,
        )
        .with_clock(clock)
    }

    fn environment(self) -> SurfaceEnvironment {
        SurfaceEnvironment::new(ViewportMetrics::new(self.logical), self.scale, self.scale)
    }
}

struct Ui {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    app: Option<App>,
    root: NodeId,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
    announcements: A11yAnnouncementCursor,
    pending_bundle_batch: Option<PendingBundleBatch>,
}

struct PendingBundleBatch {
    batch: PublishedBatch,
    stage: BatchStage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchStage {
    Projection,
    Settlement,
    Delivery,
}

impl Ui {
    fn new(direction: Direction) -> Self {
        let mut tree = UiTree::new();
        tree.set_root_language(direction, None);
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let announcements = tree.subscribe_a11y_announcements(root);
        Self {
            tree,
            store: DataStore::new(),
            controls: BaseRuntime::default(),
            app: None,
            root,
            text: TextLayoutCache::new(),
            paint: PaintCache::new(),
            list: DrawList::new(),
            announcements,
            pending_bundle_batch: None,
        }
    }

    fn surface_runtime(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut self.paint,
                draw_list: &mut self.list,
            },
            &mut self.controls,
        )
    }

    fn publish(
        &mut self,
        size: SurfaceSize,
        clock: FrameClockSample,
        paint: bool,
    ) -> FretResult<()> {
        let root = self.root;
        let metrics = size.metrics(root, clock);
        metrics.publish_metrics(&self.tree, &mut self.store);
        if let Some(app) = &mut self.app {
            app.mount.set_surface_environment(size.environment());
        }
        self.flush_bundle()?;
        let elapsed =
            Duration::try_from_secs_f32(clock.dt_seconds).map_err(|_| FRET_ERR_INVALID_ARGUMENT)?;
        let revision = self.store.value_revision();
        let publish = self.pending_bundle_batch.is_none();
        let published = {
            let mut runtime = self.surface_runtime();
            runtime.set_frame_metrics(metrics);
            if paint {
                runtime.frame.tree.admit_anim_frame_requests(root);
                runtime.advance(elapsed);
            }
            publish
                .then(|| runtime.publish([], |_, _, _, _| {}))
                .transpose()
                .map_err(|_| FRET_ERR_REJECTED)?
        };
        if let Some(batch) = published {
            // Publication committed local writes and drained the actions. Retain the batch
            // across projection and delivery failures.
            self.pending_bundle_batch = Some(PendingBundleBatch {
                batch,
                stage: BatchStage::Projection,
            });
            if self.store.value_revision() != revision {
                self.flush_bundle()?;
            }
        }
        let pending = self.pending_bundle_batch.as_mut().expect("published batch");
        if pending.stage == BatchStage::Projection {
            // On retry, the flush at the start of this call projected the committed writes.
            pending.stage = BatchStage::Settlement;
        }
        if pending.stage == BatchStage::Settlement {
            if let Some(app) = &self.app {
                self.controls.settle_bundle_edits(
                    &mut self.tree,
                    &mut self.store,
                    &app.mount,
                    &pending.batch.settlements,
                );
            }
            pending.stage = BatchStage::Delivery;
        }
        let mut runtime = self.surface_runtime();
        if paint {
            runtime
                .finish_with_context(
                    metrics,
                    (),
                    |(), input, tree, text| input.layout(tree, text),
                    |()| None,
                )
                .map_err(|_| FRET_ERR_REJECTED)?;
        } else {
            runtime
                .layout_for_input(metrics, SurfaceFrameInput::layout)
                .map_err(|_| FRET_ERR_REJECTED)?;
        }
        Ok(())
    }

    fn flush_bundle(&mut self) -> FretResult<()> {
        if let Some(app) = &mut self.app {
            self.controls
                .flush_bundle(&mut self.tree, &mut self.store, &mut app.mount)
                .map_err(|_| FRET_ERR_REJECTED)?;
        }
        Ok(())
    }

    fn dispatch(&mut self, event: InputEvent) -> bool {
        self.controls
            .dispatch(
                &mut self.tree,
                &mut self.store,
                self.root,
                event,
                DispatchOptions::default(),
            )
            .consumed
    }
}

impl Session {
    fn track_occupants<T>(&mut self, mutate: impl FnOnce(&mut Self) -> T) -> T {
        let result = mutate(self);
        self.exposures.reclaim(&self.ui.tree);
        result
    }

    pub(crate) fn new(
        allocator: Allocator,
        desc: FretSessionDesc,
        limits: FretSessionLimits,
    ) -> FretResult<Self> {
        let size = SurfaceSize::DEFAULT.changed([desc.width, desc.height, desc.scale])?;
        if desc.action_capacity > 65_536
            || desc.action_str_capacity > DEFAULT_ASSET_BYTES
            || desc.rows.pull_fn.is_none() && desc.rows.count != 0
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let direction = match desc.direction {
            FRET_DIRECTION_LTR => Direction::Ltr,
            FRET_DIRECTION_RTL => Direction::Rtl,
            _ => return Err(FRET_ERR_INVALID_ARGUMENT),
        };
        Ok(Self {
            ingress: Owned::new(FretTelemetryIngress::default(), allocator)?,
            symbols: Symbols::new(allocator),
            actions: ActionTape::new(
                allocator,
                reserve(desc.action_capacity, 64),
                reserve(desc.action_str_capacity, 4096),
            )?,
            ui: Ui::new(direction),
            exposures: Exposures::new(allocator),
            bindings: TelemetryBindings::default(),
            packet: PacketBuilder::new(allocator),
            size,
            clock: FrameClockSample {
                frame_epoch: 0,
                dt_seconds: 0.0,
                monotonic_ns: 0,
            },
            rows: desc.rows,
            staged_rows: VirtualAdapters::default(),
            max_rows: if limits.max_virtual_rows == 0 {
                DEFAULT_WINDOW_ROWS
            } else {
                limits.max_virtual_rows.min(DEFAULT_WINDOW_ROWS)
            },
            max_asset: reserve(
                limits.max_asset_bytes.min(DEFAULT_ASSET_BYTES),
                DEFAULT_ASSET_BYTES as usize,
            ),
            active: Buffer::new(allocator),
            pending: Buffer::new(allocator),
            next_receipt: 1,
            a11y: A11yStream::new(allocator),
            suspended: false,
        })
    }

    pub(crate) fn load(&mut self, asset: AppAsset<'_>) -> FretResult<()> {
        self.track_occupants(|session| session.load_asset(asset))
    }

    fn load_asset(&mut self, asset: AppAsset<'_>) -> FretResult<()> {
        if self.ui.app.is_some() {
            return Err(FRET_ERR_BUSY);
        }
        let AppAsset {
            bytes,
            entry,
            host_schema_hash,
            externs,
            actions,
            input_roles,
        } = asset;
        let profile = MountProfile::default()
            .with(|profile| profile.max_app_bundle_bytes = self.max_asset as u32);
        let bundle = FretBundle::from_fretb(bytes, &profile).map_err(|_| FRET_ERR_ASSET)?;
        let host_bus = bundle
            .section(SectionKind::HostBusBindings)
            .ok_or(FRET_ERR_ASSET)?;
        if bundle.header().binding_hash != host_schema_hash
            || blake3_128_domain(DOMAIN_HOSTABI, &[], host_bus) != host_schema_hash
        {
            return Err(FRET_ERR_ASSET);
        }
        let bus = bundle.host_bus().ok_or(FRET_ERR_ASSET)?;
        let public_externs: BTreeSet<_> = (0..bus.header.extern_count as usize)
            .filter_map(|index| bus.extern_slot(index))
            .filter(|desc| {
                desc.flags & (EXTERN_FLAG_IS_OUTER_SECRET | EXTERN_FLAG_CONTAINS_SECRET) == 0
            })
            .map(|desc| desc.key_hash)
            .collect();
        let mut extern_paths: Vec<_> = externs
            .iter()
            .filter(|name| public_externs.contains(&blake3_64(name.as_bytes())))
            .map(|name| self.ui.store.path(name))
            .collect();
        extern_paths.sort_unstable();
        extern_paths.dedup();
        let mut role_names = BTreeSet::new();
        if input_roles
            .iter()
            .any(|(name, _)| !fret_data::patch::valid_input_role(name) || !role_names.insert(*name))
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let input_roles: Vec<_> = input_roles
            .iter()
            .map(|&(name, seat)| (name.into(), seat))
            .collect();
        let mut mount = bundle
            .mount(
                if entry.is_empty() { "Main" } else { entry },
                &mut self.ui.tree,
                &mut self.ui.store,
                BundleMountOptions::default()
                    .with_extern_paths(&extern_paths)
                    .with_actions(actions)
                    .with_input_roles(&input_roles)
                    .with_tags(CONTROL_TAGS)
                    .with(|options| options.host_schema_hash = Some(host_schema_hash))
                    .with_environment(self.size.environment())
                    .with_virtual_adapters(&self.staged_rows)
                    .with(|options| options.profile = profile),
            )
            .map_err(|_| FRET_ERR_ASSET)?;
        if self
            .ui
            .controls
            .attach_bundle(&mut self.ui.tree, &mut self.ui.store, &mount)
            .is_err()
        {
            let _ = mount.unmount(&mut self.ui.tree, &mut self.ui.store);
            return Err(FRET_ERR_ASSET);
        }
        let root = mount.root();
        self.ui.announcements = self.ui.tree.subscribe_a11y_announcements(root);
        let _ = self.ui.tree.remove_subtree(self.ui.root);
        self.ui.root = root;
        self.ui.app = Some(App {
            mount,
            extern_paths,
        });
        self.staged_rows = VirtualAdapters::default();
        Ok(())
    }

    pub(crate) fn unload(&mut self) -> FretResult<()> {
        if self.ui.app.is_none() {
            return Err(FRET_ERR_NOT_FOUND);
        }
        self.cancel(FRET_CANCEL_HOST)?;
        let app = self.ui.app.take().ok_or(FRET_ERR_NOT_FOUND)?;
        self.ui
            .controls
            .unmount_bundle(&mut self.ui.tree, &mut self.ui.store, app.mount)
            .map_err(|_| FRET_ERR_REJECTED)?;
        self.ui.root = self.ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        self.ui.announcements = self.ui.tree.subscribe_a11y_announcements(self.ui.root);
        self.ui.pending_bundle_batch = None;
        self.exposures.clear();
        self.bindings = TelemetryBindings::default();
        self.tick_telemetry();
        Ok(())
    }

    pub(crate) fn register_font(&mut self, bytes: &[u8]) -> FretResult<()> {
        if bytes.len() > self.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        if self.ui.text.register_font_bytes(bytes) == 0 {
            return Err(FRET_ERR_ASSET);
        }
        Ok(())
    }

    pub(crate) fn patch(&mut self, tape: &[u8]) -> FretResult<()> {
        if tape.len() > self.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        let extern_paths = self
            .ui
            .app
            .as_ref()
            .map_or(&[][..], |app| &app.extern_paths);
        apply_patch(
            tape,
            &self.symbols,
            &mut self.ui.store,
            extern_paths,
            &mut self.actions,
        )
    }

    pub(crate) fn render(&mut self, desc: FretFrameDesc) -> FretResult<FretRenderPacket> {
        let size = self.size.changed([desc.width, desc.height, desc.scale])?;
        let clock = FrameClockSample {
            frame_epoch: self
                .clock
                .frame_epoch
                .checked_add(1)
                .ok_or(FRET_ERR_CAPACITY)?,
            monotonic_ns: if desc.monotonic_ns == 0 {
                self.clock.monotonic_ns
            } else {
                desc.monotonic_ns
            },
            dt_seconds: desc.delta_seconds,
        };
        if clock.monotonic_ns < self.clock.monotonic_ns
            || Duration::try_from_secs_f32(clock.dt_seconds).is_err()
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        self.size = size;
        self.clock = clock;
        self.tick_telemetry();
        self.publish(true)?;
        self.packet
            .prepare(&self.ui.list, &self.ui.text, size.logical, size.scale)
    }

    pub(crate) fn input(&mut self, event: InputEvent) -> FretResult<bool> {
        if self.suspended {
            return Err(FRET_ERR_BUSY);
        }
        self.tick_telemetry();
        self.publish(false)?;
        let consumed = self.track_occupants(|session| session.ui.dispatch(event));
        self.publish(false)?;
        Ok(consumed)
    }

    pub(crate) fn resume(&mut self) -> FretResult<()> {
        if self.suspended {
            // Drain abandoned controller effects before accepting new input.
            self.publish(false)?;
            self.ui.dispatch(InputEvent::WindowFocus(true));
            self.suspended = false;
        }
        Ok(())
    }

    pub(crate) fn cancel(&mut self, reason: u32) -> FretResult<()> {
        if !matches!(
            reason,
            FRET_CANCEL_CONTROLLER_DISCONNECTED | FRET_CANCEL_OS_OVERLAY | FRET_CANCEL_HOST
        ) {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        if self.suspended {
            return Ok(());
        }
        let bytes = self.active.iter().try_fold(0usize, |bytes, lease| {
            bytes
                .checked_add(lease.name(&self.ui.store).len())
                .ok_or(FRET_ERR_CAPACITY)
        })?;
        self.actions.prepare_append(self.active.len(), bytes)?;
        // Terminate every published Begin in its original order. The controller's later
        // publication may omit a Cancel if a node vanished, or may carry duplicate Cancels.
        for lease in self.active.iter().copied() {
            let pod = cancel_pod(&self.ui.store, &mut self.actions.strings(), lease, reason);
            self.actions.actions.push_reserved(pod);
        }
        self.active.clear();
        for key in self.pending.iter().filter_map(|lease| lease.key) {
            self.ui.controls.cancel_receipt(&mut self.ui.tree, key);
        }
        self.pending.clear();
        if let Some(node) = self.ui.tree.focused() {
            self.ui.tree.cancel_node_edits(node);
        }
        self.suspended = true;
        self.ui.dispatch(InputEvent::WindowFocus(false));
        Ok(())
    }

    pub(crate) fn settle(
        &mut self,
        transaction: u64,
        accepted: bool,
        message: &str,
    ) -> FretResult<()> {
        let mut matches = self.pending.iter().filter(|lease| lease.tx == transaction);
        let receipt = matches.next().ok_or(FRET_ERR_STALE_HANDLE)?.receipt_id;
        if matches.next().is_some() {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        self.settle_receipt(receipt, accepted, message)
    }

    pub(crate) fn settle_receipt(
        &mut self,
        receipt_id: u64,
        accepted: bool,
        message: &str,
    ) -> FretResult<()> {
        let lease = self
            .pending
            .iter()
            .find(|lease| lease.receipt_id == receipt_id)
            .copied()
            .ok_or(FRET_ERR_STALE_HANDLE)?;
        let transaction = lease.tx;
        let key = lease.key.ok_or(FRET_ERR_STALE_HANDLE)?;
        let (outcome, revision) = if accepted {
            let path = lease.path.ok_or(FRET_ERR_INVALID_ARGUMENT)?;
            let canonical = self
                .ui
                .store
                .public_value(path)
                .cloned()
                .ok_or(FRET_ERR_REJECTED)?;
            let revision = self.ui.store.revision(path).ok_or(FRET_ERR_REJECTED)?;
            (
                WriteOutcome::Accepted {
                    canonical,
                    revision,
                },
                revision,
            )
        } else {
            (
                WriteOutcome::Rejected(WriteRejection {
                    code: "ffi.host-rejected".into(),
                    message: message.into(),
                }),
                0,
            )
        };
        self.actions.prepare_append(1, message.len())?;
        let settled = self.track_occupants(|session| {
            let ui = &mut session.ui;
            ui.controls
                .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome)
        });
        let controls = &self.ui.controls;
        remove_leases(&mut self.pending, |other| {
            settled && other.receipt_id == receipt_id || !other.is_current(controls)
        });
        if !settled {
            return Err(FRET_ERR_STALE_HANDLE);
        }
        let name = self
            .actions
            .strings()
            .write(message.as_bytes())
            .expect("reserved settlement message");
        self.actions.actions.push_reserved(FretActionPod {
            kind: FRET_ACTION_SETTLEMENT,
            tx: transaction,
            source_identity: lease.source_identity,
            revision,
            status: if accepted { FRET_OK } else { FRET_ERR_REJECTED },
            name,
            ..Default::default()
        });
        Ok(())
    }

    pub(crate) fn locate(&self, key: &str) -> Option<NodeId> {
        let app = self.ui.app.as_ref()?;
        let tree = &self.ui.tree;
        app.mount
            .named_node(key)
            .filter(|&node| tree.kind(node).is_some() && !tree.is_exiting_snapshot(node))
            .or_else(|| {
                tree.find_by_key(self.ui.root, key)
                    .filter(|&node| !tree.is_exiting_snapshot(node))
            })
    }

    pub(crate) fn hit(&mut self, point: [f32; 2]) -> Option<NodeId> {
        self.tick_telemetry();
        self.ui.tree.hit_test(self.ui.root, point)
    }

    pub(crate) fn expose(
        &mut self,
        node: NodeId,
        issue: impl FnOnce() -> FretResult<u32>,
    ) -> FretResult<FretNodeHandle> {
        self.exposures.expose(&self.ui.tree, node, issue)
    }

    fn resolve(&self, node: FretNodeHandle) -> FretResult<OccupantId> {
        self.exposures.resolve(&self.ui.tree, node)
    }

    pub(crate) fn bind_telemetry(&mut self, lane: u32, node: FretNodeHandle) -> FretResult<()> {
        let target = self.resolve(node)?;
        self.bindings.bind(&self.ui.tree, lane, target)
    }

    pub(crate) fn tick_telemetry(&mut self) -> u32 {
        self.ingress
            .consume_latest(|sample| self.bindings.apply(&mut self.ui.tree, sample))
    }

    pub(crate) fn focus(&mut self, node: FretNodeHandle) -> FretResult<()> {
        let node = self.resolve(node)?.node;
        if self.suspended {
            return Err(FRET_ERR_BUSY);
        }
        if !self.ui.tree.set_focus_in(self.ui.root, node) {
            return Err(FRET_ERR_REJECTED);
        }
        Ok(())
    }

    pub(crate) fn announce(&mut self, text: &str, priority: u32) -> FretResult<()> {
        let priority = match priority {
            FRET_A11Y_POLITE => LiveRegion::Polite,
            FRET_A11Y_ASSERTIVE => LiveRegion::Assertive,
            _ => return Err(FRET_ERR_INVALID_ARGUMENT),
        };
        self.ui.tree.announce(self.ui.root, text, priority);
        Ok(())
    }

    pub(crate) fn a11y(&mut self) -> FretResult<FretA11yAlerts> {
        self.a11y.pull(&mut self.ui, self.suspended)
    }

    pub(crate) fn pull_rows(&self, first: u64, count: u32) -> FretResult<FretVirtualRows> {
        let available = self.rows.count.saturating_sub(first);
        let count = count
            .min(self.max_rows)
            .min(available.min(u64::from(u32::MAX)) as u32);
        if count == 0 {
            return Ok(FretVirtualRows::default());
        }
        let pull = self.rows.pull_fn.ok_or(FRET_ERR_INVALID_ARGUMENT)?;
        let mut out = FretVirtualRows::default();
        // SAFETY: The callback and user data are live throughout the session and its read borrows.
        let status = unsafe { pull(self.rows.user_data, first, count, &mut out) };
        if status != FRET_OK {
            return Err(status);
        }
        if out.count > count || out.reserved != 0 {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        if out.count == 0 {
            return Ok(FretVirtualRows::default());
        }
        checked_ptr(out.rows)?;
        Ok(out)
    }

    pub(crate) fn set_virtual_window(&mut self, desc: FretVirtualWindowDesc) -> FretResult<()> {
        if desc.adapter_id.len > self.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        // SAFETY: The ABI caller supplies readable descriptor bytes and provider callbacks
        // and state that remain live throughout the session and its retained snapshots.
        let (id, snapshot) = unsafe { build_virtual_window(self.rows, desc, self.max_rows)? };
        self.track_occupants(|session| {
            let ui = &mut session.ui;
            let Some(app) = &mut ui.app else {
                return session
                    .staged_rows
                    .insert(id, snapshot)
                    .map_err(virtual_adapter_status);
            };
            app.mount
                .set_virtual_adapter(&mut ui.tree, &mut ui.store, &id, snapshot)
                .map_err(|error| match error {
                    BundleError::VirtualAdapter(error) => virtual_adapter_status(error),
                    _ => FRET_ERR_ASSET,
                })?;
            ui.controls
                .reconcile_bundle(&mut ui.tree, &mut ui.store, &mut app.mount);
            Ok(())
        })
    }

    fn publish(&mut self, paint: bool) -> FretResult<()> {
        self.track_occupants(|session| session.ui.publish(session.size, session.clock, paint))?;
        if self.suspended {
            // Cancellation closed the host leases. Drain the abandoned controller effects.
            self.ui.pending_bundle_batch = None;
            Ok(())
        } else {
            self.record()
        }
    }

    fn record(&mut self) -> FretResult<()> {
        let ui = &self.ui;
        let pending = ui.pending_bundle_batch.as_ref().expect("published batch");
        debug_assert!(pending.stage == BatchStage::Delivery);
        let batch = &pending.batch;
        let deliverable = || {
            batch
                .actions
                .iter()
                .filter(|item| item.is_deliverable_in(&ui.tree))
        };
        let mut strings = ActionStrings::Measure(0);
        let mut count = batch.settlements.len();
        let mut begins = 0;
        let mut commits = 0;
        for item in deliverable() {
            let (pod, lease) = encode_action(ui, item, &mut strings)?;
            count += 1;
            match pod.phase {
                FRET_PHASE_BEGIN => begins += 1,
                FRET_PHASE_COMMIT if lease.is_some_and(|lease| lease.key.is_some()) => commits += 1,
                _ => {}
            }
        }
        self.next_receipt
            .checked_add(commits as u64)
            .ok_or(FRET_ERR_CAPACITY)?;
        self.active.reserve(begins)?;
        self.pending.reserve(commits)?;
        self.actions.prepare_append(count, strings.len())?;

        // Both passes read the same tree and store. All writes fit the reserved storage.
        for item in deliverable() {
            let (mut pod, lease) = encode_action(ui, item, &mut self.actions.strings())
                .expect("action encoding was validated before reserving");
            if let Some(lease) = lease {
                Self::record_lease(
                    &mut self.active,
                    &mut self.pending,
                    &mut self.next_receipt,
                    &mut pod,
                    lease,
                );
            }
            self.actions.actions.push_reserved(pod);
        }
        for receipt in &batch.settlements {
            remove_leases(&mut self.pending, |lease| {
                lease.tx == receipt.tx.0 && lease.source == receipt.occupant.node
            });
            let (status, revision) = match receipt.outcome {
                SettlementOutcome::Applied { revision } => (FRET_OK, revision),
                SettlementOutcome::Rejected => (FRET_ERR_REJECTED, 0),
                SettlementOutcome::Superseded => (FRET_ERR_BUSY, 0),
                SettlementOutcome::Retired => (FRET_ERR_STALE_HANDLE, 0),
            };
            self.actions.actions.push_reserved(FretActionPod {
                kind: FRET_ACTION_SETTLEMENT,
                tx: receipt.tx.0,
                source_identity: self.ui.tree.semantics_id(receipt.occupant.node),
                revision,
                status,
                ..Default::default()
            });
        }
        // Settlement, cancellation or rebinding can invalidate several edit keys at once.
        remove_leases(&mut self.pending, |lease| !lease.is_current(&ui.controls));
        self.ui.pending_bundle_batch = None;
        Ok(())
    }

    fn record_lease(
        active: &mut Buffer<Lease>,
        pending: &mut Buffer<Lease>,
        next_receipt: &mut u64,
        pod: &mut FretActionPod,
        mut lease: Lease,
    ) {
        match pod.phase {
            FRET_PHASE_BEGIN if !active.iter().any(|other| other.matches(lease)) => {
                active.push_reserved(lease);
            }
            FRET_PHASE_COMMIT | FRET_PHASE_CANCEL => {
                let cancel = pod.phase == FRET_PHASE_CANCEL;
                let comparison = |other: Lease| {
                    other.matches(lease)
                        || (cancel
                            && other.tx == lease.tx
                            && other.kind == lease.kind
                            && other.source == lease.source
                            && other.action == lease.action
                            && other.path == lease.path
                            && other.channel == lease.channel)
                };
                if cancel
                    && let Some(begin) = active.iter().copied().find(|lease| comparison(*lease))
                {
                    pod.source_identity = begin.source_identity;
                }
                remove_leases(active, comparison);
                remove_leases(pending, comparison);
                if !cancel && lease.key.is_some() {
                    lease.receipt_id = *next_receipt;
                    *next_receipt += 1;
                    pod.flags |= 2;
                    pod.revision = lease.receipt_id;
                    pending.push_reserved(lease);
                }
            }
            _ => {}
        }
    }
}

fn encode_action(
    ui: &Ui,
    item: &PublishedAction,
    tape: &mut ActionStrings<'_>,
) -> FretResult<(FretActionPod, Option<Lease>)> {
    let (source, seat, tx, source_kind) = match item.action {
        UiAction::Trigger {
            source,
            seat,
            tx,
            source_kind,
            ..
        }
        | UiAction::SetPath {
            source,
            seat,
            tx,
            source_kind,
            ..
        } => (source, seat, tx, source_kind),
        _ => {
            return Ok((
                FretActionPod {
                    kind: FRET_ACTION_OTHER,
                    status: FRET_ERR_UNSUPPORTED,
                    ..Default::default()
                },
                None,
            ));
        }
    };
    let mut pod = FretActionPod {
        tx: item.edit.as_ref().map_or(tx, |edit| edit.tx).0,
        source_identity: ui.tree.semantics_id(source),
        seat: seat.0,
        source_kind: source_code(source_kind),
        ..Default::default()
    };
    let (action, path) = match &item.action {
        UiAction::Trigger {
            action,
            payload,
            point,
            ..
        } => {
            pod.kind = FRET_ACTION_TRIGGER;
            let name = ui
                .store
                .action_interner()
                .resolve(*action)
                .unwrap_or_default();
            pod.name = tape.write(name.as_bytes())?;
            if let Some(payload) = payload {
                pod.payload = tape.value(payload)?;
            }
            if let Some(point) = point {
                pod.flags |= 1;
                pod.point_bits = point.map(f32::to_bits);
            }
            if let Some(edit) = &item.edit {
                tape.edit(&mut pod, edit.phase, edit.reason, &edit.mode)?;
            }
            (Some(*action), None)
        }
        UiAction::SetPath {
            path,
            mode,
            phase,
            reason,
            channel,
            ..
        } => {
            pod.kind = FRET_ACTION_EDIT;
            pod.channel = channel.map_or(0, |channel| channel.index() as u32 + 1);
            let name = ui.store.resolve_path(*path).unwrap_or_default();
            pod.name = tape.write(name.as_bytes())?;
            tape.edit(&mut pod, *phase, *reason, mode)?;
            (None, Some(*path))
        }
        _ => unreachable!(),
    };
    let lease = (pod.phase != 0).then(|| Lease {
        receipt_id: 0,
        tx: pod.tx,
        source_identity: pod.source_identity,
        source,
        kind: pod.kind,
        mode: pod.mode,
        seat: pod.seat,
        source_kind: pod.source_kind,
        channel: pod.channel,
        action,
        path,
        key: ui.controls.edit_key_for_action(&item.action),
    });
    Ok((pod, lease))
}

fn remove_leases(active: &mut Buffer<Lease>, remove: impl Fn(Lease) -> bool) {
    let mut next = 0;
    for index in 0..active.len() {
        let lease = active[index];
        if !remove(lease) {
            active[next] = lease;
            next += 1;
        }
    }
    active.truncate(next);
}

fn cancel_pod(
    store: &DataStore,
    tape: &mut ActionStrings<'_>,
    lease: Lease,
    reason: u32,
) -> FretActionPod {
    FretActionPod {
        kind: lease.kind,
        phase: FRET_PHASE_CANCEL,
        mode: lease.mode,
        cancel_reason: reason,
        reason: reason_code(ChangeReason::CaptureLost),
        seat: lease.seat,
        tx: lease.tx,
        source_identity: lease.source_identity,
        name: tape
            .write(lease.name(store).as_bytes())
            .expect("reserved cancellation name"),
        edit: match lease.mode {
            FRET_EDIT_RELATIVE => scalar(0.0),
            FRET_EDIT_RATIO => scalar(1.0),
            _ => FretValuePod {
                kind: FRET_VALUE_NULL,
                ..Default::default()
            },
        },
        source_kind: lease.source_kind,
        channel: lease.channel,
        ..Default::default()
    }
}

pub(crate) fn handle_id(generation: u32, index: usize) -> u64 {
    (u64::from(generation) << 32) | (index as u64 + 1)
}

pub(crate) fn split_handle(id: u64) -> FretResult<(u32, usize)> {
    let index = (id as u32).checked_sub(1).ok_or(FRET_ERR_STALE_HANDLE)?;
    let generation = (id >> 32) as u32;
    if generation == 0 {
        return Err(FRET_ERR_STALE_HANDLE);
    }
    Ok((generation, index as usize))
}

fn reserve(count: u32, default: usize) -> usize {
    if count == 0 { default } else { count as usize }
}

struct A11yStream {
    alerts: Buffer<FretA11yAlert>,
    text: Buffer<u8>,
    focus: Option<OccupantId>,
}

impl A11yStream {
    fn new(allocator: Allocator) -> Self {
        Self {
            alerts: Buffer::new(allocator),
            text: Buffer::new(allocator),
            focus: None,
        }
    }

    fn pull(&mut self, ui: &mut Ui, suspended: bool) -> FretResult<FretA11yAlerts> {
        self.alerts.clear();
        self.text.clear();
        let focus = if suspended {
            None
        } else {
            ui.tree.focused().and_then(|id| ui.tree.occupant_id(id))
        };
        let label = focus
            .filter(|_| focus != self.focus)
            .and_then(|current| ui.tree.semantic_node(current.node))
            .filter(|node| {
                NodeEligibility::projects_semantics(node.flags)
                    && !node.flags.contains(SemanticsFlags::SECRET)
            })
            .and_then(|node| node.label.or(node.description));
        // A failed allocation must leave the announcements unread for a later pull.
        let mut cursor = ui.announcements.clone();
        let messages = cursor.pull(&ui.tree);
        let size = messages
            .iter()
            .filter(|msg| msg.priority != LiveRegion::Off)
            .try_fold(
                label.as_ref().map_or(0, |label| label.len()),
                |bytes, msg| bytes.checked_add(msg.text.len()).ok_or(FRET_ERR_CAPACITY),
            )?;
        let message_count = messages
            .iter()
            .filter(|msg| msg.priority != LiveRegion::Off)
            .count();
        self.alerts
            .reserve(message_count + usize::from(label.is_some()))?;
        self.text.reserve(size)?;
        if let Some(label) = label {
            self.push(FRET_A11Y_FOCUS, &label)?;
        }
        for message in messages {
            let kind = match message.priority {
                LiveRegion::Off => continue,
                LiveRegion::Polite => FRET_A11Y_POLITE,
                LiveRegion::Assertive => FRET_A11Y_ASSERTIVE,
            };
            self.push(kind, &message.text)?;
        }
        self.focus = focus;
        ui.announcements = cursor;
        Ok(FretA11yAlerts {
            alerts: if self.alerts.is_empty() {
                ptr::null()
            } else {
                self.alerts.as_ptr()
            },
            count: self.alerts.len(),
        })
    }

    fn push(&mut self, kind: u32, s: &str) -> FretResult<()> {
        let start = self.text.len();
        self.text.extend_from_slice(s.as_bytes())?;
        self.alerts.push(FretA11yAlert {
            kind,
            reserved: 0,
            text: FretBytes::of(&self.text[start..]),
        })
    }
}

#[cfg(test)]
mod tests {
    use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
    use fret_core::{ChangeSource, EventKind, Transform2d, UiValue, layout::Length};

    use super::*;

    #[test]
    fn node_handles_reuse_retired_slots_with_new_generations() {
        let mut session =
            Session::new(Allocator::default(), Default::default(), Default::default()).unwrap();
        let root = session.ui.root;
        let spawn = |session: &mut Session| {
            session
                .ui
                .tree
                .spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap()
        };
        let (first, second) = (spawn(&mut session), spawn(&mut session));
        let old = session.expose(first, || Ok(2)).unwrap();
        let survivor = session.expose(second, || Ok(3)).unwrap();
        assert_eq!(session.expose(first, || Err(FRET_ERR_CAPACITY)), Ok(old));
        assert_eq!(
            session.resolve(old),
            session
                .ui
                .tree
                .occupant_id(first)
                .ok_or(FRET_ERR_STALE_HANDLE)
        );

        session.track_occupants(|session| session.ui.tree.retire_occupant(first).unwrap());
        assert_eq!(session.resolve(old), Err(FRET_ERR_STALE_HANDLE));
        assert_eq!(
            session.expose(first, || Err(FRET_ERR_CAPACITY)),
            Err(FRET_ERR_CAPACITY)
        );
        let recycled = session.expose(first, || Ok(4)).unwrap();
        assert_eq!(split_handle(recycled.id), Ok((4, 0)));
        assert_eq!(session.resolve(old), Err(FRET_ERR_STALE_HANDLE));
        assert_eq!(session.resolve(recycled).unwrap().node, first);

        assert!(session.track_occupants(|session| session.ui.tree.remove_subtree(first)));
        let replacement = spawn(&mut session);
        let current = session.expose(replacement, || Ok(5)).unwrap();
        assert_eq!(split_handle(current.id), Ok((5, 0)));
        assert_eq!(session.resolve(recycled), Err(FRET_ERR_STALE_HANDLE));
        assert_eq!(session.resolve(current).unwrap().node, replacement);
        assert_eq!(session.resolve(survivor).unwrap().node, second);
    }

    #[test]
    fn transform_frames_allocate_nothing_and_lagged_tracking_reclaims_a_retired_slot() {
        let mut session =
            Session::new(Allocator::default(), Default::default(), Default::default()).unwrap();
        let moving = session.ui.root;
        let recycled = session
            .ui
            .tree
            .spawn_child(moving, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let old = session.expose(recycled, || Ok(1)).unwrap();
        let live = session.expose(moving, || Ok(2)).unwrap();
        // Exercise tracking while a full accessibility client records the geometry.
        let mut observer = session.ui.tree.subscribe_a11y();
        let translate = |session: &mut Session, frame| {
            let transform = Transform2d {
                translate: [frame as f32, 0.0],
                ..Default::default()
            };
            assert!(
                session
                    .ui
                    .tree
                    .node_mut(moving)
                    .unwrap()
                    .set_transform(transform)
                    .unwrap()
            );
        };
        for frame in 1..=4096 {
            session.track_occupants(|session| translate(session, frame));
        }
        let changes = observer.changes(&session.ui.tree).unwrap();
        assert!(changes.eq(std::iter::repeat_n(
            (moving, fret_core::semantics::A11yChange::Transform),
            4096
        )));
        let measured = allocation_counter::measure(|| {
            for frame in 4097..=4160 {
                session.track_occupants(|session| translate(session, frame));
            }
        });
        assert_eq!(measured.count_total, 0);
        assert_eq!(session.resolve(old).unwrap().node, recycled);

        session.track_occupants(|session| {
            session.ui.tree.retire_occupant(recycled).unwrap();
            for frame in 4161..=12_352 {
                translate(session, frame);
            }
        });
        assert!(observer.changes(&session.ui.tree).is_err());
        assert!(matches!(session.exposures.slots[0], Exposure::Free(None)));
        assert_eq!(session.resolve(old), Err(FRET_ERR_STALE_HANDLE));
        let replacement = session.expose(recycled, || Ok(3)).unwrap();
        assert_eq!(split_handle(replacement.id), Ok((3, 0)));
        assert_eq!(session.resolve(old), Err(FRET_ERR_STALE_HANDLE));
        assert_eq!(session.resolve(replacement).unwrap().node, recycled);
        assert_eq!(session.resolve(live).unwrap().node, moving);
    }

    #[test]
    fn ten_thousand_handles_register_and_resolve_with_linear_total_probes() {
        const COUNT: usize = 10_000;
        let mut session =
            Session::new(Allocator::default(), Default::default(), Default::default()).unwrap();
        let nodes: Vec<_> = (0..COUNT)
            .map(|_| session.ui.tree.spawn(NodeKind::Box, NodeStyle::default()))
            .collect();
        for (index, &node) in nodes.iter().enumerate() {
            let generation = index as u32 + 1;
            let handle = session.expose(node, || Ok(generation)).unwrap();
            assert_eq!(split_handle(handle.id), Ok((generation, index)));
            assert_eq!(session.resolve(handle).unwrap().node, node);
        }
        for (index, &node) in nodes.iter().enumerate().rev() {
            let handle = session.expose(node, || Err(FRET_ERR_CAPACITY)).unwrap();
            assert_eq!(split_handle(handle.id), Ok((index as u32 + 1, index)));
        }
        let probes = session.exposures.by_node.probes();
        assert!((COUNT..=8 * COUNT).contains(&probes), "{probes} probes");
    }

    #[test]
    fn frame_publication_uses_current_surface_metrics_and_flushes_the_local_write() {
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname = 'test'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        files.insert_text(
            "src/main.fret",
            r#"@fret(1)
action measured(Length)
export component Main() {
    state width: Length = 1dp
    col {
        button &probe(w: 25dp, h: 25dp) {
            on click => {
                set width = $view.w
                emit measured(width)
            }
        }
        row &observed(w: width, h: 10dp)
    }
}
"#,
        );
        let output = compile_package(&files, "", None, &CompileOptions::default());
        let mut session = Session::new(
            Allocator::default(),
            FretSessionDesc::default(),
            FretSessionLimits::default(),
        )
        .unwrap();
        session
            .load(AppAsset {
                bytes: &output
                    .fretb
                    .unwrap_or_else(|| panic!("{:?}", output.diagnostics)),
                entry: "Main",
                host_schema_hash: output.abi_snapshot.unwrap().host_schema_hash,
                externs: &[],
                actions: &["measured"],
                input_roles: &[],
            })
            .unwrap();
        let ui = &mut session.ui;
        let mount = &ui.app.as_ref().unwrap().mount;
        let probe = mount.named_node("probe").unwrap();
        let observed = mount.named_node("observed").unwrap();
        assert!(
            ui.tree
                .trigger(probe, &EventKind::Click, ChangeSource::Programmatic)
        );
        let size = session.size.changed([320.0, 200.0, 1.0]).unwrap();
        ui.publish(size, session.clock, true).unwrap();
        let published = &ui.pending_bundle_batch.as_ref().unwrap().batch;
        let [action] = published.actions.as_slice() else {
            panic!("{:?}", published.actions)
        };
        assert!(matches!(
            action.action,
            UiAction::Trigger {
                payload: Some(UiValue::Length(Length::Px(320.0))),
                ..
            }
        ));
        assert_eq!(ui.tree.content_bounds(observed).unwrap().width, 320.0);
    }
    #[test]
    fn two_radio_writes_settle_independently_and_retire_as_a_group() {
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname='test'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
        );
        files.insert_text(
            "src/main.fret",
            r#"@fret(1)
        extern a: Bool = "a"
        extern b: Bool = "b"
        export component Main(){ menu {
            frame &trigger(w:100px,h:32px) @wire(headless::Menu::Trigger) as export part trigger
            col @wire(headless::Menu::Content) as export part content {
                menu_item_radio &first(value <=> a,h:24px) @wire(headless::Menu::Entry) as export part entry
                menu_item_radio &second(value <=> b,h:24px) @wire(headless::Menu::Entry) as export part entry
            }
        } }
        "#,
        );
        let output = compile_package(&files, "", None, &CompileOptions::default());
        let bytes = output
            .fretb
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
        let hash = output.abi_snapshot.unwrap().host_schema_hash;
        for scenario in 0..4 {
            let mut session = Session::new(
                Allocator::default(),
                FretSessionDesc::default(),
                FretSessionLimits::default(),
            )
            .unwrap();
            let a = session.ui.store.path("a");
            let b = session.ui.store.path("b");
            assert!(session.ui.store.set(a, true.into()));
            assert!(session.ui.store.set(b, false.into()));
            session
                .load(AppAsset {
                    bytes: &bytes,
                    entry: "Main",
                    host_schema_hash: hash,
                    externs: &["a", "b"],
                    actions: &[],
                    input_roles: &[],
                })
                .unwrap();
            let select = |session: &mut Session| {
                session.publish(false).unwrap();
                let ui = &mut session.ui;
                for name in ["trigger", "second"] {
                    let target = ui.app.as_ref().unwrap().mount.named_node(name).unwrap();
                    ui.tree
                        .layout(fret_core::layout::LayoutPass::new(ViewportMetrics::new([
                            200., 160.,
                        ])));
                    ui.controls.sync_layout(&mut ui.tree);
                    ui.controls
                        .handle(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            fret_base::ControlInput {
                                target,
                                seat: SeatId::PRIMARY,
                                source: ChangeSource::Keyboard,
                                event: fret_base::ControlEvent::Activate,
                            },
                        )
                        .unwrap();
                }
                session.publish(false).unwrap();
                assert_eq!(session.pending.len(), 2);
                assert_eq!(session.pending[0].tx, session.pending[1].tx);
                let ids = [session.pending[0].receipt_id, session.pending[1].receipt_id];
                assert_ne!(ids[0], ids[1]);
                for id in ids {
                    assert!(
                        session
                            .actions
                            .actions
                            .iter()
                            .any(|pod| pod.receipt_id() == Some(id))
                    );
                }
                assert_eq!(
                    session.settle(session.pending[0].tx, true, ""),
                    Err(FRET_ERR_INVALID_ARGUMENT)
                );
                ids
            };
            let mut ids = select(&mut session);
            assert_eq!(ids, [1, 2]);
            if scenario == 2 {
                session.settle_receipt(ids[0], false, "denied").unwrap();
                assert_eq!(
                    session.settle_receipt(ids[1], true, ""),
                    Err(FRET_ERR_STALE_HANDLE)
                );
                assert!(session.pending.is_empty());
                continue;
            }
            if scenario == 3 {
                session.cancel(FRET_CANCEL_HOST).unwrap();
                session.resume().unwrap();
                assert_eq!(
                    session.settle_receipt(ids[1], true, ""),
                    Err(FRET_ERR_STALE_HANDLE)
                );
                ids = select(&mut session);
                assert_eq!(ids, [3, 4]);
            }
            if scenario == 1 {
                ids.reverse();
            }
            assert!(session.ui.store.set(a, false.into()));
            assert!(session.ui.store.set(b, true.into()));
            for id in ids {
                session.settle_receipt(id, true, "").unwrap();
                assert_eq!(
                    session.settle_receipt(id, true, ""),
                    Err(FRET_ERR_STALE_HANDLE)
                );
            }
            assert!(session.pending.is_empty());
        }
    }
}
