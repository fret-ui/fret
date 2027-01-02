use std::collections::{BTreeMap, HashMap};

use fret_core::{
    ChangeReason, CoreEditProposal, EditMode, EditPhase, NodeId, TreeId, UiAction, UiTree,
    value::VectorChannel,
};
use fret_data::{
    DataStore, PathId, PathOrigin, UiValue, ValueKind,
    frame::PublishedAction,
    patch::CustomTagSpec,
    reflect::FieldKind,
    runtime::MountedBundle,
    schema::{
        FieldDescriptor, PartSpec, PropSpec, PropType, PublicCardinality, PublicPartDescriptor,
        TagDescriptor, TypeDescriptor,
    },
    store::StoreId,
};
use fret_render::Color;
use smol_str::{SmolStr, format_smolstr};

#[cfg(feature = "color")]
use crate::color::ColorPickerParts;
use crate::{
    Consensus, DocumentEditSink, DocumentId, FieldDraft, FieldView, InspectorAction,
    InspectorController, InspectorPin, InspectorSkinError, InspectorView, TargetId,
    inspector::{MAX_EXACT_INTEGER, MAX_INSPECT_DEPTH, exact_integer},
    skin::{TAG, edit_result, favorite_row_prefix, find_part, within},
};

const MODEL: &str = "model";
const ROWS: &str = "rows";
const EDIT_REQUEST: &str = "edit_request";
const STUDIO_MODEL: &str = "studio-model";
const REVERT_REQUEST: &str = "revert_request";
const COLOR_PREVIEW_REQUEST: &str = "color_preview_request";
const COLOR_EDIT_REQUEST: &str = "color_edit_request";

const MODEL_TAG: CustomTagSpec = CustomTagSpec::new(TAG, &[])
    .with_properties(&[
        PropSpec::new(MODEL, PropType::Value(ValueKind::Object)).with_required(true),
        PropSpec::new(ROWS, PropType::Value(ValueKind::List)).with_required(true),
        PropSpec::new("editors", PropType::Value(ValueKind::List)),
        PropSpec::new(EDIT_REQUEST, PropType::Value(ValueKind::Str)),
        PropSpec::new(STUDIO_MODEL, PropType::Value(ValueKind::Object)),
        PropSpec::new(REVERT_REQUEST, PropType::Value(ValueKind::Str)),
        PropSpec::new(COLOR_PREVIEW_REQUEST, PropType::Value(ValueKind::Str)),
        PropSpec::new(COLOR_EDIT_REQUEST, PropType::Value(ValueKind::Str)),
    ])
    .with_parts(&[
        PartSpec::required("sections").with_max_count(1),
        PartSpec::optional("filter").with_max_count(1),
    ])
    .with_projected_contract("fret-inspector", 1)
    .with_authoring_descriptor(descriptor);

fn descriptor() -> TagDescriptor {
    let mut descriptor = MODEL_TAG
        .try_descriptor("fret-inspector", 1, "fret-inspector.reflection_inspector")
        .unwrap();
    for property in &mut descriptor.properties {
        if let Some(kind) = match property.key() {
            MODEL => Some("InspectorModel"),
            ROWS => Some("List<InspectorRow>"),
            _ => None,
        } {
            property.set_kind(kind.into());
        }
    }
    descriptor.public_parts.push(PublicPartDescriptor::new(
        "sections".into(),
        "sections".into(),
        PublicCardinality::One,
        ["motion".into(), "paint".into(), "typography".into()].into(),
    ));
    descriptor.types = vec![
        record(
            "InspectorModel",
            [("document", "u64", false), ("targets", "List<u64>", false)],
            [],
        ),
        record(
            "InspectorRow",
            [
                ("id", "String", false),
                ("label", "String", false),
                ("channels", "List<InspectorChannel>", false),
                ("scalar", "InspectorScalar", false),
            ],
            [
                ("path", "String"),
                ("section", "String"),
                ("section_expanded", "Bool"),
                ("read_only", "Bool"),
                ("depth", "Int"),
                ("favorite", "Bool"),
                ("in_favorites", "Bool"),
                ("override_state", "String"),
                ("keyframe", "String"),
                ("collapsible", "Bool"),
                ("child_count", "Int"),
                ("numeric", "InspectorNumeric"),
                ("match_start", "Int"),
                ("match_end", "Int"),
                ("asset_status", "String"),
                ("missing_count", "Int"),
                ("incompatible_count", "Int"),
            ],
        ),
        record(
            "InspectorChannel",
            [
                ("id", "String", false),
                ("label", "String", false),
                ("value", "Consensus<Number>", false),
                ("driven", "Bool", false),
                ("editable", "Bool", false),
                ("read_only_reason", "String", true),
            ],
            [
                ("draft", "InspectorDraft"),
                ("mixed_min", "Number"),
                ("mixed_max", "Number"),
            ],
        ),
        record(
            "InspectorScalar",
            [
                ("id", "String", false),
                ("kind", "String", false),
                ("number", "Consensus<Number>", false),
                ("boolean", "Consensus<Bool>", false),
                ("text", "Consensus<String>", false),
                ("choices", "List<InspectorChoice>", false),
                ("editable", "Bool", false),
                ("driven", "Bool", false),
                ("read_only_reason", "String", true),
            ],
            [
                ("draft", "InspectorDraft"),
                ("color", "Consensus<Color>"),
                ("integer", "Consensus<Int>"),
                ("unsigned", "Consensus<u64>"),
                ("asset_types", "List<String>"),
            ],
        ),
        record(
            "InspectorDraft",
            [
                ("mode", "String", false),
                ("number", "Number", true),
                ("integer", "Int", true),
                ("unsigned", "u64", true),
                ("boolean", "Bool", true),
                ("text", "String", true),
                ("color", "Color", true),
                ("issue", "InspectorEditIssue", true),
            ],
            [],
        ),
        record(
            "InspectorEditIssue",
            [("code", "String", false), ("message", "String", false)],
            [],
        ),
        record(
            "InspectorNumeric",
            [
                ("kind", "String", false),
                ("speed", "Number", false),
                ("precision", "Int", false),
            ],
            [
                ("mixed_min", "Number"),
                ("mixed_max", "Number"),
                ("min", "Number"),
                ("max", "Number"),
                ("soft_min", "Number"),
                ("soft_max", "Number"),
                ("unit", "String"),
                ("step", "Number"),
            ],
        ),
        record("InspectorChoice", [("id", "String", false)], []),
        record(
            "InspectorEditRequest",
            [],
            [
                ("channel", "String"),
                ("number", "Number"),
                ("integer", "Int"),
                ("unsigned", "u64"),
                ("boolean", "Bool"),
                ("text", "String"),
                ("color", "Color"),
                ("op", "String"),
                ("path", "String"),
            ],
        ),
    ];
    crate::skin::describe_editors(&mut descriptor);
    descriptor
}

fn record<const N: usize, const M: usize>(
    id: &str,
    fields: [(&str, &str, bool); N],
    optional: [(&str, &str); M],
) -> TypeDescriptor {
    TypeDescriptor::new(
        id.into(),
        "record".into(),
        fields
            .into_iter()
            .map(|(key, kind, nullable)| (key, kind, nullable, true))
            .chain(
                optional
                    .into_iter()
                    .map(|(key, kind)| (key, kind, true, false)),
            )
            .map(|(key, kind, nullable, required)| {
                FieldDescriptor::new(key.into(), kind.into())
                    .with_nullable(nullable)
                    .with_required(required)
            })
            .collect(),
    )
}

/// Host selection supplied through the native `model` port. Document and target IDs are lossless.
/// Supply the pinned selection here when presenting a pinned inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InspectorModel {
    /// Document in which the target identifiers are resolved.
    pub document: DocumentId,
    /// Ordered target identities supplied to the inspector.
    pub targets: Vec<TargetId>,
}

impl Default for InspectorModel {
    fn default() -> Self {
        Self {
            document: DocumentId(0),
            targets: Vec::new(),
        }
    }
}

impl InspectorModel {
    /// Selects an ordered set of targets in the given document.
    pub fn new(document: DocumentId, targets: Vec<TargetId>) -> Self {
        Self { document, targets }
    }

    /// Encodes the selection as a model record with unsigned 64-bit identifiers.
    pub fn to_value(&self) -> UiValue {
        let Self { document, targets } = self;
        object([
            ("document", UiValue::U64(document.0)),
            (
                "targets",
                UiValue::List(targets.iter().map(|id| UiValue::U64(id.0)).collect()),
            ),
        ])
    }

    /// Seeds the Studio output before mounting a component with no published groups yet.
    pub fn initial_studio_value(&self) -> UiValue {
        let Self { document, targets } = self;
        object([
            ("document", UiValue::U64(document.0)),
            (
                "targets",
                UiValue::List(targets.iter().map(|id| UiValue::U64(id.0)).collect()),
            ),
            ("groups", UiValue::List(Default::default())),
        ])
    }

    fn read(value: &UiValue) -> Option<Self> {
        let fields = value.as_object()?;
        if fields.len() != 2 {
            return None;
        }
        Some(Self {
            document: DocumentId(fields.get("document")?.as_u64()?),
            targets: fields
                .get("targets")?
                .as_list()?
                .iter()
                .map(|id| id.as_u64().map(TargetId))
                .collect::<Option<_>>()?,
        })
    }
}

#[derive(Debug)]
struct ChannelRoute {
    path: SmolStr,
    channel: Option<VectorChannel>,
    generation: (u64, u64),
    numeric: bool,
    color_exposure: bool,
}

/// Publishes typed rows from a mounted `reflection_inspector` and settles its requests.
#[derive(Debug)]
pub struct ModelInspectorParts {
    tree: TreeId,
    store: StoreId,
    root: NodeId,
    sections: NodeId,
    selection: PathId,
    rows: PathId,
    studio: Option<StudioProjection>,
    model: UiValue,
    request: UiValue,
    revert: UiValue,
    color_requests: [UiValue; 2],
    routes: HashMap<SmolStr, ChannelRoute>,
}

impl ModelInspectorParts {
    pub(crate) fn has_studio_projection(&self) -> bool {
        self.studio.is_some()
    }

    /// Register alongside the controls used by the model-driven skin.
    pub const TAG_SPEC: CustomTagSpec = MODEL_TAG;

    /// Validates the mounted inspector root and resolves its model and projection ports.
    pub fn attach(
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        root: NodeId,
    ) -> Result<Self, InspectorSkinError> {
        if mount.tree_id() != tree.id()
            || mount.tag(root) != Some(TAG)
            || !mount.is_live_node(root)
            || tree.kind(root).is_none()
        {
            return Err(InspectorSkinError::ForeignMount);
        }
        let selection = mount
            .public_binding_path(root, MODEL)
            .filter(|&path| store.public_value(path).is_some())
            .ok_or(InspectorSkinError::Port(MODEL))?;
        let output = |name| {
            mount
                .public_binding_path(root, name)
                .filter(|&path| {
                    store.origin(path) == Some(PathOrigin::Host)
                        && store.public_value(path).is_some()
                })
                .ok_or(InspectorSkinError::Port(name))
        };
        let rows = output(ROWS)?;
        let studio = mount
            .property_source(root, STUDIO_MODEL)
            .map(|_| output(STUDIO_MODEL).map(StudioProjection::new))
            .transpose()?;
        Ok(Self {
            tree: tree.id(),
            store: store.id(),
            root,
            sections: find_part(tree, mount, root, "sections")?,
            selection,
            rows,
            studio,
            model: UiValue::Null,
            request: UiValue::Null,
            revert: UiValue::Null,
            color_requests: [UiValue::Null, UiValue::Null],
            routes: HashMap::new(),
        })
    }

    /// Returns the node that owns the model bindings.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The public row projection supplied to the authored component.
    pub fn rows(&self) -> PathId {
        self.rows
    }

    /// Refreshes the selection named by the mounted model and settles the read-only `rows` output.
    pub fn publish(
        &mut self,
        controller: &mut InspectorController,
        targets: &dyn crate::InspectorTargets,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), InspectorSkinError> {
        if !self.belongs_to(tree, store, mount) {
            return Err(InspectorSkinError::ForeignMount);
        }
        let model = store
            .public_value(self.selection)
            .cloned()
            .unwrap_or(UiValue::Null);
        controller.set_pin(InspectorPin::FollowSelection);
        if let Some(model) = InspectorModel::read(&model) {
            controller.set_selection(model.document, model.targets);
        } else {
            controller.clear_selection();
        }
        controller.refresh(targets);
        self.publish_model(controller, tree, store, mount, model)
    }

    pub(crate) fn publish_view_with_editors(
        &mut self,
        controller: &mut InspectorController,
        view: InspectorView,
        editors: &[UiValue],
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), InspectorSkinError> {
        let targets = controller.targets();
        let model = InspectorModel {
            document: targets.first().map_or(DocumentId(0), |t| t.document),
            targets: targets.iter().map(|t| t.target).collect(),
        }
        .to_value();
        set_projection(store, self.selection, model.clone(), MODEL)?;
        let request = action_name(mount, store, self.root, EDIT_REQUEST);
        let revert = action_name(mount, store, self.root, REVERT_REQUEST);
        let color_requests = self.color_request_names(mount, store);
        let has_request =
            request.as_str().is_some() || mount.public_binding_path(self.root, "editors").is_some();
        self.publish_model_pass(
            controller,
            view,
            Some(editors),
            &model,
            has_request,
            tree,
            store,
            mount,
        )?;
        self.model = model;
        self.request = request;
        self.revert = revert;
        self.color_requests = color_requests;
        Ok(())
    }

    fn publish_model(
        &mut self,
        controller: &mut InspectorController,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        model: UiValue,
    ) -> Result<(), InspectorSkinError> {
        let request = action_name(mount, store, self.root, EDIT_REQUEST);
        let revert = action_name(mount, store, self.root, REVERT_REQUEST);
        let color_requests = self.color_request_names(mount, store);
        controller.retire_dead_input(tree, |node| {
            mount.is_live_node(node) && within(tree, self.sections, node)
        });

        let has_request =
            request.as_str().is_some() || mount.public_binding_path(self.root, "editors").is_some();
        loop {
            let view = controller.view();
            self.publish_model_pass(
                controller,
                view,
                None,
                &model,
                has_request,
                tree,
                store,
                mount,
            )?;
            if !controller.retire_dead_input(tree, |node| {
                mount.is_live_node(node) && within(tree, self.sections, node)
            }) {
                break;
            }
        }
        self.model = model;
        self.request = request;
        self.revert = revert;
        self.color_requests = color_requests;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_model_pass(
        &mut self,
        controller: &InspectorController,
        view: InspectorView,
        editors: Option<&[UiValue]>,
        model: &UiValue,
        has_request: bool,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), InspectorSkinError> {
        let mut rows = Vec::new();
        let mut routes = HashMap::new();
        let filter_query = view.filter.trim().to_lowercase();
        for field in view.favorites {
            let prefix = favorite_row_prefix(field.meta.path());
            project_field(
                controller,
                field,
                has_request,
                &prefix,
                "",
                true,
                0,
                &filter_query,
                &mut rows,
                &mut routes,
            );
        }
        for section in view.sections {
            let section_name = section.id.0.clone();
            let expanded = section.expanded;

            for field in section.fields {
                project_field(
                    controller,
                    field,
                    has_request,
                    "",
                    &section_name,
                    expanded,
                    0,
                    &filter_query,
                    &mut rows,
                    &mut routes,
                );
            }
        }
        if let Some(studio) = &mut self.studio {
            let editors = editors.unwrap_or_else(|| {
                mount
                    .public_binding_path(self.root, "editors")
                    .and_then(|path| store.public_value(path))
                    .and_then(UiValue::as_list)
                    .unwrap_or_default()
            });
            let bindings = editor_bindings(editors);
            let active_picker =
                resolve_active_color_picker(controller, tree, store, mount, self.sections, studio);
            let copy_enabled = controller.copy_enabled();
            studio.publish(
                store,
                model,
                &rows,
                bindings,
                active_picker.as_ref(),
                copy_enabled,
            )?;
        }
        set_projection(store, self.rows, UiValue::List(rows.into()), ROWS)?;
        mount.flush_with_stats(tree, store)?;
        self.routes = routes;
        Ok(())
    }

    /// Settles a request from a published frame, using its gesture metadata and authored channel ID.
    pub fn handle_action(
        &self,
        controller: &mut InspectorController,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        published: &PublishedAction,
        sink: &mut DocumentEditSink<'_>,
    ) -> InspectorAction {
        let result = self.dispatch_action(controller, tree, store, mount, published, sink);
        if published.edit_phase() == Some(EditPhase::Commit)
            && matches!(result, InspectorAction::Handled)
            && !controller.waiting_for_axes(published)
        {
            controller.retire_published_gesture(published);
        }
        result
    }

    fn dispatch_action(
        &self,
        controller: &mut InspectorController,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        published: &PublishedAction,
        sink: &mut DocumentEditSink<'_>,
    ) -> InspectorAction {
        if controller.cancel_published_edit(published) || !published.is_deliverable_in(tree) {
            return InspectorAction::Handled;
        }
        let UiAction::Trigger {
            source,
            action,
            payload,
            surface,
            seat,
            tx,
            ..
        } = &published.action
        else {
            return InspectorAction::Forward;
        };
        let action_key = store.action_interner().resolve(*action);
        let edit_request = self
            .request
            .as_str()
            .is_some_and(|name| Some(name) == action_key);
        let revert_request = self
            .revert
            .as_str()
            .is_some_and(|name| Some(name) == action_key);
        let color_request = self
            .color_requests
            .iter()
            .position(|value| value.as_str().is_some_and(|name| Some(name) == action_key));
        if surface.tree() != self.tree
            || !self.belongs_to(tree, store, mount)
            || !mount.is_live_node(*source)
            || !within(tree, self.sections, *source)
            || !(edit_request || revert_request || color_request.is_some())
        {
            return InspectorAction::Forward;
        }
        if *surface != tree.surface_origin(tree.interaction_root(*source))
            || store.public_value(self.selection) != Some(&self.model)
            || self.request != action_name(mount, store, self.root, EDIT_REQUEST)
            || self.revert != action_name(mount, store, self.root, REVERT_REQUEST)
            || self.color_requests != self.color_request_names(mount, store)
        {
            return InspectorAction::Handled;
        }
        if let Some(route) = color_request {
            return self.handle_color_action(
                controller,
                tree,
                store,
                mount,
                published,
                route == 1,
                sink,
            );
        }
        if revert_request {
            return payload
                .as_ref()
                .and_then(UiValue::as_str)
                .map_or(InspectorAction::Handled, |path| {
                    edit_result(controller.revert_override(path, sink).map(Some))
                });
        }
        if let Some(fields) = payload.as_ref().and_then(UiValue::as_object)
            && let Some(op) = fields.get("op").and_then(UiValue::as_str)
            && let Some(path) = fields.get("path").and_then(UiValue::as_str)
        {
            match op {
                "toggle_section" => {
                    controller.toggle_section(&crate::GroupId(path.into()));
                    return InspectorAction::Handled;
                }
                "toggle_favorite" => {
                    if let Some(schema) = controller.schema().cloned() {
                        controller.toggle_favorite(schema, path);
                    }
                    return InspectorAction::Handled;
                }
                "revert_override" => {
                    return edit_result(controller.revert_override(path, sink).map(Some));
                }
                "toggle_keyframe" => {
                    return edit_result(controller.toggle_keyframe(path, sink).map(Some));
                }
                _ => return InspectorAction::Handled,
            }
        }
        let Some((route, value)) = payload.as_ref().and_then(|value| {
            self.edit_request(
                value,
                published.edit.as_ref().is_some_and(|edit| {
                    !matches!(edit.mode(), EditMode::Absolute(_))
                        || edit.phase() == EditPhase::Begin
                }),
            )
        }) else {
            return InspectorAction::Handled;
        };
        if controller.row_generation(&route.path) != route.generation {
            return InspectorAction::Handled;
        }
        let supports_relative = route.numeric || route.color_exposure;
        let (phase, reason, mode) = match &published.edit {
            Some(edit) if edit.tx() == *tx => {
                let mode = match edit.mode() {
                    EditMode::RelativeDelta(delta) if supports_relative && delta.is_finite() => {
                        Some(edit.mode().clone())
                    }
                    EditMode::ScaleRatio(ratio) if supports_relative && ratio.is_finite() => {
                        Some(edit.mode().clone())
                    }
                    EditMode::RelativeDelta(_) | EditMode::ScaleRatio(_) => None,
                    EditMode::Absolute(_)
                        if matches!(edit.phase(), EditPhase::Begin | EditPhase::Cancel) =>
                    {
                        Some(edit.mode().clone())
                    }
                    EditMode::Absolute(_) => route.edit_mode(value),
                };
                (edit.phase(), edit.reason(), mode)
            }
            Some(_) => return InspectorAction::Handled,
            None => (
                EditPhase::Commit,
                ChangeReason::Programmatic,
                route.edit_mode(value),
            ),
        };
        let Some(mode) = mode else {
            return InspectorAction::Handled;
        };
        let Some(source) = tree.occupant_id(*source) else {
            return InspectorAction::Handled;
        };
        let proposal = CoreEditProposal::new(*tx, phase, mode, reason, *seat, *surface);
        edit_result(controller.route_field_edit(
            (&route.path, route.channel),
            source,
            &proposal,
            sink,
        ))
    }

    fn color_request_names(&self, mount: &MountedBundle, store: &DataStore) -> [UiValue; 2] {
        [COLOR_PREVIEW_REQUEST, COLOR_EDIT_REQUEST]
            .map(|key| action_name(mount, store, self.root, key))
    }

    #[cfg(feature = "color")]
    #[allow(clippy::too_many_arguments)]
    fn handle_color_action(
        &self,
        controller: &mut InspectorController,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        published: &PublishedAction,
        commit: bool,
        sink: &mut DocumentEditSink<'_>,
    ) -> InspectorAction {
        let (
            Some(studio),
            Some(occupant),
            UiAction::Trigger {
                payload: Some(payload),
                surface,
                seat,
                tx,
                ..
            },
        ) = (&self.studio, published.occupant, &published.action)
        else {
            return InspectorAction::Handled;
        };
        let picker = std::iter::successors(Some(occupant.node()), |&node| tree.parent(node))
            .take_while(|&node| node != self.sections)
            .find(|&node| mount.tag(node) == Some(ColorPickerParts::STUDIO_TAG.tag));
        let Some((key, StudioValueKind::Color)) = picker
            .and_then(|node| mount.authored_row_key(store, node))
            .and_then(|row| studio.scalars.get(&row))
        else {
            return InspectorAction::Handled;
        };
        let Some(route) = self.routes.get(key) else {
            return InspectorAction::Handled;
        };
        let Some(record) = payload.as_object() else {
            return InspectorAction::Handled;
        };
        if record.get("path").and_then(UiValue::as_str) != Some(route.path.as_str())
            || controller.row_generation(&route.path) != route.generation
        {
            return InspectorAction::Handled;
        }
        let Some(color) = record.get("value").and_then(|value| match value {
            UiValue::Vec4([red, green, blue, alpha]) => {
                Some(Color::from_linear(*red, *green, *blue, *alpha))
            }
            _ => value.as_color(),
        }) else {
            return InspectorAction::Handled;
        };
        let (phase, reason, mode) = match &published.edit {
            Some(edit) if edit.tx() == *tx && commit == (edit.phase() == EditPhase::Commit) => {
                (edit.phase(), edit.reason(), edit.mode().clone())
            }
            None if commit => (
                EditPhase::Commit,
                ChangeReason::Programmatic,
                EditMode::Absolute(color.into()),
            ),
            _ => return InspectorAction::Handled,
        };
        let (channel, mode, rgb_only) = match mode {
            EditMode::Absolute(UiValue::Color(_)) => {
                (None, EditMode::Absolute(color.into()), false)
            }
            EditMode::Absolute(UiValue::Vec3(_)) => (None, EditMode::Absolute(color.into()), true),
            EditMode::Absolute(UiValue::F64(_)) => (
                Some(VectorChannel::W),
                EditMode::Absolute(f64::from(color.a).into()),
                false,
            ),
            EditMode::RelativeDelta(delta) if delta.is_finite() => {
                (None, EditMode::RelativeDelta(delta), false)
            }
            _ => return InspectorAction::Handled,
        };
        let proposal = CoreEditProposal::new(*tx, phase, mode, reason, *seat, *surface);
        edit_result(controller.route_color_proposal(
            (&route.path, channel),
            occupant,
            &proposal,
            (reason == ChangeReason::Drag, rgb_only.into()),
            sink,
        ))
    }

    #[cfg(not(feature = "color"))]
    #[allow(clippy::too_many_arguments)]
    fn handle_color_action(
        &self,
        _controller: &mut InspectorController,
        _tree: &UiTree,
        _store: &DataStore,
        _mount: &MountedBundle,
        _published: &PublishedAction,
        _commit: bool,
        _sink: &mut DocumentEditSink<'_>,
    ) -> InspectorAction {
        InspectorAction::Handled
    }

    fn belongs_to(&self, tree: &UiTree, store: &DataStore, mount: &MountedBundle) -> bool {
        self.tree == tree.id()
            && self.store == store.id()
            && mount.tree_id() == self.tree
            && mount.tag(self.root) == Some(TAG)
            && mount.public_binding_path(self.root, MODEL) == Some(self.selection)
            && mount.public_binding_path(self.root, ROWS) == Some(self.rows)
            && self.studio.as_ref().is_none_or(|studio| {
                mount.public_binding_path(self.root, STUDIO_MODEL) == Some(studio.path)
            })
            && mount.is_live_node(self.sections)
            && mount.part(self.sections) == Some("sections")
            && within(tree, self.root, self.sections)
    }

    fn edit_request(&self, value: &UiValue, relative: bool) -> Option<(&ChannelRoute, UiValue)> {
        let fields = value.as_object()?;
        if let Some(studio) = &self.studio
            && let Some(field) = fields.get("field").and_then(UiValue::as_u64)
        {
            let (key, kind) = match fields.get("channel") {
                None | Some(UiValue::Null) => {
                    let (key, kind) = studio.scalars.get(&field)?;
                    (key, *kind)
                }
                Some(channel) => {
                    let (owner, key) = studio.channels.get(&channel.as_u64()?)?;
                    ((*owner == field).then_some(key)?, StudioValueKind::Number)
                }
            };
            let [UiValue::U64(variant), value] = fields.get("value")?.as_list()? else {
                return None;
            };
            let uint_text = matches!(kind, StudioValueKind::UInt)
                && *variant == StudioValueKind::Text.ordinal();
            if *variant != kind.ordinal() && !uint_text {
                return None;
            }
            let value = match (kind, value) {
                (StudioValueKind::Int | StudioValueKind::UInt, _) if relative => UiValue::Null,
                (StudioValueKind::Choice, UiValue::U64(choice)) => {
                    let (owner, label) = studio.choices.get(choice)?;
                    (*owner == field).then(|| label.clone().into())?
                }
                (StudioValueKind::Color, UiValue::Vec4([r, g, b, a])) => {
                    Color::from_linear(*r, *g, *b, *a).into()
                }
                (StudioValueKind::Int, UiValue::F64(number)) if exact_integer(*number) => {
                    UiValue::I64(*number as i64)
                }
                (StudioValueKind::UInt, UiValue::F64(number))
                    if exact_integer(*number) && *number >= 0.0 =>
                {
                    UiValue::U64(*number as u64)
                }
                (StudioValueKind::UInt, UiValue::Str(_)) if uint_text => value.clone(),
                (StudioValueKind::Int | StudioValueKind::UInt, value)
                    if *value != UiValue::Null =>
                {
                    return None;
                }
                (_, value) => value.clone(),
            };
            return Some((self.routes.get(key)?, value));
        }
        let route = self.routes.get(fields.get("channel")?.as_str()?)?;
        let mut values = ["number", "integer", "unsigned", "boolean", "text", "color"]
            .into_iter()
            .filter_map(|name| fields.get(name).filter(|value| **value != UiValue::Null));
        let value = values.next()?;
        values.next().is_none().then(|| (route, value.clone()))
    }
}

impl ChannelRoute {
    fn edit_mode(&self, value: UiValue) -> Option<EditMode> {
        let value = if self.channel.is_some() {
            UiValue::F64(finite_number(&value)?)
        } else {
            value
        };
        Some(EditMode::Absolute(value))
    }
}

fn action_name(mount: &MountedBundle, store: &DataStore, root: NodeId, key: &str) -> UiValue {
    let value = match mount.public_binding_path(root, key) {
        Some(path) => store.public_value(path).cloned(),
        None => mount.active_prop(store, root, key),
    };
    value.unwrap_or(UiValue::Null)
}

fn set_projection(
    store: &mut DataStore,
    path: PathId,
    value: UiValue,
    port: &'static str,
) -> Result<(), InspectorSkinError> {
    if store.public_value(path) == Some(&value) || store.set(path, value) {
        return Ok(());
    }
    Err(InspectorSkinError::Port(port))
}

// Collect writable row indices once. A field slot only visits its own rows, even
// when the same path also has a separate keyed occurrence in Favorites.
#[derive(Default)]
struct EditorBindings {
    rows: Vec<UiValue>,
    axes: Vec<UiValue>,
}
fn editor_bindings(editors: &[UiValue]) -> HashMap<SmolStr, EditorBindings> {
    let mut bindings = HashMap::<SmolStr, EditorBindings>::new();
    let mut parents = HashMap::new();
    for (index, editor) in editors.iter().enumerate() {
        let Some(row) = editor.as_object() else {
            continue;
        };
        let (Some(path), Some(id), Some(role)) = (
            row.get("path").and_then(UiValue::as_str),
            row.get("id").and_then(UiValue::as_str),
            row.get("role").and_then(UiValue::as_str),
        ) else {
            continue;
        };
        let address = (path, row.get("in_favorites").and_then(UiValue::as_bool));
        if role == "field" {
            parents.insert(address, id);
        }
        let Some(&parent) = parents.get(&address) else {
            continue;
        };
        let field = bindings.entry(parent.into()).or_default();
        let binding = object([("id", id.into()), ("index", UiValue::I64(index as i64))]);
        if role == "channel" {
            field.axes.push(binding);
        } else {
            field.rows.push(binding);
        }
    }
    bindings
}

#[cfg(feature = "color")]
enum ActivePickerMatch {
    RowKey {
        key: u64,
        path: Option<SmolStr>,
        view: UiValue,
    },
    Path(SmolStr, UiValue),
}

#[cfg(not(feature = "color"))]
enum ActivePickerMatch {}

impl ActivePickerMatch {
    fn for_field(&self, id: u64, path: Option<&str>) -> Option<&UiValue> {
        #[cfg(feature = "color")]
        match self {
            Self::RowKey {
                key,
                path: target,
                view,
            } => (*key == id
                && target
                    .as_deref()
                    .is_none_or(|expected| path == Some(expected)))
            .then_some(view),
            Self::Path(target, view) => (path == Some(target.as_str())).then_some(view),
        }
        #[cfg(not(feature = "color"))]
        {
            let _ = (id, path);
            match *self {}
        }
    }
}

#[cfg(feature = "color")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PresentedPicker {
    panel: fret_core::OccupantId,
    generation: (u64, u64),
    closed: bool,
}

#[cfg(not(feature = "color"))]
fn resolve_active_color_picker(
    _controller: &InspectorController,
    _tree: &UiTree,
    _store: &DataStore,
    _mount: &MountedBundle,
    _sections: NodeId,
    _studio: &mut StudioProjection,
) -> Option<ActivePickerMatch> {
    None
}

#[cfg(feature = "color")]
fn resolve_active_color_picker(
    controller: &InspectorController,
    tree: &UiTree,
    store: &DataStore,
    mount: &MountedBundle,
    sections: NodeId,
    studio: &mut StudioProjection,
) -> Option<ActivePickerMatch> {
    if let Some(active) = &controller.active_color_picker {
        let same_token = studio
            .presented_picker
            .filter(|state| state.panel == active.panel && state.generation == active.generation);
        let in_layers = tree.layers().contains(active.panel.node());
        let closed_after_open = match (same_token, in_layers) {
            (Some(state), false) => {
                studio.presented_picker = Some(PresentedPicker {
                    closed: true,
                    ..state
                });
                true
            }
            (Some(state), true) if state.closed => true,
            (_, true) => {
                studio.presented_picker = Some(PresentedPicker {
                    panel: active.panel,
                    generation: active.generation,
                    closed: false,
                });
                false
            }
            (None, false) => {
                studio.presented_picker = None;
                false
            }
        };
        let occupants_live = active.controls.is_live_in(tree)
            && active.trigger.is_live_in(tree)
            && active.panel.is_live_in(tree)
            && !tree
                .pseudo_state(active.panel.node())
                .contains(fret_core::PseudoState::EXITING)
            && !closed_after_open;
        if occupants_live
            && active.store == store.id()
            && active.generation == controller.row_generation(&active.path)
            && mount.is_live_node(active.controls.node())
            && store.get(active.open) == Some(&UiValue::Bool(true))
            && let Some(view) = crate::color::studio_view_if_open(store, active.view)
        {
            if let Some(key) = active.row_key
                && studio.scalars.contains_key(&key)
            {
                return Some(ActivePickerMatch::RowKey {
                    key,
                    path: Some(active.path.clone()),
                    view,
                });
            }
            return Some(ActivePickerMatch::Path(active.path.clone(), view));
        }
        if !occupants_live && !closed_after_open {
            studio.presented_picker = None;
        }
    } else {
        studio.presented_picker = None;
    }
    let surface = tree.interaction_root(sections);
    for layer in tree.surface_layers(surface).rev() {
        if !mount.is_live_node(layer.root)
            || !within(tree, sections, layer.root)
            || tree
                .pseudo_state(layer.root)
                .contains(fret_core::PseudoState::EXITING)
        {
            continue;
        }
        if let Some((key, view)) = find_open_studio_color_picker(tree, store, mount, layer.root) {
            return Some(ActivePickerMatch::RowKey {
                key,
                path: None,
                view,
            });
        }
    }
    None
}

#[cfg(feature = "color")]
fn find_open_studio_color_picker(
    tree: &UiTree,
    store: &DataStore,
    mount: &MountedBundle,
    root: NodeId,
) -> Option<(u64, UiValue)> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if !mount.is_live_node(node) {
            continue;
        }
        if mount.tag(node) == Some(ColorPickerParts::STUDIO_TAG.tag) {
            if let Some(view) = crate::color::studio_picker_view(store, mount, node)
                && let Some(row_key) = mount.authored_row_key(store, node)
            {
                return Some((row_key, view));
            }
            continue;
        }
        if node != root
            && mount
                .registered_tags()
                .iter()
                .any(|spec| spec.is_part_boundary() && mount.tag(node) == Some(spec.tag))
        {
            continue;
        }
        stack.extend(tree.children(node).iter().copied().rev());
    }
    None
}

#[derive(Debug)]
struct StudioProjection {
    path: PathId,
    next_key: u64,
    keys: HashMap<SmolStr, u64>,
    scalars: HashMap<u64, (SmolStr, StudioValueKind)>,
    channels: HashMap<u64, (u64, SmolStr)>,
    choices: HashMap<u64, (u64, SmolStr)>,
    #[cfg(feature = "color")]
    presented_picker: Option<PresentedPicker>,
}

impl StudioProjection {
    fn new(path: PathId) -> Self {
        Self {
            path,
            next_key: 0,
            keys: HashMap::new(),
            scalars: HashMap::new(),
            channels: HashMap::new(),
            choices: HashMap::new(),
            #[cfg(feature = "color")]
            presented_picker: None,
        }
    }

    fn key(&mut self, previous: &HashMap<SmolStr, u64>, name: &str) -> Option<u64> {
        let key = if let Some(&existing) = previous.get(name) {
            existing
        } else {
            self.next_key = self.next_key.checked_add(1)?;
            self.next_key
        };
        self.keys.insert(name.into(), key);
        Some(key)
    }

    fn publish(
        &mut self,
        store: &mut DataStore,
        selection: &UiValue,
        rows: &[UiValue],
        bindings: HashMap<SmolStr, EditorBindings>,
        active_picker: Option<&ActivePickerMatch>,
        copy_enabled: bool,
    ) -> Result<(), InspectorSkinError> {
        let value = self
            .project(selection, rows, bindings, active_picker, copy_enabled)
            .ok_or(InspectorSkinError::Port(STUDIO_MODEL))?;
        set_projection(store, self.path, value, STUDIO_MODEL)
    }

    fn project(
        &mut self,
        selection: &UiValue,
        rows: &[UiValue],
        mut bindings: HashMap<SmolStr, EditorBindings>,
        active_picker: Option<&ActivePickerMatch>,
        copy_enabled: bool,
    ) -> Option<UiValue> {
        let previous = std::mem::take(&mut self.keys);
        self.scalars.clear();
        self.channels.clear();
        self.choices.clear();
        let mut groups: Vec<(u64, &str, Vec<UiValue>, bool)> = Vec::new();
        for row in rows {
            let row = row.as_object()?;
            let favorite = row["in_favorites"].as_bool()?;
            let section = row["section"].as_str()?;
            let group_name = if favorite { "Favorites" } else { section };
            let group_key = if favorite {
                "favorites".into()
            } else {
                format_smolstr!("group/{section}")
            };
            let id = match self.keys.get(&group_key) {
                Some(&id) => id,
                None => self.key(&previous, &group_key)?,
            };
            if groups.last().is_none_or(|group| group.0 != id) {
                groups.push((
                    id,
                    group_name,
                    Vec::new(),
                    row["section_expanded"].as_bool()?,
                ));
            }
            groups.last_mut()?.2.push(self.field(
                &previous,
                row,
                bindings.remove(row["id"].as_str()?).unwrap_or_default(),
                active_picker,
                copy_enabled,
            )?);
        }
        let groups = groups
            .into_iter()
            .map(|(id, label, fields, expanded)| {
                object([
                    ("id", id.into()),
                    ("label", label.into()),
                    ("fields", UiValue::from(fields)),
                    ("expanded", expanded.into()),
                ])
            })
            .collect::<Vec<_>>();
        let selection = selection.as_object();
        Some(object([
            (
                "document",
                selection
                    .and_then(|model| model.get("document"))
                    .cloned()
                    .unwrap_or(UiValue::U64(0)),
            ),
            (
                "targets",
                selection
                    .and_then(|model| model.get("targets"))
                    .cloned()
                    .unwrap_or(UiValue::List([].into())),
            ),
            ("groups", UiValue::from(groups)),
        ]))
    }

    fn field(
        &mut self,
        previous: &HashMap<SmolStr, u64>,
        row: &BTreeMap<SmolStr, UiValue>,
        bindings: EditorBindings,
        active_picker: Option<&ActivePickerMatch>,
        copy_enabled: bool,
    ) -> Option<UiValue> {
        let id = self.key(previous, row["id"].as_str()?)?;
        let scalar = row["scalar"].as_object()?;
        let kind = scalar["kind"].as_str()?;
        let studio_kind = StudioValueKind::from_scalar(kind);
        self.scalars
            .insert(id, (scalar["id"].as_str()?.into(), studio_kind));
        let channels = row["channels"]
            .as_list()?
            .iter()
            .map(|channel| {
                let channel = channel.as_object()?;
                let key = channel["id"].as_str()?;
                let cid = self.key(previous, key)?;
                self.channels.insert(cid, (id, key.into()));
                let label = channel["label"].as_str()?;
                let axis = match label {
                    "X" => 1,
                    "Y" => 2,
                    "Z" => 3,
                    "W" => 4,
                    _ => 0,
                };
                Some(object([
                    ("id", cid.into()),
                    ("consensus", channel["value"].clone()),
                    ("mixed_min", channel["mixed_min"].clone()),
                    ("mixed_max", channel["mixed_max"].clone()),
                    ("mixed", (channel["value"] == UiValue::U64(2)).into()),
                    ("label", label.into()),
                    (
                        "value",
                        same_value(&channel["value"])
                            .cloned()
                            .unwrap_or(UiValue::Null),
                    ),
                    ("axis", UiValue::U64(axis)),
                    (
                        "read_only",
                        (!channel["editable"].as_bool()?
                            || (same_value(&channel["value"]).is_none()
                                && channel["value"] != UiValue::U64(2)))
                        .into(),
                    ),
                    (
                        "reason",
                        channel["read_only_reason"].as_str().unwrap_or("").into(),
                    ),
                ]))
            })
            .collect::<Option<Vec<_>>>()?;
        let choices = scalar["choices"]
            .as_list()?
            .iter()
            .map(|choice| {
                let label = choice.as_object()?.get("id")?.as_str()?;
                let key = self.key(previous, &format_smolstr!("choice/{id}/{label}"))?;
                self.choices.insert(key, (id, label.into()));
                Some((key, label))
            })
            .collect::<Option<Vec<_>>>()?;
        let status = row["override_state"].as_str()?;
        let (value, scalar_mixed) = studio_kind.project(scalar, &choices);
        let mixed = if channels.is_empty() {
            scalar_mixed
        } else {
            channels.iter().any(|c| {
                c.as_object()
                    .is_some_and(|c| c["mixed"].as_bool() == Some(true))
            })
        };
        let choices = choices
            .into_iter()
            .map(|(key, label)| object([("id", key.into()), ("label", label.into())]))
            .collect::<Vec<_>>();
        // Keep the reflection model's string tags at the adapter boundary.
        // These ordinals follow InspectorFieldKind and InspectorNumberKind in Studio.
        let field_kind = match kind {
            "number" => 1,
            "int" => 2,
            "uint" => 3,
            "boolean" => 4,
            "text" => 5,
            "enum" => 6,
            "color" => 7,
            "rgb" => 8,
            "asset" => 9,
            "list" => 10,
            "map" => 11,
            "record" => 12,
            _ => 0,
        };
        let mut numeric = row["numeric"].as_object()?.clone();
        let number_kind = match numeric["kind"].as_str()? {
            "float" => 0,
            "int" => 1,
            "uint" => 2,
            _ => return None,
        };
        numeric.insert("kind".into(), UiValue::U64(number_kind));
        let keyframe = row["keyframe"].as_str();
        let can_copy = copy_enabled
            && (studio_kind.is_available(scalar)
                || channels.iter().any(|c| {
                    c.as_object()
                        .and_then(|c| c.get("consensus"))
                        .is_some_and(is_available_consensus)
                }));
        let picker_view = if matches!(studio_kind, StudioValueKind::Color) {
            active_picker
                .and_then(|active| active.for_field(id, row["path"].as_str()))
                .cloned()
                .unwrap_or(UiValue::Null)
        } else {
            UiValue::Null
        };
        Some(object([
            ("id", id.into()),
            ("label", row["label"].clone()),
            ("address", row["id"].clone()),
            ("editors", UiValue::from(bindings.rows)),
            ("axes", UiValue::from(bindings.axes)),
            ("depth", row["depth"].clone()),
            ("count", row["child_count"].clone()),
            ("kind", UiValue::U64(field_kind)),
            ("asset_types", scalar["asset_types"].clone()),
            ("numeric", UiValue::Object(numeric.into())),
            (
                "path",
                if status != "unsupported" || matches!(kind, "color" | "rgb") {
                    row["path"].clone()
                } else {
                    UiValue::Null
                },
            ),
            ("value", value),
            (
                "uint_value",
                same_value(&scalar["unsigned"])
                    .cloned()
                    .unwrap_or(UiValue::Null),
            ),
            (
                "status",
                object([
                    ("overridden", (status == "overridden").into()),
                    ("can_keyframe", (keyframe != Some("unsupported")).into()),
                    ("keyframed", (keyframe == Some("keyed")).into()),
                    (
                        "animated_unkeyed",
                        (keyframe == Some("animated_unkeyed")).into(),
                    ),
                    ("driven", scalar["driven"].clone()),
                    ("mixed", mixed.into()),
                    ("read_only", row["read_only"].clone()),
                    ("reason", scalar["read_only_reason"].clone()),
                    ("can_copy", can_copy.into()),
                ]),
            ),
            ("channels", UiValue::from(channels)),
            ("choices", UiValue::from(choices)),
            ("picker_view", picker_view),
        ]))
    }
}

#[derive(Debug, Clone, Copy)]
enum StudioValueKind {
    Number,
    Int,
    UInt,
    Boolean,
    Text,
    Choice,
    Color,
    Asset,
    Collection,
    Unavailable,
}

impl StudioValueKind {
    fn from_scalar(kind: &str) -> Self {
        match kind {
            "number" => Self::Number,
            "int" => Self::Int,
            "uint" => Self::UInt,
            "boolean" => Self::Boolean,
            "text" => Self::Text,
            "asset" => Self::Asset,
            "list" | "map" | "record" => Self::Collection,
            "enum" => Self::Choice,
            "color" | "rgb" => Self::Color,
            _ => Self::Unavailable,
        }
    }

    fn ordinal(self) -> u64 {
        match self {
            Self::Number | Self::Int | Self::UInt => 0,
            Self::Boolean => 1,
            Self::Text => 2,
            Self::Choice => 3,
            Self::Color => 4,
            Self::Unavailable => 5,
            Self::Asset => 6,
            Self::Collection => 7,
        }
    }

    fn reading_key(self) -> Option<&'static str> {
        match self {
            Self::Number => Some("number"),
            Self::Int => Some("integer"),
            Self::UInt => Some("unsigned"),
            Self::Boolean => Some("boolean"),
            Self::Text | Self::Choice | Self::Asset => Some("text"),
            Self::Color => Some("color"),
            Self::Collection | Self::Unavailable => None,
        }
    }

    fn is_available(self, scalar: &BTreeMap<SmolStr, UiValue>) -> bool {
        self.reading_key()
            .and_then(|key| scalar.get(key))
            .is_some_and(is_available_consensus)
    }

    fn project(
        self,
        scalar: &BTreeMap<SmolStr, UiValue>,
        choices: &[(u64, &str)],
    ) -> (UiValue, bool) {
        let Some(key) = self.reading_key() else {
            return (UiValue::U64(self.ordinal()), false);
        };
        let reading = &scalar[key];
        let same = same_value(reading);
        let value = match self {
            Self::Number | Self::Int | Self::UInt => same
                .and_then(finite_number)
                .map_or(UiValue::Null, Into::into),
            Self::Text | Self::Asset => same.and_then(UiValue::as_str).unwrap_or("").into(),
            Self::Choice => same
                .and_then(UiValue::as_str)
                .and_then(|value| choices.iter().find(|(_, label)| *label == value))
                .map_or(UiValue::Null, |(key, _)| UiValue::U64(*key)),
            _ => same.cloned().unwrap_or(UiValue::Null),
        };
        (
            variant_value(self.ordinal(), value),
            reading == &UiValue::U64(2),
        )
    }
}

fn is_available_consensus(reading: &UiValue) -> bool {
    !matches!(reading.as_list(), Some([UiValue::U64(3), ..]))
}

fn same_value(reading: &UiValue) -> Option<&UiValue> {
    let [UiValue::U64(0), value] = reading.as_list()? else {
        return None;
    };
    Some(value)
}

fn variant_value(variant: u64, value: UiValue) -> UiValue {
    UiValue::List([UiValue::U64(variant), value].into())
}

pub(crate) fn numeric_settings(
    controller: &InspectorController,
    meta: &fret_data::FieldMeta,
) -> UiValue {
    // Preserve the schema's decimal speed when integrating pointer deltas in f64.
    let speed = |v: f32| v.to_string().parse::<f64>().unwrap_or(f64::from(v));
    let (kind, min, max, speed) = match *crate::collections::payload_kind(meta.kind()) {
        FieldKind::Int { min, max } => ("int", min.map(|v| v as f64), max.map(|v| v as f64), 1.),
        FieldKind::UInt { min, max } => (
            "uint",
            Some(min.unwrap_or(0) as f64),
            max.map(|v| v as f64),
            1.,
        ),
        FieldKind::Float {
            min,
            max,
            drag_speed,
        } => ("float", min, max, speed(drag_speed)),
        FieldKind::Vec2 { drag_speed }
        | FieldKind::Vec3 { drag_speed }
        | FieldKind::Vec4 { drag_speed } => ("float", None, None, speed(drag_speed)),
        _ => ("float", None, None, 0.01),
    };
    let [soft_min, soft_max] =
        controller
            .soft_bounds_for(meta.path())
            .map_or([min, max], |[soft_lo, soft_hi]| {
                let lo = min.map_or(soft_lo, |lo| lo.max(soft_lo));
                let hi = max.map_or(soft_hi, |hi| hi.min(soft_hi));
                if lo <= hi {
                    [Some(lo), Some(hi)]
                } else {
                    [min, max]
                }
            });
    let [mixed_min, mixed_max] = controller.relative_bounds(meta.path(), None, min, max);
    let number = |n: Option<f64>| n.map_or(UiValue::Null, UiValue::F64);
    let integer = kind != "float";
    object([
        ("kind", kind.into()),
        ("mixed_min", number(mixed_min)),
        ("mixed_max", number(mixed_max)),
        ("min", number(min)),
        ("max", number(max)),
        ("soft_min", number(soft_min)),
        ("soft_max", number(soft_max)),
        (
            "unit",
            meta.unit().cloned().map_or(UiValue::Null, Into::into),
        ),
        (
            "step",
            number(if integer {
                Some(meta.step().unwrap_or(1.).round().max(1.))
            } else {
                meta.step()
            }),
        ),
        (
            "precision",
            UiValue::I64(if integer {
                0
            } else {
                i64::from(meta.precision().unwrap_or(2))
            }),
        ),
        ("speed", speed.into()),
    ])
}

#[allow(clippy::too_many_arguments)]
fn project_field(
    controller: &InspectorController,
    field: FieldView,
    has_request: bool,
    prefix: &str,
    section_name: &str,
    section_expanded: bool,
    depth: i64,
    filter_query: &str,
    rows: &mut Vec<UiValue>,
    routes: &mut HashMap<SmolStr, ChannelRoute>,
) {
    let path = field.meta.path();
    let generation = controller.row_generation(path);
    let row = format_smolstr!("{}/{}/{prefix}field/{path}", generation.0, generation.1);
    // Presence is independent of consensus: mixed numeric values can be edited, while
    // a selection with absent optional vectors must first acquire a value.
    let editable = has_request
        && !field.read_only
        && field
            .presence
            .as_ref()
            .is_none_or(|presence| *presence == Consensus::Same(true));
    let channels = field
        .channels
        .into_iter()
        .map(|channel| {
            let id = format_smolstr!("{row}/{}", channel.channel.index());
            let [mixed_min, mixed_max] =
                controller.relative_bounds(path, Some(channel.channel), None, None);
            let record = object([
                ("id", id.clone().into()),
                ("label", channel.label.into()),
                ("mixed_min", mixed_min.map_or(UiValue::Null, UiValue::F64)),
                ("mixed_max", mixed_max.map_or(UiValue::Null, UiValue::F64)),
                ("value", channel_consensus(channel.value)),
                ("driven", field.driven.into()),
                ("editable", editable.into()),
                ("draft", draft_model(channel.draft)),
                (
                    "read_only_reason",
                    field
                        .read_only_reason
                        .clone()
                        .map_or(UiValue::Null, Into::into),
                ),
            ]);
            if editable {
                routes.insert(
                    id,
                    ChannelRoute {
                        path: path.clone(),
                        channel: Some(channel.channel),
                        generation,
                        numeric: true,
                        color_exposure: false,
                    },
                );
            }
            record
        })
        .collect();
    let payload = crate::collections::payload_kind(field.meta.kind());
    let (kind, choices, asset_types) = match payload {
        FieldKind::Float { .. } => ("number", Vec::new(), Vec::new()),
        FieldKind::Int { .. } => ("int", Vec::new(), Vec::new()),
        FieldKind::UInt { .. } => ("uint", Vec::new(), Vec::new()),
        FieldKind::Bool => ("boolean", Vec::new(), Vec::new()),
        FieldKind::String => ("text", Vec::new(), Vec::new()),
        FieldKind::Color => ("color", Vec::new(), Vec::new()),
        FieldKind::Rgb => ("rgb", Vec::new(), Vec::new()),
        FieldKind::Asset { types } => (
            "asset",
            Vec::new(),
            types
                .iter()
                .map(|ty| UiValue::from(ty.as_str()))
                .collect::<Vec<_>>(),
        ),
        FieldKind::Record(_) => ("record", Vec::new(), Vec::new()),
        FieldKind::List(_) => ("list", Vec::new(), Vec::new()),
        FieldKind::Map { .. } => ("map", Vec::new(), Vec::new()),
        FieldKind::Enum(choices) => (
            "enum",
            choices
                .iter()
                .map(|choice| object([("id", choice.as_str().into())]))
                .collect::<Vec<_>>(),
            Vec::new(),
        ),
        _ => ("unavailable", Vec::new(), Vec::new()),
    };
    let is_numeric = matches!(kind, "number" | "int" | "uint");
    let is_color = matches!(kind, "color" | "rgb");
    let is_container = matches!(kind, "record" | "list" | "map");
    let scalar = {
        let editable = editable && !matches!(kind, "unavailable" | "record" | "list" | "map");
        let reading = channel_consensus(field.value.clone());
        let unavailable = variant_value(3, "Unavailable".into());
        let id = format_smolstr!("{row}/scalar");
        if editable {
            routes.insert(
                id.clone(),
                ChannelRoute {
                    path: path.clone(),
                    channel: None,
                    generation,
                    numeric: is_numeric,
                    color_exposure: is_color,
                },
            );
        }
        object([
            ("id", id.into()),
            ("kind", kind.into()),
            (
                "number",
                if kind == "number" {
                    reading.clone()
                } else {
                    unavailable.clone()
                },
            ),
            (
                "integer",
                if kind == "int" {
                    reading.clone()
                } else {
                    unavailable.clone()
                },
            ),
            (
                "unsigned",
                if kind == "uint" {
                    reading.clone()
                } else {
                    unavailable.clone()
                },
            ),
            (
                "boolean",
                if kind == "boolean" {
                    reading.clone()
                } else {
                    unavailable.clone()
                },
            ),
            (
                "text",
                if matches!(kind, "text" | "enum" | "asset") {
                    reading.clone()
                } else {
                    unavailable.clone()
                },
            ),
            ("color", if is_color { reading } else { unavailable }),
            ("asset_types", UiValue::List(asset_types.into())),
            ("choices", UiValue::List(choices.into())),
            ("editable", editable.into()),
            ("driven", field.driven.into()),
            ("draft", draft_model(field.draft)),
            (
                "read_only_reason",
                field
                    .read_only_reason
                    .clone()
                    .map_or(UiValue::Null, Into::into),
            ),
        ])
    };
    let numeric = numeric_settings(controller, &field.meta);
    let (path, label) = field.meta.into_path_and_label();
    let label = if label.is_empty() {
        path.clone()
    } else {
        label
    };
    let (match_start, match_end) = fuzzy_match_span(&label, filter_query);
    let override_state = match field.override_state {
        Consensus::Same(crate::OverrideState::Overridden) => "overridden",
        Consensus::Same(crate::OverrideState::Inherited) => "inherited",
        Consensus::Mixed => "mixed",
        _ => "unsupported",
    };
    let keyframe = match field.keyframe {
        Consensus::Same(crate::KeyframeMark::KeyedAtPlayhead) => "keyed",
        Consensus::Same(crate::KeyframeMark::AnimatedUnkeyed) => "animated_unkeyed",
        Consensus::Same(crate::KeyframeMark::Unanimated) => "unanimated",
        Consensus::Mixed => "mixed",
        _ => "unsupported",
    };
    let child_count = field.children.len() as i64;
    rows.push(object([
        ("id", row.into()),
        ("label", label.into()),
        ("path", path.into()),
        ("section", section_name.into()),
        ("section_expanded", section_expanded.into()),
        // Studio hosts may consume color and reset events directly. Only the native
        // action routes depend on edit_request, not the reflected field's mutability.
        ("read_only", field.read_only.into()),
        ("depth", UiValue::I64(depth)),
        ("favorite", field.favorite.into()),
        ("in_favorites", (!prefix.is_empty()).into()),
        ("override_state", override_state.into()),
        ("keyframe", keyframe.into()),
        ("collapsible", (is_container || child_count > 0).into()),
        ("child_count", UiValue::I64(child_count)),
        ("numeric", numeric),
        (
            "match_start",
            match_start.map_or(UiValue::Null, UiValue::I64),
        ),
        ("match_end", match_end.map_or(UiValue::Null, UiValue::I64)),
        (
            "asset_status",
            field.asset_status.map_or(UiValue::Null, Into::into),
        ),
        (
            "missing_count",
            field
                .asset_status
                .map_or(UiValue::Null, |_| UiValue::I64(field.missing_count as i64)),
        ),
        (
            "incompatible_count",
            field.asset_status.map_or(UiValue::Null, |_| {
                UiValue::I64(field.incompatible_count as i64)
            }),
        ),
        ("channels", UiValue::List(channels)),
        ("scalar", scalar),
    ]));
    if depth < MAX_INSPECT_DEPTH as i64 {
        for child in field.children {
            project_field(
                controller,
                child,
                has_request,
                prefix,
                section_name,
                section_expanded,
                depth + 1,
                filter_query,
                rows,
                routes,
            );
        }
    }
}

fn fuzzy_match_span(label: &str, query_lower: &str) -> (Option<i64>, Option<i64>) {
    if query_lower.is_empty() {
        return (None, None);
    }
    let mut folded = String::new();
    let mut spans = Vec::new();
    for (offset, ch) in label.char_indices() {
        for lower in ch.to_lowercase() {
            folded.push(lower);
            spans.extend(std::iter::repeat_n(
                (offset as i64, (offset + ch.len_utf8()) as i64),
                lower.len_utf8(),
            ));
        }
    }
    if let Some(start) = folded.find(query_lower) {
        return (
            Some(spans[start].0),
            Some(spans[start + query_lower.len() - 1].1),
        );
    }
    let mut query = query_lower.chars().peekable();
    let mut start = None;
    for (offset, ch) in folded.char_indices() {
        if query.next_if_eq(&ch).is_some() {
            start.get_or_insert(spans[offset].0);
            if query.peek().is_none() {
                return (start, Some(spans[offset].1));
            }
        }
    }
    (None, None)
}

#[test]
fn folded_matches_use_original_utf8_ranges() {
    for (label, query, expected) in [
        ("İ灯", "灯", "灯"),
        ("İ灯", "\u{307}", "İ"),
        ("aİx灯", "i灯", "İx灯"),
        ("e\u{301}中文", "\u{301}中", "\u{301}中"),
    ] {
        let (a, b) = fuzzy_match_span(label, query);
        assert_eq!(&label[a.unwrap() as usize..b.unwrap() as usize], expected);
    }
    assert_eq!(fuzzy_match_span("İ灯", "灯"), (Some(2), Some(5)));
}

fn draft_model(draft: Option<FieldDraft>) -> UiValue {
    let Some(draft) = draft else {
        return UiValue::Null;
    };
    let (mode, value) = match draft.mode {
        EditMode::Absolute(value) => ("absolute", value),
        EditMode::RelativeDelta(delta) => ("relative_delta", delta.into()),
        EditMode::ScaleRatio(ratio) => ("scale_ratio", ratio.into()),
    };
    object([
        ("mode", mode.into()),
        (
            "number",
            value
                .as_f64()
                .filter(|value| value.is_finite())
                .map_or(UiValue::Null, Into::into),
        ),
        ("integer", value.as_i64().map_or(UiValue::Null, Into::into)),
        ("unsigned", value.as_u64().map_or(UiValue::Null, Into::into)),
        ("boolean", value.as_bool().map_or(UiValue::Null, Into::into)),
        ("text", value.as_str().map_or(UiValue::Null, Into::into)),
        (
            "color",
            if matches!(value, UiValue::Color(_)) {
                value
            } else {
                UiValue::Null
            },
        ),
        (
            "issue",
            draft.issue.map_or(UiValue::Null, |issue| {
                let (code, message) = issue.into_parts();
                object([("code", code.into()), ("message", message.into())])
            }),
        ),
    ])
}

fn channel_consensus(value: Consensus<UiValue>) -> UiValue {
    match value {
        Consensus::Same(value) => variant_value(0, value),
        Consensus::SameNull => UiValue::U64(1),
        Consensus::Mixed => UiValue::U64(2),
        Consensus::Unavailable(reason) => variant_value(3, reason.0.into()),
    }
}

fn finite_number(value: &UiValue) -> Option<f64> {
    match value {
        UiValue::F64(value) if value.is_finite() => Some(*value),
        UiValue::I64(value) if value.unsigned_abs() <= MAX_EXACT_INTEGER => Some(*value as f64),
        UiValue::U64(value) if *value <= MAX_EXACT_INTEGER => Some(*value as f64),
        _ => None,
    }
}

fn object<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(BTreeMap::from(fields.map(|(key, value)| (key.into(), value))).into())
}
