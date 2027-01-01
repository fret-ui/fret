use std::time::Duration;

use fret_core::{ChangeReason, ChangeSource, EditMode, EditPhase, SeatId};

pub(super) enum ExpectedWrite {
    Base(UiValue),
    AtomicBase,
    Native,
}

pub(super) fn accept_write(
    ui: &mut FretTester,
    source: NodeId,
    path: fret_core::PathId,
    expected: impl Into<UiValue>,
    writer: ExpectedWrite,
    (source_kind, reason): (ChangeSource, ChangeReason),
) {
    let output = ui.take_output();
    let Some(action @ UiAction::SetPath { tx, .. }) = output.actions().last() else {
        panic!("expected a terminal write, got {:?}", output.actions());
    };
    let value = expected.into();
    let make_write = |phase, value| UiAction::SetPath {
        source,
        path,
        mode: EditMode::Absolute(value),
        phase,
        source_kind,
        reason,
        seat: SeatId::PRIMARY,
        surface: ui.tree.surface_origin(ui.root()),
        tx: *tx,
        channel: None,
    };
    let expects_receipt = !matches!(writer, ExpectedWrite::Native);
    let commit = make_write(EditPhase::Commit, value.clone());
    let expected = match writer {
        ExpectedWrite::Base(baseline) => vec![make_write(EditPhase::Begin, baseline), commit],
        ExpectedWrite::AtomicBase | ExpectedWrite::Native => vec![commit],
    };
    assert_eq!(output.actions(), expected);
    assert!(ui.store.set(path, value.clone()));
    let revision = ui.store.revision(path).unwrap();
    let acknowledged = ui.acknowledge_base_write(
        action,
        fret_base::WriteOutcome::Accepted {
            canonical: value,
            revision,
        },
    );
    assert_eq!(acknowledged, expects_receipt);
    ui.pump(Duration::ZERO).unwrap();
}

#[track_caller]
pub(super) fn controller_part(ui: &FretTester, root: NodeId, part: &'static str) -> NodeId {
    let control = ui.base.control(root).expect("mounted controller");
    ui.base
        .state(control)
        .and_then(|state| state.part(fret_base::PartId(part)))
        .unwrap_or_else(|| panic!("controller {root:?} has no {part} part"))
}

pub(super) fn mount_studio_component(body: &str, store: DataStore) -> FretTester {
    let mut pack = RegistryFixture::read("studio");
    pack.replace(
        "component.fret",
        format!(
            r#"
            @fret(1)

            import "@fret_ui/studio"
            import {{ Icons }} from "@fret_ui/icons"
            action camera_reset() = "camera.reset"
            action camera_snap(String) = "camera.snap"
            action asset_folder(RowKey) = "asset.folder"
            action open_menu() = "menu.open"
            action close_menu() = "menu.close"
            action menu_choose(RowKey) = "menu.choose"
            action studio_command(RowKey) = "studio.command"
            action scene_rename(key: RowKey, label: String) = "scene.rename"
            action position_reset(String) = "position.reset"
            action position_keyframe(String) = "position.keyframe"
            action position_copy(String) = "position.copy"
            extern readonly command_id: RowKey
            extern readonly command_label: String
            extern readonly path: List<BreadcrumbItem>
            extern readonly log: List<LogEntry> = "gallery.log"
            extern log_query: String = "log.query"
            extern readonly entry: LogEntry?
            extern checked: Bool
            extern snap_enabled: Bool
            extern split_ratio: Number
            extern inspector_expanded: Bool = "inspector.expanded"
            extern outliner_selection: List<RowKey> = "gallery.outliner_selection"
            extern picker_open: Bool
            extern asset_query: String
            extern results_empty: Bool = "results_empty"
            extern context_open: Bool = "menu_open"
            extern position: Vec3
            extern position_x: Number? = "explicit_x"

            export component Fixture() {{
                col &component_fixture(key: "component_fixture", w: 560px, h: 280px) {{
                    {body}
                }}
            }}
            "#,
        ),
    );
    let mut tester = mount_tracked(
        pack.load("component.fret"),
        "Fixture",
        (560.0, 280.0),
        &tags(),
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    tester
}
