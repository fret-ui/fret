use std::{collections::BTreeMap, fs, path::Path};

use fret_base::{RowKey, TreeRow};
use fret_data::{DataStore, UiValue, asset::AssetUri, blueprint::parse_story_id};

use super::{Result, package, record, set_list, set_str, text};

const SCENE: u64 = 1;
pub(super) const CAMERA: u64 = 2;
pub(super) const KEY_LIGHT: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoryFixture {
    AppWorkspace,
    AppCraft,
    AppCollections,
    StudioWorkspace,
}

impl StoryFixture {
    fn named(name: &str) -> Result<Self> {
        match name {
            "app.workspace" => Ok(Self::AppWorkspace),
            "app.craft" => Ok(Self::AppCraft),
            "app.collections" => Ok(Self::AppCollections),
            "studio.workspace" => Ok(Self::StudioWorkspace),
            _ => Err(format!("unknown story fixture {name:?}").into()),
        }
    }

    pub(super) fn seed(self, store: &mut DataStore) {
        if self == Self::AppWorkspace {
            seed_quality_options(store);
        }
        if self == Self::AppCraft {
            seed_disclosure(
                store,
                [
                    ("Overview", "Review workspace settings."),
                    ("Output", "Review export options."),
                ],
                [
                    (3, "Preview", "Export the approved preview."),
                    (4, "Metadata", "Include the current project metadata."),
                ],
            );
        }
        if self == Self::StudioWorkspace {
            set_list(
                store,
                "gallery.dock_tabs",
                [(1u64, "Scene"), (2, "Timeline")].map(|(id, label)| {
                    record([
                        ("id", id.into()),
                        ("label", text(label)),
                        ("dirty", false.into()),
                        ("closable", false.into()),
                        ("close_label", UiValue::Null),
                        ("disabled", false.into()),
                        ("reorder_target", UiValue::Null),
                    ])
                }),
            );
            set_list(
                store,
                "gallery.tools",
                [(1u64, "Select", "Q"), (2, "Move", "W"), (3, "Rotate", "E")].map(
                    |(id, label, shortcut)| {
                        record([
                            ("id", id.into()),
                            ("label", text(label)),
                            ("icon", UiValue::Null),
                            ("shortcut", text(shortcut)),
                            ("checked", UiValue::Null),
                            ("disabled", false.into()),
                        ])
                    },
                ),
            );
            let tool = store.path("gallery.active_tool");
            assert!(store.set(tool, 3u64.into()));
            store.path("studio.gallery.tint");
            set_str(store, "gallery.log_count", "003");
            set_list(store, "gallery.outliner_selection", [CAMERA.into()]);
            set_list(store, "gallery.log", Self::log_rows());
        }
    }

    pub(super) fn outliner_label(key: u64) -> Option<&'static str> {
        match key {
            SCENE => Some("Scene root"),
            CAMERA => Some("Camera Rig"),
            KEY_LIGHT => Some("Key light"),
            4 => Some("Stage"),
            _ => None,
        }
    }

    pub(super) fn outliner_rows() -> [TreeRow<RowKey>; 4] {
        [
            (SCENE, "Scene root", None),
            (CAMERA, "Camera Rig", Some(SCENE)),
            (KEY_LIGHT, "Key light", Some(SCENE)),
            (4, "Stage", Some(SCENE)),
        ]
        .map(|(key, label, parent)| {
            TreeRow::new_typed(RowKey::Uint(key), label)
                .with_expanded(key == SCENE)
                .with_parent(parent.map(RowKey::Uint))
        })
    }

    pub(super) fn log_rows() -> [UiValue; 3] {
        [
            (1u64, "09:41:02", 0u64, "Scene loaded"),
            (2u64, "09:41:03", 1u64, "Texture pack offline"),
            (3u64, "09:41:04", 0u64, "Using local preview"),
        ]
        .map(|(id, time, level, message)| {
            record([
                ("id", id.into()),
                ("time", text(time)),
                ("level", level.into()),
                ("level_label", UiValue::Null),
                ("message", text(message)),
                ("repeats", 1i64.into()),
                ("detail", text("")),
            ])
        })
    }
}

pub(super) fn seed_quality_options(store: &mut DataStore) {
    set_list(
        store,
        "gallery.quality_options",
        [
            (1u64, "Draft", false),
            (2, "Balanced", false),
            (3, "High", false),
            (4, "Ultra", true),
        ]
        .map(|(id, label, disabled)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("disabled", disabled.into()),
            ])
        }),
    );
}

pub(super) fn seed_disclosure(
    store: &mut DataStore,
    tabs: [(&str, &str); 2],
    accordion: [(u64, &str, &str); 2],
) {
    set_list(
        store,
        "gallery.tabs",
        [1u64, 2]
            .into_iter()
            .zip(tabs)
            .map(|(id, (label, content))| {
                record([
                    ("id", id.into()),
                    ("label", text(label)),
                    ("content", text(content)),
                    ("disabled", false.into()),
                    ("closable", false.into()),
                    ("dirty", false.into()),
                ])
            }),
    );
    set_list(
        store,
        "gallery.accordion",
        accordion.map(|(id, label, content)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("content", text(content)),
                ("disabled", false.into()),
            ])
        }),
    );
}

#[derive(Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct StoryHeader {
    pub id: String,
    pub title: String,
    pub symbols: Vec<String>,
    pub viewport: [u32; 2],
    pub fixture: Option<StoryFixture>,
}

/// How the Gallery stage hosts a mounted story.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoryHost {
    /// Document-flow stories size to their natural content height and rely on
    /// the Gallery stage's outer vertical `scroll_view`.
    Document,
    /// Viewport-owning stories manage their own bounded layout or primary
    /// vertical scroll area and must not be nested inside an outer Gallery
    /// `scroll_view` where double-scrolling or `overscroll: .contain` can trap
    /// wheel input.
    Viewport,
}

#[derive(Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct Story {
    pub uri: AssetUri,
    pub header: StoryHeader,
}

impl Story {
    pub(super) fn host(&self) -> StoryHost {
        if self.header.fixture == Some(StoryFixture::StudioWorkspace)
            || matches!(
                self.header.id.as_str(),
                // Stories whose root is a full-viewport vertical `scroll_view`:
                "app.craft"
                    | "app.surfaces"
                    | "game.combat-and-rpg"
                    | "game.hud-kit-suite"
                    | "studio.canvas_workspace"
                    // Viewport-filling (`h: 1fr` / `h: 100%` / `size: .fill`), fullscreen HUD/overlay,
                    // or internal-scroll workbench shells:
                    | "app.adaptive-shell"
                    | "app.app-shell"
                    | "app.export-preview"
                    | "app.list-detail"
                    | "app.preferences-workbench"
                    | "game.compound-combat-hud"
                    | "game.compound-tactical-overlays"
                    | "game.encounter-hud"
                    | "game.overlays-and-dialogue"
                    | "game.transition-curtain"
                    | "studio.code-editor"
                    | "studio.compound-material-workbench"
                    | "studio.compound-scene-workbench"
            )
        {
            StoryHost::Viewport
        } else {
            StoryHost::Document
        }
    }

    pub(super) fn seed(&self, store: &mut DataStore) -> Result<()> {
        if let Some(fixture) = self.header.fixture {
            fixture.seed(store);
        }
        if self.header.id == "app.datetime" {
            super::datetime::Schedule::new()?.publish(store);
        }
        Ok(())
    }
}

#[derive(Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct StoryCatalog(BTreeMap<String, Story>);

impl StoryCatalog {
    pub(super) fn discover() -> Result<Self> {
        let root = package::registries_dir().join("stories/src");
        let mut catalog = Self(BTreeMap::new());
        catalog
            .visit(&root, &root)
            .map_err(|error| format!("discover stories at {}: {error}", root.display()))?;
        Ok(catalog)
    }

    fn visit(&mut self, root: &Path, directory: &Path) -> Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                self.visit(root, &path)?;
                continue;
            }
            if !kind.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("fret") {
                continue;
            }
            let source = fs::read_to_string(&path)?;
            let Some((id, _)) = parse_story_id(&source)? else {
                continue;
            };
            let metadata = source
                .lines()
                .find_map(|line| line.strip_prefix("// fret-story "))
                .ok_or_else(|| format!("missing display metadata for story {id:?}"))?;
            let value: serde_json::Value = serde_json::from_str(metadata)?;
            let title = value["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .ok_or("story title is empty or missing")?
                .to_owned();
            let symbols = value["symbols"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let viewport: [u32; 2] = serde_json::from_value(value["viewport"].clone())?;
            if value["schema"].as_u64() != Some(1) || viewport.contains(&0) {
                return Err(format!("invalid display metadata for story {id:?}").into());
            }
            let fixture = value["fixture"]
                .as_str()
                .map(StoryFixture::named)
                .transpose()?;
            let relative = path
                .strip_prefix(root)?
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let uri = AssetUri::new(&format!("@fret_ui/stories/{relative}"))?;
            let story = Story {
                uri,
                header: StoryHeader {
                    id: id.clone(),
                    title,
                    symbols,
                    viewport,
                    fixture,
                },
            };
            if self.0.insert(id.clone(), story).is_some() {
                return Err(format!("duplicate @story id {id:?}").into());
            }
        }
        Ok(())
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Story> {
        self.0.values()
    }
}

pub(super) struct StoryMotion {
    time_ms: f64,
    opening: bool,
    playing: bool,
}

impl Default for StoryMotion {
    fn default() -> Self {
        Self {
            time_ms: Self::DURATION_MS,
            opening: true,
            playing: false,
        }
    }
}

impl StoryMotion {
    pub(super) const DURATION_MS: f64 = 200.0;

    pub(super) fn playing(&self) -> bool {
        self.playing
    }

    pub(super) fn publish(&self, store: &mut DataStore) {
        let position = self.time_ms / Self::DURATION_MS;
        for (name, value) in [
            ("showcase.motion_ms", (self.time_ms.round() as i64).into()),
            (
                "showcase.motion_progress",
                (position * position * (3.0 - 2.0 * position)).into(),
            ),
            (
                "showcase.motion_target",
                if self.opening { 1.0 } else { 0.0 }.into(),
            ),
            ("showcase.motion_playing", self.playing.into()),
        ] {
            let path = store.path(name);
            let _ = store.set(path, value);
        }
    }

    pub(super) fn apply_action(&mut self, action: &str, argument: &str) {
        match action {
            "gallery.motion.sample" => {
                if let Ok(sample) = argument.parse::<u16>() {
                    self.time_ms = f64::from(sample).min(Self::DURATION_MS);
                    self.playing = false;
                }
            }
            "gallery.motion.play" => {
                if !self.playing && self.at_target() {
                    self.opening = !self.opening;
                }
                self.playing = !self.playing;
            }
            "gallery.motion.reverse" => self.opening = !self.opening,
            "gallery.motion.step" => {
                self.playing = false;
                self.advance(16.0);
            }
            _ => {}
        }
    }

    pub(super) fn advance(&mut self, millis: f64) {
        let delta = if self.opening { millis } else { -millis };
        self.time_ms = (self.time_ms + delta).clamp(0.0, Self::DURATION_MS);
        if self.at_target() {
            self.playing = false;
        }
    }

    fn at_target(&self) -> bool {
        self.time_ms == if self.opening { Self::DURATION_MS } else { 0.0 }
    }
}
