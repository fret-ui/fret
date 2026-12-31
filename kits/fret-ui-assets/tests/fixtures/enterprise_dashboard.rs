//! Shared deterministic task data for the CPU and GPU dashboard runs.

use std::{ops::Range, sync::Arc};

use fret_base::Toast;
use fret_core::{CommandDescriptor, layout::Direction, semantics::SemanticsRole};
use fret_data::{
    DataStore, UiValue, ValueKey,
    patch::{
        CompiledModule, EnvironmentScope, MountOptions, VirtualAdapterError, VirtualAdapters,
        VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle, VirtualRevision,
        VirtualWindowItem, VirtualWindowSnapshot,
    },
};
use fret_test::{Finder, FretTester};

use crate::craft_harness::{
    APP_FONTS, compile_scene, keyed, pin_fonts, record, set_fixture_locale, surface_environment,
};

pub const SIZE: [u32; 2] = [1440, 900];
pub const TASKS: usize = 10_000;
pub const ROW_HEIGHT: f32 = 36.0;
pub const ADAPTER: &str = "enterprise.tasks";
pub const VISIBLE: usize = 12;
pub const OPEN_COMMANDS: &str = "enterprise.open_commands";
pub const COMMANDS_OPEN: &str = "enterprise.commands.open";
const OVERSCAN: usize = 4;

#[derive(Debug)]
struct TaskKeys(VirtualRevision);

impl VirtualKeyOracle for TaskKeys {
    fn revision(&self) -> VirtualRevision {
        self.0
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok((index < TASKS).then(|| ValueKey::U64(index as u64 + 1)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        let ValueKey::U64(id) = *key else {
            return Ok(None);
        };
        Ok(id
            .checked_sub(1)
            .filter(|&index| index < TASKS as u64)
            .map(|index| index as usize))
    }
}

pub fn compile(theme: u8) -> Arc<CompiledModule> {
    let source = include_str!("../gpu_goldens/enterprise_dashboard.fret").replace(
        "state palette: Int = 0",
        &format!("state palette: Int = {theme}"),
    );
    compile_scene(&source, "enterprise dashboard")
}

pub fn rows() -> Vec<UiValue> {
    const TITLES: [&str; 12] = [
        "Review Q4 account renewals",
        "Publish the reliability scorecard",
        "Reconcile partner invoices",
        "Investigate onboarding drop-off",
        "Complete the accessibility audit",
        "Approve the usage forecast",
        "Refresh the incident playbook",
        "Validate billing exports",
        "Review workspace permissions",
        "Triage customer escalations",
        "Verify data retention settings",
        "Schedule the rollout review",
    ];
    const OWNERS: [&str; 6] = [
        "Maya Chen",
        "Jordan Lee",
        "Avery Patel",
        "Alex Römer",
        "Sam Rivera",
        "Nina Laurent",
    ];
    const STATUSES: [&str; 5] = [
        "In review",
        "Complete",
        "Blocked",
        "In progress",
        "Complete",
    ];
    (0..TASKS)
        .map(|index| {
            let key = index as u64 + 1;
            let labels = [
                format!("OPS-{key:05}"),
                TITLES[index % TITLES.len()].into(),
                STATUSES[index % STATUSES.len()].into(),
                OWNERS[index % OWNERS.len()].into(),
                if index % 5 == 2 { "High" } else { "Normal" }.into(),
                format!("{:.1} h", 1.5 + (index % 29) as f32 * 0.5),
            ];
            let cells = labels
                .into_iter()
                .enumerate()
                .map(|(column, label)| {
                    record([("id", (column as u64 + 1).into()), ("label", label.into())])
                })
                .collect::<Vec<_>>();
            record([("id", key.into()), ("cells", UiValue::List(cells.into()))])
        })
        .collect()
}

pub fn mount(
    module: Arc<CompiledModule>,
    size: [u32; 2],
    direction: Direction,
    high_contrast: bool,
    rows: &[UiValue],
) -> FretTester {
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, direction);
    let command_open = store.path(COMMANDS_OPEN);
    assert!(store.set(command_open, false.into()));
    let mut adapters = VirtualAdapters::default();
    let visible = if size[0] < 800 { 9 } else { VISIBLE };
    adapters
        .insert(ADAPTER, snapshot(rows, 1, 0..visible))
        .unwrap();
    let size = size.map(|value| value as f32);
    let environment = surface_environment(size).with(|env| {
        env.reduced_motion = Some(true);
        env.high_contrast = high_contrast;
    });
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions::default().with(|options| {
            options.environment = EnvironmentScope::Initial(environment);
            options.virtual_adapters = Some(adapters);
        }),
    )
    .unwrap();
    let command = ui.store.action_interner_mut().intern(OPEN_COMMANDS);
    ui.tree
        .commands_mut()
        .register(CommandDescriptor::new(command, "Open workspace commands"));
    ui.set_environment(environment);
    ui.set_screen_overlay(true);
    pin_fonts(&mut ui, APP_FONTS);
    ui.pump_until_settled().unwrap();
    ui
}

pub fn open_editor(ui: &mut FretTester) {
    ui.click(
        &Finder::Label("Edit task").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    let viewport = ui.base.control(keyed(ui, "toast_viewport")).unwrap();
    ui.base
        .push_toast(
            &mut ui.tree,
            viewport,
            Toast::new("Changes synced. Your workbench is up to date."),
        )
        .unwrap();
    ui.click(
        &Finder::Role(SemanticsRole::ComboBox).and(Finder::Label("Assignee")),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
}

pub fn snapshot(rows: &[UiValue], revision: u64, visible: Range<usize>) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    let start = visible.start.saturating_sub(OVERSCAN);
    let end = (visible.end + OVERSCAN).min(rows.len());
    let items = (start..end).map(|row| VirtualWindowItem {
        row,
        column: None,
        value: rows[row].clone(),
        fields: vec![],
    });
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(TaskKeys(revision)),
        VirtualAxisWindow {
            count: rows.len(),
            visible,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(ROW_HEIGHT),
        },
        None,
        items,
    )
    .unwrap()
}
