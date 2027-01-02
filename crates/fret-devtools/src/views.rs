use fret_base::WriteRejection;
use fret_core::{
    NodeId, NodeKind, PathId, PseudoState, UiAction, UiTree,
    layout::Length,
    paint::{FullDamageReason, ScrollPaintFallback, SubtreeMissReason},
    semantics::SemanticsFlags,
};
use fret_data::{
    DataStore, UiValue, ValueKind,
    runtime::MountedBundle,
    store::{InspectedValue, InspectionWriteError, PathInspection, StoreId},
};
use fret_render::{Color, TextureId};
use smol_str::SmolStr;
use std::{iter::successors, sync::Arc};

use crate::{
    ActionKind, DevToolsError, EventRecord, EventTrace, FastPathAttribution, FrameCounters,
    InputDiagnostic, Invalidation, PerfHistory, ReactiveEdgeDiagnostic, ReactivePath,
    RendererPrepareFallback, RendererStatsSnapshot, Session,
    elements::node_label,
    skin::{count, list, object},
};

const PAGE_SIZE: usize = 128;

pub(crate) fn elements(session: &Session, tree: &UiTree, can_reset_state: bool) -> UiValue {
    let overlays = session.overlays.toggles;
    let forced = session.preview_mask(tree);
    let selected = session.selected_subject(tree);
    object([
        ("count", count(session.elements.rows().len())),
        ("selected", node_value(selected)),
        ("can_reset_state", can_reset_state.into()),
        (
            "selected_label",
            selected
                .and_then(|_| session.elements.selected_label())
                .map_or(UiValue::Null, |label| label.clone().into()),
        ),
        ("hover", forced.contains(PseudoState::HOVERED).into()),
        (
            "focus_visible",
            forced.contains(PseudoState::FOCUS_VISIBLE).into(),
        ),
        ("active", forced.contains(PseudoState::ACTIVE).into()),
        ("disabled", forced.contains(PseudoState::DISABLED).into()),
        (
            "accessibility",
            selected
                .filter(|_| {
                    session.panel.accessibility_details.is_some_and(|details| {
                        successors(Some(details), |&node| tree.parent(node))
                            .all(|node| tree.eligibility(node).is_painted())
                    })
                })
                .map_or(UiValue::Null, |node| accessibility(tree, node)),
        ),
        ("box_model", overlays.box_model.into()),
        ("clips", overlays.clips.into()),
        ("dirty", overlays.dirty.into()),
        ("batches", overlays.batches.into()),
    ])
}

fn accessibility(tree: &UiTree, node: NodeId) -> UiValue {
    let Some(semantics) = tree.semantics_projection().node(node) else {
        return UiValue::Null;
    };
    let redacted = semantics.flags.contains(SemanticsFlags::SECRET);
    let value = if redacted {
        UiValue::Null
    } else {
        semantics.value.map_or(UiValue::Null, UiValue::from)
    };
    let numeric = semantics
        .numeric
        .filter(|_| !redacted)
        .map_or(UiValue::Null, |numeric| {
            object([
                ("value", numeric.value().into()),
                ("min", numeric.min().into()),
                ("max", numeric.max().into()),
                ("step", numeric.step().into()),
            ])
        });
    object([
        ("role", enum_name(semantics.role)),
        (
            "label",
            semantics.label.map_or(UiValue::Null, UiValue::from),
        ),
        (
            "description",
            semantics.description.map_or(UiValue::Null, UiValue::from),
        ),
        (
            "flags",
            names(semantics.flags.iter_names().map(|(name, _)| name)),
        ),
        (
            "actions",
            names(semantics.actions.iter_names().map(|(name, _)| name)),
        ),
        ("value", value),
        ("numeric", numeric),
        ("redacted", redacted.into()),
    ])
}

fn names(names: impl Iterator<Item = &'static str>) -> UiValue {
    let names = names.collect::<Vec<_>>().join(" | ");
    if names.is_empty() {
        UiValue::Null
    } else {
        names.into()
    }
}

impl Session {
    pub(crate) fn project_style(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mounts: &[&mut MountedBundle],
    ) -> UiValue {
        let selected = self.selected_subject(tree);
        let properties = selected.and_then(|node| {
            mounts
                .iter()
                .find_map(|mount| mount.style_trace(tree, store, node))
        });
        object([
            ("selected", node_value(selected)),
            ("available", properties.is_some().into()),
            (
                "properties",
                list(properties.into_iter().flatten().map(
                    |(name, value, origin, dependencies)| {
                        object([
                            ("property", name.into()),
                            ("value", value.cloned().unwrap_or(UiValue::Null)),
                            ("origin", origin.into()),
                            (
                                "dependencies",
                                list(dependencies.into_iter().map(|path| path_edge(store, path))),
                            ),
                        ])
                    },
                )),
            ),
        ])
    }
}

pub(crate) fn events(
    session: &mut Session,
    tree: &UiTree,
    store: &DataStore,
    mounts: &[&mut MountedBundle],
) -> UiValue {
    let (layout_blame, container_diagnostics) = session.cached_containers(tree);
    let node_dependencies = session.cached_node_dependencies(tree, store, mounts);
    let tap = &session.events;
    let filter = session.event_filter;
    object([
        (
            "rows",
            list(tap.records(filter).map(|record| event(*record, store))),
        ),
        ("paused", tap.is_paused().into()),
        ("filter", filter.name().into()),
        ("dropped", count(tap.dropped())),
        (
            "input_trace",
            list(
                session
                    .input_trace
                    .diagnostics(tree)
                    .map(InputDiagnostic::model),
            ),
        ),
        ("layout_blame", layout_blame),
        ("container_diagnostics", container_diagnostics),
        ("node_dependencies", node_dependencies),
        (
            "wake",
            session
                .wake_diagnostics(tree, tree.frame_monotonic_ns())
                .as_ref()
                .map_or(UiValue::Null, |wake| wake.model()),
        ),
    ])
}

fn event(record: EventRecord, store: &DataStore) -> UiValue {
    fn action_kind(kind: ActionKind) -> &'static str {
        match kind {
            ActionKind::Trigger(_) => "Trigger",
            ActionKind::Edit { .. } => "SetPath",
            ActionKind::DragDrop => "DragDrop",
            ActionKind::DragEnd => "DragEnd",
            ActionKind::DragCancel => "DragCancel",
            ActionKind::ExternalFileDrop => "ExternalFileDrop",
            ActionKind::Other => "Other",
        }
    }

    let (category, kind, detail) = match record.trace {
        EventTrace::Input {
            kind,
            target,
            seat,
            consumed,
        } => (
            "input",
            enum_name(kind),
            object([
                ("target", node_value(target)),
                ("seat", seat.0.into()),
                ("consumed", consumed.into()),
            ]),
        ),
        EventTrace::Route(route) => (
            "routing",
            enum_name(route.kind),
            object([
                ("target", node_value(route.target)),
                ("seat", route.seat.0.into()),
                ("consumed", route.consumed.into()),
            ]),
        ),
        EventTrace::Action {
            kind,
            source,
            destination,
            source_kind,
            seat,
            transaction,
        } => {
            let (category, id, phase, path, redacted) = match kind {
                ActionKind::Trigger(id) => {
                    ("action", id.0.into(), UiValue::Null, UiValue::Null, false)
                }
                ActionKind::Edit { path, phase } => {
                    let path = path.filter(|&path| !store.is_diagnostic_redacted(path));
                    (
                        "edit",
                        UiValue::Null,
                        enum_name(phase),
                        path.map_or(UiValue::Null, |path| path.0.into()),
                        path.is_none(),
                    )
                }
                _ => ("action", UiValue::Null, UiValue::Null, UiValue::Null, false),
            };
            (
                category,
                action_kind(kind).into(),
                object([
                    ("source", node_value(source)),
                    ("target", node_value(destination)),
                    ("action_id", id),
                    ("provenance", source_kind.map_or(UiValue::Null, enum_name)),
                    ("seat", seat.map_or(UiValue::Null, |seat| seat.0.into())),
                    (
                        "transaction",
                        transaction.map_or(UiValue::Null, |id| count(id.0)),
                    ),
                    ("phase", phase),
                    ("path", path),
                    ("redacted", redacted.into()),
                ]),
            )
        }
        EventTrace::Cue {
            source,
            trigger,
            haptic,
            source_kind,
            seat,
        } => (
            "cue",
            enum_name(trigger),
            object([
                ("source", node_value(Some(source))),
                ("haptic", enum_name(haptic)),
                ("provenance", enum_name(source_kind)),
                ("seat", seat.0.into()),
            ]),
        ),
    };
    object([
        ("id", count(record.sequence)),
        ("category", category.into()),
        ("kind", kind),
        ("surface", node_value(Some(record.surface.root()))),
        ("detail", detail),
    ])
}

#[derive(Default)]
pub(crate) struct RendererHud {
    sample: Option<(RendererStatsSnapshot, SmolStr)>,
}

pub(crate) fn sync_perf(
    session: &mut Session,
    tree: &mut UiTree,
    store: &mut DataStore,
) -> Result<(), DevToolsError> {
    let (core, renderer) = session
        .observed()
        .map(|observed| (observed.counters, observed.renderer_stats))
        .unwrap_or_default();
    if session
        .renderer_hud
        .sample
        .as_ref()
        .map(|(stats, _)| *stats)
        != renderer
    {
        session.renderer_hud.sample = renderer.map(|stats| (stats, renderer_summary(stats)));
    }
    let model = perf(&session.perf, core, session.renderer_hud.sample.as_ref());
    let _ = store.set(session.panel.ports.perf, model);
    session.flush_panel(tree, store)?;
    Ok(())
}

fn renderer_summary(stats: RendererStatsSnapshot) -> SmolStr {
    let kb = |bytes| bytes as f64 / 1024.0;
    let overdraw = (u64::from(stats.estimated_overdraw_thousandths) + 5) / 10;
    format!(
        "Draw Calls {} / Batch Breaks {}\nEstimated Overdraw {}.{:02}x\nPass Traffic {:.2} MPix\nGlyph Atlas {:.0} KB / {} pages\nOffscreen Layer {:.0} KB / Backdrop {:.0} KB\nVRAM Estimate {:.0} KB",
        stats.draw_calls,
        stats.batch_breaks,
        overdraw / 100,
        overdraw % 100,
        stats.pass_pixel_traffic as f64 / 1_000_000.0,
        kb(stats.glyph_atlas_bytes),
        stats.glyph_atlas_pages,
        kb(stats.layer_attachment_bytes),
        kb(stats.backdrop_attachment_bytes),
        kb(stats.peak_vram_estimate_bytes),
    ).into()
}

fn perf(
    history: &PerfHistory,
    counters: Option<FrameCounters>,
    renderer: Option<&(RendererStatsSnapshot, SmolStr)>,
) -> UiValue {
    let mut model = object([
        ("available", history.is_available().into()),
        ("frames", count(history.frames().len())),
        ("fast_paths", fast_paths(history.attribution())),
        (
            "series",
            list(history.cached_series().iter().copied().map(|series| {
                let stage = series.stage.label();
                let device = series.device.label();
                object([
                    ("id", smol_str::format_smolstr!("{stage}-{device}").into()),
                    ("stage", stage.into()),
                    ("device", device.into()),
                    (
                        "latest_ms",
                        history
                            .latest_frame_duration(series)
                            .map_or(UiValue::Null, |time| (time.as_secs_f64() * 1000.0).into()),
                    ),
                ])
            })),
        ),
        (
            "counters",
            counters.map_or(UiValue::Null, |stats| {
                object([
                    ("live_nodes", count(stats.live_nodes)),
                    ("spawned", count(stats.spawned)),
                    ("removed", count(stats.removed)),
                    ("invalidations", count(stats.invalidations)),
                    ("layout_passes", count(stats.layout_passes)),
                    ("affine_refreshes", count(stats.affine_refreshes)),
                    ("input_events", count(stats.input_events)),
                    ("draw_commands", count(stats.draw_commands)),
                    ("glyphs", count(stats.glyphs)),
                ])
            }),
        ),
    ]);
    if let Some((stats, summary)) = renderer
        && let UiValue::Object(fields) = &mut model
    {
        Arc::make_mut(fields).insert(
            "renderer".into(),
            object([
                ("summary", summary.clone().into()),
                ("instances", count(stats.instances)),
                ("draw_calls", count(stats.draw_calls)),
                ("batch_breaks", count(stats.batch_breaks)),
                ("viewport_pixels", count(stats.viewport_pixels)),
                (
                    "estimated_shaded_pixels",
                    count(stats.estimated_shaded_pixels),
                ),
                (
                    "estimated_overdraw_thousandths",
                    count(stats.estimated_overdraw_thousandths),
                ),
                ("pass_pixel_traffic", count(stats.pass_pixel_traffic)),
                ("glyph_atlas_pages", count(stats.glyph_atlas_pages)),
                ("glyph_atlas_bytes", count(stats.glyph_atlas_bytes)),
                (
                    "peak_offscreen_attachment_bytes",
                    count(stats.peak_offscreen_attachment_bytes),
                ),
                (
                    "layer_attachment_bytes",
                    count(stats.layer_attachment_bytes),
                ),
                (
                    "backdrop_attachment_bytes",
                    count(stats.backdrop_attachment_bytes),
                ),
                (
                    "peak_vram_estimate_bytes",
                    count(stats.peak_vram_estimate_bytes),
                ),
                ("backdrop_copy_bytes", count(stats.backdrop_copy_bytes)),
                (
                    "deferred_glyph_rasters",
                    count(stats.deferred_glyph_rasters),
                ),
                ("glyph_evictions", count(stats.glyph_evictions)),
                ("reclaimed_atlas_tiles", count(stats.reclaimed_atlas_tiles)),
                ("custom_materials", count(stats.custom_materials)),
            ]),
        );
    }
    model
}

fn fast_paths(stats: &FastPathAttribution) -> UiValue {
    let paint = stats.paint_sampled().then_some(stats);
    let renderer = stats.renderer_prepare_sampled().then_some(stats);
    object([
        (
            "subtree_hits",
            paint.map_or(UiValue::Null, |stats| count(stats.subtree_hits)),
        ),
        (
            "subtree_misses",
            paint.map_or(UiValue::Null, |stats| {
                reasons(SubtreeMissReason::ALL, |reason| {
                    stats.subtree_misses(reason)
                })
            }),
        ),
        (
            "scroll_hits",
            paint.map_or(UiValue::Null, |stats| count(stats.scroll_hits)),
        ),
        (
            "scroll_rebuilds",
            paint.map_or(UiValue::Null, |stats| count(stats.scroll_rebuilds)),
        ),
        (
            "scroll_visible",
            paint.map_or(UiValue::Null, |stats| count(stats.scroll_visible)),
        ),
        (
            "scroll_fallbacks",
            paint.map_or(UiValue::Null, |stats| {
                reasons(ScrollPaintFallback::ALL, |reason| {
                    stats.scroll_fallbacks(reason)
                })
            }),
        ),
        (
            "damage_incremental",
            paint.map_or(UiValue::Null, |stats| count(stats.damage_incremental)),
        ),
        (
            "damage_full",
            paint.map_or(UiValue::Null, |stats| {
                reasons(FullDamageReason::ALL, |reason| stats.damage_full(reason))
            }),
        ),
        (
            "renderer_prepare_hits",
            renderer.map_or(UiValue::Null, |stats| count(stats.renderer_prepare_hits)),
        ),
        (
            "renderer_prepare_fallbacks",
            renderer.map_or(UiValue::Null, |stats| {
                reasons(RendererPrepareFallback::ALL, |reason| {
                    stats.renderer_prepare_fallbacks(reason)
                })
            }),
        ),
    ])
}

fn reasons<Reason: std::fmt::Debug + Copy>(
    reasons: impl IntoIterator<Item = Reason>,
    missed: impl Fn(Reason) -> u64,
) -> UiValue {
    list(reasons.into_iter().map(|reason| {
        object([
            ("reason", enum_name(reason)),
            ("count", count(missed(reason))),
        ])
    }))
}

#[derive(Default)]
pub(crate) struct StoreView {
    pub(crate) selected: Option<PathId>,
    draft_seed: Option<DraftSeed>,
    paused_draft: Option<PausedDraft>,
    draft_redacted: bool,
    issue: Option<WriteRejection>,
    pub(crate) issue_revision: u64,
    pub(crate) page: usize,
    query: SmolStr,
    list_cache: Option<StoreListCache>,
    target_page: Vec<(PathId, Option<SmolStr>)>,
    rolling_last_page: Vec<(PathId, Option<SmolStr>)>,
}

struct StoreListCache {
    value_revision: u64,
    query: SmolStr,
    requested_page: usize,
    selected: Option<PathId>,
    clamped_page: usize,
    rows: UiValue,
    total: usize,
    has_next: bool,
}

struct DraftSeed {
    store: StoreId,
    path: PathId,
    revision: u64,
    draft_revision: u64,
}

struct PausedDraft {
    value: UiValue,
    follows_seed: bool,
}

impl StoreView {
    pub fn page(&mut self, action: &str) {
        match action {
            "first" => self.page = 0,
            "previous" => self.page = self.page.saturating_sub(1),
            "next" => self.page = self.page.saturating_add(1),
            _ => {}
        }
    }

    fn sync_draft(
        &mut self,
        store: &mut DataStore,
        draft: PathId,
        has_live_draft: impl FnOnce() -> bool,
    ) {
        let Some(path) = self.selected else {
            return;
        };
        let Some(revision) = store.revision(path) else {
            return;
        };
        if self.draft_seed.as_ref().is_some_and(|seed| {
            seed.store != store.id()
                || seed.path != path
                || seed.revision == revision
                || store.revision(draft) != Some(seed.draft_revision)
                || has_live_draft()
        }) || self
            .issue
            .as_ref()
            .is_some_and(|issue| issue.code() == InspectionWriteError::RevisionConflict.code())
        {
            return;
        }
        let Some(info) = store.inspect_path(path) else {
            return;
        };
        if !info.writable() {
            return;
        }
        let value = match info.value() {
            InspectedValue::Public(value) => format_draft(value),
            InspectedValue::Uninitialized => Some(String::new()),
            InspectedValue::Redacted => None,
        };
        let Some(value) = value else {
            return;
        };
        let _ = store.set(draft, value.into());
        self.draft_seed = store.revision(draft).map(|draft_revision| DraftSeed {
            store: store.id(),
            path,
            revision,
            draft_revision,
        });
    }

    fn write(&mut self, store: &mut DataStore, draft: PathId, input: Option<&UiValue>) {
        let Some(path) = self.selected else {
            return;
        };
        let result = (|| {
            let info = store
                .inspect_path(path)
                .ok_or_else(|| rejection(InspectionWriteError::UnknownPath))?;
            if matches!(info.value(), InspectedValue::Redacted) {
                return Err(rejection(InspectionWriteError::Redacted));
            }
            let seed = self.draft_seed.as_ref();
            if seed.is_some_and(|seed| {
                seed.store != store.id()
                    || seed.path != path
                    || store.revision(path) != Some(seed.revision)
            }) {
                return Err(rejection(InspectionWriteError::RevisionConflict));
            }
            let value = match input {
                Some(input) => input.clone(),
                None => {
                    let text = store
                        .public_value(draft)
                        .and_then(UiValue::as_str)
                        .unwrap_or_default();
                    parse_draft(info.kind(), text).ok_or_else(|| {
                        WriteRejection::new(
                            "invalid-draft".into(),
                            "The draft does not match the path's value type".into(),
                        )
                    })?
                }
            };
            match seed {
                Some(seed) => store.edit_inspected_path_if_revision(path, seed.revision, value),
                None => store.edit_inspected_path(path, value),
            }
            .map_err(rejection)
        })();
        self.issue_revision = self.issue_revision.wrapping_add(1);
        match result {
            Ok(_) => {
                self.issue = None;
                self.draft_seed = None;
                self.sync_draft(store, draft, || false);
            }
            Err(issue) => self.issue = Some(issue),
        }
    }

    fn project(
        &mut self,
        store: &DataStore,
        query: &str,
        excluded_prefix: &str,
    ) -> StoreProjection {
        if self.query != query {
            self.query = query.into();
            self.page = 0;
        }
        let value_revision = store.value_revision();
        let requested_page = self.page;
        if let Some(cache) = &self.list_cache
            && cache.value_revision == value_revision
            && cache.query == self.query
            && cache.requested_page == requested_page
            && cache.selected == self.selected
        {
            self.page = cache.clamped_page;
            return StoreProjection {
                rows: cache.rows.clone(),
                total: cache.total,
                has_next: cache.has_next,
            };
        }
        let needle = query.trim().to_lowercase();
        let target_start = requested_page.saturating_mul(PAGE_SIZE);
        let target_end = target_start.saturating_add(PAGE_SIZE);
        self.target_page.clear();
        self.rolling_last_page.clear();
        let mut total = 0usize;
        for (id, name, value) in store.inspect_paths(usize::MAX) {
            let public = value.is_some();
            if name.starts_with(excluded_prefix)
                || (!needle.is_empty() && !(public && contains_ignore_case(name, &needle)))
            {
                continue;
            }
            if total >= target_start && total < target_end {
                self.target_page
                    .push((id, public.then(|| SmolStr::from(name))));
            } else if self.target_page.is_empty() {
                if total.is_multiple_of(PAGE_SIZE) {
                    self.rolling_last_page.clear();
                }
                self.rolling_last_page
                    .push((id, public.then(|| SmolStr::from(name))));
            }
            total += 1;
        }
        let last = total.saturating_sub(1) / PAGE_SIZE;
        self.page = requested_page.min(last);
        let slice = if requested_page <= last {
            &self.target_page
        } else {
            &self.rolling_last_page
        };
        let rows = list(slice.iter().map(|(id, name)| {
            object([
                ("id", id.0.into()),
                (
                    "name",
                    name.as_ref()
                        .map_or(UiValue::Null, |name| name.clone().into()),
                ),
                ("redacted", name.is_none().into()),
                ("selected", (self.selected == Some(*id)).into()),
            ])
        }));
        let has_next = self.page < last;
        self.list_cache = Some(StoreListCache {
            value_revision,
            query: self.query.clone(),
            requested_page,
            selected: self.selected,
            clamped_page: self.page,
            rows: rows.clone(),
            total,
            has_next,
        });
        StoreProjection {
            rows,
            total,
            has_next,
        }
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let needle = needle_lower.as_bytes();
        if needle.is_empty() {
            return true;
        }
        return haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    haystack.to_lowercase().contains(needle_lower)
}

struct StoreProjection {
    rows: UiValue,
    total: usize,
    has_next: bool,
}

impl Session {
    pub(crate) fn select_path(&mut self, tree: &mut UiTree, store: &mut DataStore, path: PathId) {
        let prefix = self.panel.excluded_prefix.as_str();
        if self.store_view.selected != Some(path)
            && store.inspect_path(path).is_some_and(|inspection| {
                inspection
                    .name()
                    .is_none_or(|name| !name.starts_with(prefix))
            })
        {
            if self.store_view.selected.is_some() {
                self.reset_store_draft(tree, store);
            }
            self.store_view.selected = Some(path);
            self.store_view.draft_redacted = false;
            self.store_view.issue = None;
            self.store_view.issue_revision = self.store_view.issue_revision.wrapping_add(1);
            self.store_view
                .sync_draft(store, self.panel.ports.store_draft, || false);
        }
    }

    pub(crate) fn redact_store_draft(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        let redacted = self
            .store_view
            .selected
            .is_some_and(|path| store.is_diagnostic_redacted(path));
        let nonempty = store
            .public_value(self.panel.ports.store_draft)
            .and_then(UiValue::as_str)
            .is_some_and(|value| !value.is_empty());
        if redacted && (!self.store_view.draft_redacted || nonempty) {
            self.reset_store_draft(tree, store);
            self.store_view.issue = None;
            self.store_view.issue_revision = self.store_view.issue_revision.wrapping_add(1);
        } else if self.picking && nonempty {
            self.clear_store_draft_port(tree, store);
        }
        self.store_view.draft_redacted = redacted;
    }

    fn reset_store_draft(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.store_view.draft_seed = None;
        self.store_view.paused_draft = None;
        self.clear_store_draft_port(tree, store);
    }

    pub(crate) fn pause_store_draft(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        let draft = self.panel.ports.store_draft;
        if let Some(value) = store
            .public_value(draft)
            .filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
        {
            self.store_view.paused_draft = Some(PausedDraft {
                value: value.clone(),
                follows_seed: self
                    .store_view
                    .draft_seed
                    .as_ref()
                    .is_some_and(|seed| store.revision(draft) == Some(seed.draft_revision)),
            });
            self.clear_store_draft_port(tree, store);
        }
    }

    pub(crate) fn resume_store_draft(&mut self, store: &mut DataStore) {
        if let Some(paused) = self.store_view.paused_draft.take() {
            let draft = self.panel.ports.store_draft;
            let _ = store.set(draft, paused.value);
            if paused.follows_seed
                && let Some(seed) = &mut self.store_view.draft_seed
                && let Some(revision) = store.revision(draft)
            {
                seed.draft_revision = revision;
            }
        }
    }

    fn clear_store_draft_port(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        let draft = self.panel.ports.store_draft;
        let mount = &self.panel.mount;
        let editors: Vec<_> = mount
            .live_nodes()
            .filter(|&node| {
                mount
                    .write_binding(node, "value")
                    .is_some_and(|binding| binding.path() == draft)
            })
            .collect();
        tree.reset_interactive_subtrees(editors.iter().copied());
        for editor in editors {
            if matches!(tree.kind(editor), Some(NodeKind::Text(_)))
                && let Ok(mut node) = tree.node_mut(editor)
            {
                let _ = node.set_text("");
            }
        }
        // Advance the revision even if a live edit already cleared the text, so a queued
        // cancellation cannot restore the previously published draft as its baseline.
        if !store.set(draft, "".into()) {
            let _ = store.set(draft, " ".into());
            let _ = store.set(draft, "".into());
        }
    }

    pub(crate) fn apply_draft(&mut self, store: &mut DataStore, input: Option<&UiValue>) {
        self.store_view
            .write(store, self.panel.ports.store_draft, input);
    }

    pub(crate) fn project_store(&mut self, store: &mut DataStore, tree: &UiTree) -> UiValue {
        let draft = self.panel.ports.store_draft;
        self.store_view.sync_draft(store, draft, || {
            tree.pending_actions()
                .iter()
                .any(|action| matches!(action, UiAction::SetPath { path, .. } if *path == draft))
                || tree.focused_seats().any(|(_, node)| {
                    tree.is_text_editing(node)
                        && self
                            .panel
                            .mount
                            .write_binding(node, "value")
                            .is_some_and(|binding| binding.path() == draft)
                })
        });
        let query = store
            .public_value(self.panel.ports.store_query)
            .and_then(UiValue::as_str)
            .unwrap_or_default();
        let StoreProjection {
            rows,
            total,
            has_next,
        } = self
            .store_view
            .project(store, query, self.panel.excluded_prefix.as_str());
        let selected = self
            .store_view
            .selected
            .and_then(|path| store.inspect_path_with_tree(path, tree))
            .map_or(UiValue::Null, |info| {
                let invalidation = |node| {
                    self.live_invalidation(tree, node)
                        .map_or(UiValue::Null, invalidation)
                };
                path_info(store, info, |subscriber| {
                    if subscriber.tree() == tree.id() {
                        invalidation(subscriber.node())
                    } else {
                        UiValue::Null
                    }
                })
            });
        let issue = self
            .store_view
            .issue
            .as_ref()
            .map_or(UiValue::Null, |issue| {
                object([
                    ("code", issue.code().clone().into()),
                    ("message", issue.message().clone().into()),
                ])
            });
        object([
            ("rows", rows),
            ("count", count(total)),
            ("page", count(self.store_view.page + 1)),
            ("has_previous", (self.store_view.page > 0).into()),
            ("has_next", has_next.into()),
            ("selected", selected),
            (
                "reactive_edges",
                self.store_view
                    .selected
                    .and_then(|path| ReactiveEdgeDiagnostic::inspect(store, path))
                    .as_ref()
                    .map_or(UiValue::Null, ReactiveEdgeDiagnostic::model),
            ),
            ("issue", issue),
            (
                "last_invalidation",
                self.selected_subject(tree)
                    .and_then(|node| self.live_invalidation(tree, node))
                    .map_or(UiValue::Null, invalidation),
            ),
        ])
    }
}

fn path_info(
    store: &DataStore,
    info: PathInspection<'_>,
    invalidated: impl Fn(fret_data::store::BindingSubscriber<'_>) -> UiValue,
) -> UiValue {
    let (value, status, text_editable) = match info.value() {
        InspectedValue::Public(value) => (value.clone(), "public", format_draft(value).is_some()),
        InspectedValue::Redacted => (UiValue::Null, "redacted", false),
        InspectedValue::Uninitialized => (UiValue::Null, "uninitialized", true),
    };
    object([
        ("id", info.id().0.into()),
        (
            "name",
            if matches!(info.value(), InspectedValue::Redacted) {
                UiValue::Null
            } else {
                info.name().map_or(UiValue::Null, UiValue::from)
            },
        ),
        ("kind", info.kind().map_or(UiValue::Null, enum_name)),
        ("origin", enum_name(info.origin())),
        ("status", status.into()),
        ("value", value),
        ("revision", info.revision().map_or(UiValue::Null, count)),
        ("writable", info.writable().into()),
        ("text_editable", (text_editable && info.writable()).into()),
        (
            "dependencies",
            list(
                info.dependencies()
                    .iter()
                    .map(|&path| path_edge(store, path)),
            ),
        ),
        (
            "dependents",
            list(info.dependents().iter().map(|&path| path_edge(store, path))),
        ),
        (
            "subscribers",
            list(info.subscribers().iter().map(|&subscriber| {
                object([
                    ("node", node_value(Some(subscriber.node()))),
                    ("tree", enum_name(subscriber.tree())),
                    ("property", subscriber.property().into()),
                    ("last_invalidation", invalidated(subscriber)),
                ])
            })),
        ),
    ])
}

fn path_edge(store: &DataStore, path: PathId) -> UiValue {
    ReactivePath::inspect(store, path).model()
}

fn rejection(error: InspectionWriteError) -> WriteRejection {
    WriteRejection::new(error.code().into(), error.to_string().into())
}

fn invalidation(invalidation: Invalidation) -> UiValue {
    object([
        ("node", node_value(Some(invalidation.node))),
        ("flags", i64::from(invalidation.flags.bits()).into()),
        ("cause", enum_name(invalidation.cause)),
    ])
}

pub(crate) fn payload_path(payload: Option<&UiValue>) -> Option<PathId> {
    let payload = payload?;
    let id = payload
        .as_i64()
        .and_then(|id| u32::try_from(id).ok())
        .or_else(|| payload.as_str()?.parse().ok())?;
    Some(PathId(id))
}

fn parse_draft(kind: Option<ValueKind>, text: &str) -> Option<UiValue> {
    let trimmed = text.trim();
    if kind != Some(ValueKind::Str) && trimmed == "null" {
        return Some(UiValue::Null);
    }
    Some(match kind {
        Some(ValueKind::Bool) => trimmed.parse::<bool>().ok()?.into(),
        Some(ValueKind::I64) => trimmed.parse::<i64>().ok()?.into(),
        Some(ValueKind::U64) => trimmed.parse::<u64>().ok()?.into(),
        Some(ValueKind::F64) => trimmed
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())?
            .into(),
        Some(ValueKind::Vec2) => UiValue::Vec2(components(trimmed)?),
        Some(ValueKind::Vec3) => UiValue::Vec3(components(trimmed)?),
        Some(ValueKind::Vec4) => UiValue::Vec4(components(trimmed)?),
        Some(ValueKind::Color) => UiValue::Color(Color::from_hex(trimmed).or_else(|| {
            let [r, g, b, a] = components(trimmed)?;
            (0.0..=1.0)
                .contains(&a)
                .then(|| Color::from_linear(r, g, b, a))
        })?),
        Some(ValueKind::Length) => parse_length(trimmed)?.into(),
        Some(ValueKind::Texture) => UiValue::Texture(TextureId(trimmed.parse().ok()?)),
        None | Some(ValueKind::Str) => text.into(),
        Some(ValueKind::Null | ValueKind::List | ValueKind::Object) => return None,
    })
}

fn components<const N: usize>(text: &str) -> Option<[f32; N]> {
    let mut values = text
        .split(|ch: char| ch == ',' || ch.is_ascii_whitespace())
        .filter(|part| !part.is_empty());
    let mut output = [0.0; N];
    for value in &mut output {
        let parsed: f32 = values.next()?.parse().ok()?;
        if !parsed.is_finite() {
            return None;
        }
        *value = parsed;
    }
    values.next().is_none().then_some(output)
}

fn format_draft(value: &UiValue) -> Option<String> {
    Some(match value {
        UiValue::Null => "null".into(),
        UiValue::Bool(value) => value.to_string(),
        UiValue::I64(value) => value.to_string(),
        UiValue::U64(value) => value.to_string(),
        UiValue::F64(value) => value.to_string(),
        UiValue::Str(value) => value.to_string(),
        UiValue::Vec2(values) => format_components(*values),
        UiValue::Vec3(values) => format_components(*values),
        UiValue::Vec4(values) => format_components(*values),
        UiValue::Color(value) => format_components(value.to_array()),
        UiValue::Length(value) => format_length(*value)?,
        UiValue::Texture(value) => value.0.to_string(),
        UiValue::List(_) | UiValue::Object(_) => return None,
    })
}

fn format_components<const N: usize>(values: [f32; N]) -> String {
    values.map(|value| value.to_string()).join(", ")
}

type LengthUnit = (&'static str, fn(f32) -> Length);

const LENGTH_UNITS: [LengthUnit; 8] = [
    ("px", Length::Px),
    ("dp", Length::Px),
    ("%", Length::Percent),
    ("vw", Length::Vw),
    ("vh", Length::Vh),
    ("vmin", Length::Vmin),
    ("vmax", Length::Vmax),
    ("rem", Length::Rem),
];

fn parse_length(value: &str) -> Option<Length> {
    match value {
        "auto" => Some(Length::Auto),
        "min-content" => Some(Length::MinContent),
        "max-content" => Some(Length::MaxContent),
        _ => LENGTH_UNITS.into_iter().find_map(|(name, unit)| {
            let number: f32 = value.strip_suffix(name)?.parse().ok()?;
            number.is_finite().then(|| unit(number))
        }),
    }
}

fn format_length(value: Length) -> Option<String> {
    Some(match value {
        Length::Auto => "auto".into(),
        Length::MinContent => "min-content".into(),
        Length::MaxContent => "max-content".into(),
        Length::Px(value) => format!("{value}px"),
        Length::Percent(value) => format!("{value}%"),
        Length::Vw(value) => format!("{value}vw"),
        Length::Vh(value) => format!("{value}vh"),
        Length::Vmin(value) => format!("{value}vmin"),
        Length::Vmax(value) => format!("{value}vmax"),
        Length::Rem(value) => format!("{value}rem"),
        Length::SafeInset(..) | Length::Calc(_) => return None,
    })
}

pub(crate) fn node_value(node: Option<NodeId>) -> UiValue {
    node.map_or(UiValue::Null, |node| node_label(node).into())
}

pub(crate) fn enum_name(value: impl std::fmt::Debug) -> UiValue {
    format!("{value:?}").into()
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use crate::{StageTiming, TimingStage};
    use fret_core::paint::PaintExtractionStats;
    use std::num::NonZeroUsize;
    use std::time::Duration;

    #[test]
    fn perf_view_keeps_missing_stages_empty_in_the_latest_frame() {
        let mut history = PerfHistory::new(NonZeroUsize::MIN.saturating_add(1));
        let timing = |ms| StageTiming {
            cpu: Some(Duration::from_millis(ms)),
            gpu: None,
        };
        history.record_stages(
            0,
            &[
                (TimingStage::Bindings, timing(1)),
                (TimingStage::Layout, timing(2)),
                (TimingStage::Paint, timing(3)),
                (TimingStage::Upload, timing(4)),
            ],
        );
        history.record_stages(
            1,
            &[
                (TimingStage::Bindings, timing(10)),
                (TimingStage::Layout, timing(20)),
                (TimingStage::Paint, timing(30)),
            ],
        );
        let model = perf(&history, None, None);
        let series: std::collections::BTreeMap<_, _> = model.as_object().unwrap()["series"]
            .as_list()
            .unwrap()
            .iter()
            .map(|series| {
                let series = series.as_object().unwrap();
                (series["id"].as_str().unwrap(), &series["latest_ms"])
            })
            .collect();
        assert_eq!(series["Bindings-Cpu"].as_f64(), Some(10.0));
        assert_eq!(series["Layout-Cpu"].as_f64(), Some(20.0));
        assert_eq!(series["Paint-Cpu"].as_f64(), Some(30.0));
        assert_eq!(series["Upload-Cpu"], &UiValue::Null);
    }

    #[test]
    fn unsampled_fast_paths_are_distinct_from_measured_zero_hits() {
        let mut history = PerfHistory::new(NonZeroUsize::MIN);
        let paths = |history: &PerfHistory| {
            perf(history, None, None).as_object().unwrap()["fast_paths"].clone()
        };
        let view = paths(&history);
        assert!(
            view.as_object()
                .unwrap()
                .values()
                .all(|value| *value == UiValue::Null)
        );

        history
            .attribution_mut()
            .record_paint(PaintExtractionStats::default());
        let view = paths(&history);
        let view = view.as_object().unwrap();
        assert_eq!(view["subtree_hits"], count(0));
        assert_eq!(view["renderer_prepare_hits"], UiValue::Null);

        history
            .attribution_mut()
            .record_renderer_prepare(Err(RendererPrepareFallback::FirstFrame));
        let view = paths(&history);
        let view = view.as_object().unwrap();
        assert_eq!(view["renderer_prepare_hits"], count(0));
        assert_ne!(view["renderer_prepare_fallbacks"], UiValue::Null);
    }

    #[test]
    fn parse_draft_and_length_reject_non_finite_and_invalid_alpha_and_accept_dp() {
        for bad in ["NaN", "nan", "inf", "-inf", "infinity", "-infinity"] {
            assert_eq!(parse_draft(Some(ValueKind::F64), bad), None);
            assert_eq!(
                parse_draft(Some(ValueKind::Vec2), &format!("{bad}, 1.0")),
                None
            );
            assert_eq!(
                parse_draft(Some(ValueKind::Vec3), &format!("0.0, {bad}, 1.0")),
                None
            );
            assert_eq!(
                parse_draft(Some(ValueKind::Vec4), &format!("0.0, 0.0, 0.0, {bad}")),
                None
            );
            assert_eq!(
                parse_draft(Some(ValueKind::Color), &format!("1.0, 0.5, 0.25, {bad}")),
                None
            );
            assert_eq!(parse_length(&format!("{bad}px")), None);
            assert_eq!(parse_length(&format!("{bad}dp")), None);
            assert_eq!(parse_length(&format!("{bad}rem")), None);
        }
        assert_eq!(
            parse_draft(Some(ValueKind::Color), "1.0, 0.5, 0.25, -0.1"),
            None
        );
        assert_eq!(
            parse_draft(Some(ValueKind::Color), "1.0, 0.5, 0.25, 1.01"),
            None
        );
        assert_eq!(
            parse_draft(Some(ValueKind::Color), "1.0, 0.5, 0.25, 0.5"),
            Some(UiValue::Color(Color::from_linear(1.0, 0.5, 0.25, 0.5)))
        );
        assert_eq!(parse_length("16dp"), Some(Length::Px(16.0)));
        assert_eq!(
            parse_draft(Some(ValueKind::Length), "24.5dp"),
            Some(Length::Px(24.5).into())
        );
        assert_eq!(
            parse_draft(Some(ValueKind::F64), "3.25"),
            Some(UiValue::F64(3.25))
        );
    }

    #[test]
    fn store_view_write_accepts_valid_text_draft_without_seed_and_paginates_in_one_pass() {
        let mut store = DataStore::new();
        let target = store.path("app.count");
        let draft = store.path("panel.draft");
        assert!(store.set(target, UiValue::I64(1)));
        assert!(store.set(draft, UiValue::from("42")));

        let mut view = StoreView {
            selected: Some(target),
            ..Default::default()
        };
        assert!(view.draft_seed.is_none());
        view.write(&mut store, draft, None);
        assert!(view.issue.is_none());
        assert_eq!(store.get(target), Some(&UiValue::I64(42)));

        // Populate > 2 pages and verify single-pass pagination + out-of-range page clamping.
        for i in 0..300 {
            let path = store.path(&format!("item.{i:03}"));
            let _ = store.set(path, UiValue::I64(i));
        }
        let first_page = view.project(&store, "ITEM.", "panel.");
        assert_eq!(first_page.total, 300);
        assert_eq!(view.page, 0);
        assert!(first_page.has_next);
        assert_eq!(first_page.rows.as_list().unwrap().len(), PAGE_SIZE);

        view.page = 10;
        let clamped = view.project(&store, "ITEM.", "panel.");
        assert_eq!(clamped.total, 300);
        assert_eq!(view.page, 2);
        assert!(!clamped.has_next);
        assert_eq!(clamped.rows.as_list().unwrap().len(), 300 - 256);

        // Cache hit on same revision/query/page returns identical result.
        let cached = view.project(&store, "ITEM.", "panel.");
        assert_eq!(cached.total, 300);
        assert_eq!(cached.rows, clamped.rows);
    }
}
