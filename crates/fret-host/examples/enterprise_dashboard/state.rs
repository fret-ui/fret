use fret_core::{UiTree, UiValue};
use fret_data::{
    DataStore, ValueKey,
    patch::{
        VirtualAdapterError, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle,
        VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
    },
};
use std::{ops::Range, sync::Arc};

pub const ADAPTER: &str = "tasks.rows";
// Keep the initial estimate and the window budget in sync with WorkList.
const ROW_HEIGHT: f32 = 48.0;
const CAPACITY: usize = 128;
const OVERSCAN: usize = 4;
const OWNERS: [(&str, &str); 6] = [
    ("Maya Chen", "MC"),
    ("Jordan Lee", "JL"),
    ("Avery Patel", "AP"),
    ("Sam Rivera", "SR"),
    ("Nora Kim", "NK"),
    ("Leo Davis", "LD"),
];
const TEAMS: [&str; 3] = ["Platform", "Product", "Design"];
const PRIORITIES: [&str; 3] = ["High", "Medium", "Low"];
const STATUSES: [&str; 3] = ["In Progress", "Blocked", "Done"];
const TITLES: [&str; 20] = [
    "Refine onboarding checklist",
    "Audit workspace permissions",
    "Publish the design token library",
    "Add usage alerts to billing",
    "Review the release checklist",
    "Update the incident playbook",
    "Test keyboard navigation",
    "Simplify the invite flow",
    "Migrate search indexes",
    "Polish the empty states",
    "Localize account settings",
    "Refresh the product tour",
    "Validate recurring invoices",
    "Review retention cohorts",
    "Document the export API",
    "Trim dashboard load time",
    "Update mobile navigation",
    "Check email delivery rates",
    "Reconcile partner accounts",
    "Verify the backup schedule",
];

pub fn put(store: &mut DataStore, name: &str, value: impl Into<UiValue>) {
    let path = store.path(name);
    let _ = store.set(path, value.into());
}

pub fn get<'a>(store: &'a DataStore, name: &str) -> &'a UiValue {
    store
        .find_path(name)
        .and_then(|path| store.get(path))
        .unwrap_or(&UiValue::Null)
}

fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(Arc::new(
        fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
    ))
}

fn list(values: impl Iterator<Item = UiValue>) -> UiValue {
    UiValue::List(values.collect())
}

#[derive(PartialEq)]
pub struct Settings {
    name: String,
    notifications: bool,
    channel: u64,
}

impl Settings {
    pub fn new() -> Self {
        Self {
            name: "Orbit Labs".into(),
            notifications: true,
            channel: 1,
        }
    }

    pub fn draft(store: &DataStore) -> Self {
        Self {
            name: get(store, "settings.name")
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            notifications: get(store, "settings.notifications")
                .as_bool()
                .unwrap_or(false),
            channel: match get(store, "settings.channel") {
                UiValue::U64(id) => *id,
                _ => 1,
            },
        }
    }

    pub fn publish(&self, store: &mut DataStore) {
        put(store, "settings.workspace", self.name.as_str());
        put(store, "settings.name", self.name.as_str());
        put(store, "settings.notifications", self.notifications);
        put(store, "settings.channel", self.channel);
        put(store, "settings.dirty", false);
    }
}

pub const COMMANDS: [&str; 8] = [
    "Tasks",
    "Analytics",
    "Settings",
    "Dark theme",
    "Light theme",
    "High contrast",
    "Toggle LTR / RTL",
    "Edit selected task",
];
pub fn search_commands(store: &mut DataStore) {
    let query = get(store, "commands.query")
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let results = list(
        COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, label)| label.to_lowercase().contains(&query))
            .map(|(index, &label)| {
                record([
                    ("id", (index as u64 + 1).into()),
                    ("label", label.into()),
                    (
                        "disabled",
                        (index == 7 && get(store, "tasks.selected") == &UiValue::Null).into(),
                    ),
                    ("shortcut", UiValue::Null),
                    ("detail", UiValue::Null),
                    ("disabled_reason", UiValue::Null),
                ])
            }),
    );
    put(store, "commands.matches", results);
}

struct Task {
    id: u64,
    code: String,
    title: String,
    owner: usize,
    team: usize,
    priority: usize,
    status: usize,
    due: String,
}

impl Task {
    fn new(i: usize) -> Self {
        let id = i as u64 + 1;
        Self {
            id,
            code: format!("ORB-{}", 1200 + i),
            title: if i < TITLES.len() {
                TITLES[i].into()
            } else {
                format!(
                    "{} · Sprint {}",
                    TITLES[i % TITLES.len()],
                    24 + i / TITLES.len()
                )
            },
            owner: (i * 5 + i / 7) % OWNERS.len(),
            team: (i + i / 5) % TEAMS.len(),
            priority: (i * 2 + i / 4) % PRIORITIES.len(),
            status: [0, 1, 2, 0, 2, 0, 2, 1, 0, 2, 2, 0, 2, 2, 0, 2, 0][i % 17],
            due: format!("Dec {}", 8 + (i / 2) % 22),
        }
    }

    fn row(&self) -> UiValue {
        let (owner, initials) = OWNERS[self.owner];
        record([
            ("id", self.id.into()),
            ("code", self.code.as_str().into()),
            ("title", self.title.as_str().into()),
            ("owner", owner.into()),
            ("initials", initials.into()),
            ("status", STATUSES[self.status].into()),
            ("priority", PRIORITIES[self.priority].into()),
            ("team", TEAMS[self.team].into()),
            ("due", self.due.as_str().into()),
        ])
    }
}

// The ordered index is shared across scroll revisions. Only the viewport and
// its overscan need row objects, even after a jump to the end of the list.
#[derive(Debug)]
struct TaskKeys {
    revision: VirtualRevision,
    ids: Arc<[u64]>,
}

impl VirtualKeyOracle for TaskKeys {
    fn revision(&self) -> VirtualRevision {
        self.revision
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        debug_assert_eq!((revision, axis), (self.revision, VirtualAxis::Row));
        Ok(self.ids.get(index).copied().map(ValueKey::U64))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        debug_assert_eq!((revision, axis), (self.revision, VirtualAxis::Row));
        Ok(match key {
            ValueKey::U64(id) => self.ids.binary_search(id).ok(),
            _ => None,
        })
    }
}

pub struct Tasks {
    rows: Vec<Task>,
    pub ids: Arc<[u64]>,
    selected: Option<u64>,
    visible: Range<usize>,
    revision: u64,
    changed: bool,
}

impl Tasks {
    pub fn new(store: &mut DataStore) -> Self {
        let rows: Vec<_> = (0..1000).map(Task::new).collect();
        let metrics = list(
            ["Total tasks", "In progress", "Blocked", "Done"]
                .into_iter()
                .enumerate()
                .map(|(i, label)| {
                    let count = rows
                        .iter()
                        .filter(|task| i == 0 || task.status + 1 == i)
                        .count();
                    let history = [
                        [7, 12, 9, 15, 13, 21, 17, 26, 22, 30],
                        [11, 20, 14, 8, 18, 24, 17, 12, 21, 25],
                        [21, 26, 18, 24, 14, 17, 10, 14, 7, 9],
                        [6, 9, 14, 11, 19, 15, 22, 25, 23, 30],
                    ];
                    let samples = list(history[i].iter().enumerate().map(|(j, &height)| {
                        record([
                            ("id", (j as u64 + 1).into()),
                            ("height", UiValue::I64(height)),
                        ])
                    }));
                    record([
                        ("id", (i as u64 + 1).into()),
                        ("label", label.into()),
                        ("total", formatted_count(count).into()),
                        ("samples", samples),
                    ])
                }),
        );
        put(store, "tasks.metrics", metrics);
        put(store, "edit.open", false);
        let mut tasks = Self {
            rows,
            ids: Arc::default(),
            selected: None,
            visible: 0..0,
            revision: 0,
            changed: true,
        };
        tasks.reset(store, 1);
        tasks.filter(store);
        tasks.edit_fields(store);
        tasks
    }

    pub fn reset(&self, store: &mut DataStore, team: u64) {
        put(store, "tasks.team", team);
        put(store, "tasks.priority", 1u64);
        put(store, "tasks.status", 1u64);
        put(store, "tasks.search", "");
    }

    pub fn filter(&mut self, store: &mut DataStore) {
        // Option 1 is the unfiltered view. Resolve each port once per query.
        let [team, status, priority] =
            ["tasks.team", "tasks.status", "tasks.priority"].map(|key| match get(store, key) {
                UiValue::U64(id) => id.checked_sub(2).map(|index| index as usize),
                _ => None,
            });
        let query = get(store, "tasks.search")
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        self.ids = self
            .rows
            .iter()
            .filter(|t| {
                team.is_none_or(|i| i == t.team)
                    && status.is_none_or(|i| i == t.status)
                    && priority.is_none_or(|i| i == t.priority)
                    && (query.is_empty()
                        || [&t.code[..], &t.title, OWNERS[t.owner].0]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&query)))
            })
            .map(|t| t.id)
            .collect();
        self.changed = true;
        put(store, "tasks.count", formatted_count(self.ids.len()));
        let selected = self
            .selected
            .filter(|id| self.ids.binary_search(id).is_ok())
            .or_else(|| self.ids.first().copied());
        self.select(store, selected);
    }

    pub fn select(&mut self, store: &mut DataStore, id: Option<u64>) {
        self.selected = id;
        put(
            store,
            "tasks.selected",
            id.map_or(UiValue::Null, UiValue::U64),
        );
    }

    fn edit_fields(&self, store: &mut DataStore) {
        let Some(id) = self.selected else { return };
        let row = &self.rows[id as usize - 1];
        put(
            store,
            "tasks.current",
            format!("{}  /  {}", row.code, TEAMS[row.team]),
        );
        put(store, "edit.title", row.title.as_str());
        put(store, "edit.assignee", row.owner as u64 + 1);
    }

    pub fn edit(&self, store: &mut DataStore) {
        if self.selected.is_some() {
            self.edit_fields(store);
            put(store, "edit.open", true);
        }
    }

    pub fn save(&mut self, store: &mut DataStore) {
        let Some(id) = self.selected else { return };
        let row = &mut self.rows[id as usize - 1];
        if let UiValue::U64(id) = get(store, "edit.assignee") {
            row.owner = *id as usize - 1;
        }
        if let Some(title) = get(store, "edit.title")
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row.title = title.into();
        }
        put(store, "edit.open", false);
        self.filter(store);
    }

    pub fn window(
        &mut self,
        tree: &UiTree,
        viewport: Option<fret_core::NodeId>,
    ) -> Result<Option<VirtualWindowSnapshot>, VirtualAdapterError> {
        let (offset, height, row_height) = viewport
            .and_then(|v| {
                let rect = tree.scroll_viewport_rect(v)?;
                // Rem-based row geometry follows the actual text scale.
                let extent = tree
                    .children(v)
                    .first()
                    .and_then(|&row| tree.bounds(row))
                    .map(|bounds| bounds.height)
                    .filter(|height| *height > 0.)
                    .unwrap_or(ROW_HEIGHT);
                Some((tree.scroll_offset(v)[1], rect.height, extent))
            })
            .unwrap_or((0., super::SIZE[1] as f32, ROW_HEIGHT));
        let len = self.ids.len();
        let start = ((offset / row_height).floor() as usize).min(len);
        let end = (((offset + height) / row_height).ceil() as usize)
            .clamp(start, len.min(start + CAPACITY - 2 * OVERSCAN));
        let visible = start..end;
        if !self.changed && self.visible == visible {
            return Ok(None);
        }
        self.revision += 1;
        let revision = VirtualRevision {
            generation: 1,
            revision: self.revision,
        };
        let items = (start.saturating_sub(OVERSCAN)..(end + OVERSCAN).min(len)).map(|row| {
            VirtualWindowItem {
                row,
                column: None,
                value: self.rows[self.ids[row] as usize - 1].row(),
                fields: vec![],
            }
        });
        let snapshot = VirtualWindowSnapshot::new(
            revision,
            Arc::new(TaskKeys {
                revision,
                ids: self.ids.clone(),
            }),
            VirtualAxisWindow {
                count: len,
                visible: visible.clone(),
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Fixed(row_height),
            },
            None,
            items,
        )?;
        self.visible = visible;
        self.changed = false;
        Ok(Some(snapshot))
    }
}

fn formatted_count(n: usize) -> String {
    if n >= 1000 {
        format!("{},{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}
