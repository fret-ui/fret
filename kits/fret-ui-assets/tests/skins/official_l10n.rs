use std::time::Duration;

use fret_a11y::{
    Accessibility, GraftTarget,
    accesskit::{Role, TreeId},
};
use fret_base::{PartId, RowKey, TreeRow};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NodeId, layout::Direction, semantics::SemanticsRole,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    i18n::{L10nRequest, Localizer, document_direction},
};
use fret_test::{Finder, FretTester};

const SOURCE: &[u8] = br#"@fret(1)

import "@fret_ui/app/core" as app

import "@fret_ui/studio" as studio

import { studio_dark } from "@fret_ui/studio/themes"

import { dark } from "@fret_ui/app/themes"

extern field_label: String

state samples: Number? = 8.0

state selection: List<RowKey> = [1u64]

action rename(key: RowKey, label: String) = "scene.rename"

export component Main() {
    col(w: 400px) @theme(apply: dark) {
        app::NumberField(label: field_label, value <=> samples)
        studio::TreeOutliner(selection <=> selection, view_height: 144px) {
            on rename(key: key, label: label) => emit rename(key, label)
        }
    }
}
"#;

struct Catalog {
    locale: &'static str,
    messages: &'static [(&'static str, &'static str)],
}

impl Localizer for Catalog {
    fn revision(&self) -> u64 {
        0
    }

    fn locale(&self) -> &str {
        self.locale
    }

    fn direction(&self) -> Direction {
        document_direction(Some(self.locale))
    }

    fn format(&self, request: &L10nRequest<'_>, out: &mut String) -> bool {
        let Some((_, pattern)) = self.messages.iter().find(|(key, _)| *key == request.key) else {
            return false;
        };
        if let Some((prefix, suffix)) = pattern.split_once("{label}") {
            let mut args = request.args();
            let Some(("label", UiValue::Str(label))) = args.next() else {
                return false;
            };
            assert!(args.next().is_none(), "{}", request.key);
            out.push_str(prefix);
            out.push_str(label);
            out.push_str(suffix);
        } else {
            assert_eq!(request.args().len(), 0, "{}", request.key);
            out.push_str(pattern);
        }
        true
    }
}

const GAME_SOURCE: &str = r#"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud

export component Scene() {
    col(w: 100%, gap: 8dp) {
        game::VitalBar(current: 0.2, readout: "20/100")
        game::VitalBar(kind: .Mana, label: "Aether", readout: "12/30")
        game::InventorySlotCard(label: "Charm", quantity: 1, rarity: .Rare, show_rarity: true)
        game::InventorySlotCard(label: "Shard", quantity: 3, show_rarity: true, rarity_label: "Relic")
        game::StatDiffCard(lower_is_better: true, stats: [{id: 1, label: "Weight", equipped: 5, candidate: 4}])
        hud::HoldAction(ready: true)
        hud::KeybindCapture(has_conflict: true, w: 248dp)
        hud::KeybindCapture(action_label: "Dash", conflict: "Reserved for sprint")
        hud::Hotbar(slot_states: [{id: 1}, {id: 2, charges: 2, max_charges: 3}], slots: [
            {id: 1, label: "Potion", count: 3},
            {id: 2, label: "Ward"},
            {id: 3, label: "Bolt", insufficient_resource: true},
        ])
        hud::Hotbar(
            resource_shortage_badge: "Dry",
            resource_shortage_label: "Aether depleted",
            disabled_label: "Requires a relay",
            slots: [{id: 4, label: "Blink", insufficient_resource: true}, {id: 5, label: "Portal", disabled: true}],
        )
        hud::Hotbar(slots: [{id: 10, label: "Zero", count: 0}, {id: 11, label: "One"}, {id: 12, label: "Full"}, {id: 13, label: "Empty charges"}],
            slot_states: [{id: 10}, {id: 11, charges: 1, max_charges: 3}, {id: 12, charges: 3, max_charges: 3}, {id: 13, charges: 0, max_charges: 3}])
        hud::CrossHotbar(left: {north: {id: 1, label: "Jump"}})
        hud::RadialWheel(items: [{id: "guard", label: "Guard"}], show_cancel: true)
    }
}
"#;

fn assert_texts(ui: &FretTester, labels: &[&str]) {
    for &label in labels {
        crate::craft_harness::required_text(ui, label);
    }
}

fn assert_names(ui: &FretTester, labels: &[&str]) {
    for &label in labels {
        assert!(
            ui.tree.node_ids().any(|node| ui
                .tree
                .semantic_node(node)
                .is_some_and(|semantic| semantic.label.as_deref() == Some(label))),
            "missing accessible name {label:?}"
        );
    }
}

fn assert_descriptions(ui: &FretTester, descriptions: &[(&str, &str)]) {
    for &(label, description) in descriptions {
        let button = crate::craft_harness::only(
            ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
        assert_eq!(
            ui.tree
                .semantic_node(button)
                .unwrap()
                .description
                .as_deref(),
            Some(description),
            "{label}"
        );
    }
}

fn localized_scene(source: &str) -> FretTester {
    crate::package_fixtures::mount(
        source,
        "Scene",
        (880.0, 1040.0),
        fret_base::CONTROL_TAGS,
        DataStore::new(),
    )
}

fn switch_locale(ui: &mut FretTester, locale: &str) {
    ui.store.set_system_locale(Some(locale), Direction::Ltr);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.root_locale(), Some(locale));
}

#[test]
fn command_palettes_and_autocomplete_refresh_placeholders_without_remounting() {
    for (source, placeholders, empty) in [
        (
            r#"@fret(1)
import "@fret_ui/app/core" as app
export component Scene() {
    state query: String = ""
    col(w: 480dp) {
        app::Autocomplete(value <=> query)
        app::CommandPalette(open: true, items: [], presentation: .Embedded)
    }
}
"#,
            [
                "Start typing",
                "Commencez à saisir du texte",
                "Eingabe beginnen",
            ],
            [
                "No matching commands",
                "Aucune commande correspondante",
                "Keine passenden Befehle",
            ],
        ),
        (
            r#"@fret(1)
import "@fret_ui/studio" as studio
export component Scene() {
    state opened: Bool = true
    studio::CommandPalette(open <=> opened, commands: [])
}
"#,
            [
                "Type a command…",
                "Saisissez une commande…",
                "Befehl eingeben…",
            ],
            [
                "No matching commands",
                "Aucune commande correspondante",
                "Keine passenden Befehle",
            ],
        ),
    ] {
        let mut ui = localized_scene(source);
        for (index, locale) in ["en", "fr", "de"].into_iter().enumerate() {
            switch_locale(&mut ui, locale);
            let expected = placeholders[index];
            assert!(
                ui.tree.node_ids().any(|node| ui
                    .tree
                    .semantic_node(node)
                    .is_some_and(|semantic| semantic.placeholder.as_deref() == Some(expected))),
                "missing placeholder {expected:?}"
            );
            assert_texts(&ui, &[empty[index]]);
        }
    }
}

#[test]
fn app_defaults_and_search_announcements_follow_the_live_locale() {
    let mut ui = localized_scene(
        r#"@fret(1)
import "@fret_ui/app/core" as app
import { light } from "@fret_ui/app/themes"

export component Scene() {
    state page: Int = 2
    state picked: List<RowKey> = [1u64, 7u64]
    col(w: 800dp, gap: 8dp, bg: #FFFFFF) @theme(apply: light) {
        app::SearchInput(match_count: 0)
        app::SearchInput(match_count: 1)
        app::SearchInput(match_count: 3)
        app::SearchInput(match_count: 7, match_label: "Seven hits", label: "Host search")
        app::TagInput(value <=> picked, items: [], selected_items: [{id: 1u64, label: "Design"}])
        app::Form(show_submit: true, show_reset: true)
        app::FileDropzone(show_browse: true)
        app::Pagination(page <=> page, page_count: 3)
        app::Dialog(open: true, presentation: .Embedded, show_cancel: true, show_confirm: true)
        app::Toast(open: true, show_dismiss: true, title: "Host toast", dismiss_label: "Got it")
    }
}
"#,
    );
    for (locale, texts, names) in [
        (
            "en",
            [
                "Submit",
                "Reset",
                "Drop files here",
                "Project settings",
                "Cancel",
                "Save changes",
            ],
            [
                "Remove Design",
                "Remove 7",
                "0 matches",
                "1 match",
                "3 matches",
                "Search",
                "Close",
                "Next",
            ],
        ),
        (
            "fr",
            [
                "Envoyer",
                "Réinitialiser",
                "Déposez les fichiers ici",
                "Paramètres du projet",
                "Annuler",
                "Enregistrer les modifications",
            ],
            [
                "Supprimer Design",
                "Supprimer 7",
                "Aucun résultat",
                "1 résultat",
                "3 résultats",
                "Rechercher",
                "Fermer",
                "Suivant",
            ],
        ),
        (
            "de",
            [
                "Absenden",
                "Zurücksetzen",
                "Dateien hier ablegen",
                "Projekteinstellungen",
                "Abbrechen",
                "Änderungen speichern",
            ],
            [
                "Entfernen: Design",
                "Entfernen: 7",
                "0 Treffer",
                "1 Treffer",
                "3 Treffer",
                "Suchen",
                "Schließen",
                "Weiter",
            ],
        ),
    ] {
        switch_locale(&mut ui, locale);
        assert_texts(&ui, &texts);
        assert_names(&ui, &names);
        assert_names(&ui, &["Seven hits", "Host search", "Got it"]);
        assert_texts(&ui, &["Host toast"]);
        crate::craft_harness::capture_fixture(&mut ui, &format!("p53-app-{locale}.png"));
    }
}

#[test]
fn studio_panels_localize_empty_states_actions_and_counts_in_place() {
    let mut ui = localized_scene(
        r#"@fret(1)
import "@fret_ui/studio" as studio
import { studio_dark } from "@fret_ui/studio/themes"

export component Scene() {
    col(w: 820dp, gap: 8dp, bg: #15181E) @theme(apply: studio_dark) {
        studio::WorkbenchTitlebar(controls: true, minimize_label: "Host minimize")
        studio::MenuBar()
        studio::TreeOutliner(empty: true, view_height: 88dp)
        studio::LogConsole(rows: [], new_count: 1, clear_label: "Host clear")
        studio::LogConsole(rows: [], new_count: 4, empty_label: "Host empty")
        studio::StatusBar(frame: 12.0)
        studio::StatusBar(label: "Host status")
    }
}
"#,
    );
    for (locale, texts, names) in [
        (
            "en",
            [
                "Ready",
                "Frame 12",
                "No objects",
                "No entries",
                "1 new",
                "4 new",
            ],
            [
                "Close window",
                "Search log messages",
                "Show Warnings",
                "Main menu",
            ],
        ),
        (
            "fr",
            [
                "Prêt",
                "Image 12",
                "Aucun objet",
                "Aucune entrée",
                "1 nouveau message",
                "4 nouveaux messages",
            ],
            [
                "Fermer la fenêtre",
                "Rechercher dans les messages du journal",
                "Afficher « Avertissements »",
                "Menu principal",
            ],
        ),
        (
            "de",
            [
                "Bereit",
                "Frame 12",
                "Keine Objekte",
                "Keine Einträge",
                "1 neue Meldung",
                "4 neue Meldungen",
            ],
            [
                "Fenster schließen",
                "Protokollmeldungen durchsuchen",
                "Warnungen anzeigen",
                "Hauptmenü",
            ],
        ),
    ] {
        switch_locale(&mut ui, locale);
        assert_texts(&ui, &texts);
        assert_names(&ui, &names);
        assert_names(&ui, &["Host minimize", "Host clear"]);
        assert_texts(&ui, &["Host status", "Host empty"]);
        crate::craft_harness::capture_fixture(&mut ui, &format!("p53-studio-{locale}.png"));
    }
}

#[test]
fn game_packages_resolve_fluent_plural_messages_and_host_overrides() {
    let mut ui = crate::package_fixtures::mount(
        GAME_SOURCE,
        "Scene",
        (960.0, 1280.0),
        fret_base::CONTROL_TAGS,
        DataStore::new(),
    );
    for (locale, texts, names, descriptions) in [
        (
            "en",
            [
                "Health",
                "▲ Rare",
                "Confirm again",
                "Binding already in use",
                "▲ Better",
                "Cancel",
            ],
            [
                "Health, Critical",
                "Bolt, Insufficient resource",
                "Cross hotbar",
                "Action wheel",
            ],
            [
                ("Charm, ▲ Rare", "one item"),
                ("Shard, ● Relic", "3 items"),
                ("Potion", "3 items"),
                ("Ward", "2 of 3 charges"),
            ],
        ),
        (
            "fr",
            [
                "Santé",
                "▲ Rare",
                "Confirmer à nouveau",
                "Raccourci déjà utilisé",
                "▲ Mieux",
                "Annuler",
            ],
            [
                "Santé, Critique",
                "Bolt, Ressource insuffisante",
                "Barre de raccourcis en croix",
                "Roue d’actions",
            ],
            [
                ("Charm, ▲ Rare", "un objet"),
                ("Shard, ● Relic", "3 objets"),
                ("Potion", "3 objets"),
                ("Ward", "2 charges sur 3"),
            ],
        ),
        (
            "de",
            [
                "Gesundheit",
                "▲ Selten",
                "Erneut bestätigen",
                "Tastenbelegung bereits vergeben",
                "▲ Besser",
                "Abbrechen",
            ],
            [
                "Gesundheit, Kritisch",
                "Bolt, Nicht genügend Ressourcen",
                "Kreuzförmige Schnellzugriffsleiste",
                "Aktionsrad",
            ],
            [
                ("Charm, ▲ Selten", "ein Gegenstand"),
                ("Shard, ● Relic", "3 Gegenstände"),
                ("Potion", "3 Gegenstände"),
                ("Ward", "2 von 3 Ladungen"),
            ],
        ),
    ] {
        ui.store.set_system_locale(Some(locale), Direction::Ltr);
        ui.pump(Duration::ZERO).unwrap();
        assert_texts(&ui, &texts);
        assert_names(&ui, &names);
        assert_descriptions(&ui, &descriptions);
        if locale == "fr" {
            assert_descriptions(
                &ui,
                &[
                    ("Zero", "0 objets"),
                    ("One", "1 charge sur 3"),
                    ("Full", "3 charges sur 3"),
                    ("Empty charges", "0 charges sur 3"),
                ],
            );
        }
        assert_texts(
            &ui,
            &["Aether", "12/30", "Reserved for sprint", "Dry", "● Relic"],
        );
        assert_names(
            &ui,
            &[
                "Aether",
                "Blink, Aether depleted",
                "Portal, Requires a relay",
            ],
        );
    }

    let conflict = crate::craft_harness::required_text(&ui, "Tastenbelegung bereits vergeben");
    ui.set_environment(
        crate::craft_harness::surface_environment([960.0, 1280.0]).with_font_scale(2.0),
    );
    ui.pump(Duration::ZERO).unwrap();
    let (tree, text_cache) = ui.tree_and_text_cache();
    let metrics = text_cache.full_text_metrics(tree, conflict).unwrap();
    let bounds = tree.content_bounds(conflict).unwrap();
    assert!(metrics.lines >= 2, "{metrics:?}");
    assert!(metrics.size[0] <= bounds.width + 0.5);
    assert!(metrics.size[1] <= bounds.height + 0.5);
    crate::craft_harness::capture_fixture(&mut ui, "p52-game-de-text-2.png");
}

#[test]
fn game_packages_link_additional_chinese_and_arabic_catalogs() {
    use std::path::Path;

    use fret_data::asset::{AssetBytes, AssetProvider, AssetStatus, MemoryAssetProvider};
    use fret_test::test_support::package_fixture;
    use fret_tooling::project::EmbeddedPackages;
    use fret_ui_assets::BuiltinAssetProvider;

    let mut builtin = BuiltinAssetProvider::new();
    let mut fixture = MemoryAssetProvider::new(builtin.package_roots().clone());
    let mut paths: Vec<_> = builtin
        .manifest()
        .packages
        .iter()
        .filter(|package| {
            matches!(
                package.package_id.as_str(),
                "@fret_ui/game" | "@fret_ui/hud_recipes"
            )
        })
        .flat_map(|package| package.assets.iter().map(|asset| asset.uri.clone()))
        .collect();
    for uri in &paths {
        let AssetStatus::Ready { mut bytes, .. } = builtin.fetch(uri) else {
            panic!("missing embedded asset {uri}");
        };
        if uri.ends_with("/fret.toml") {
            let manifest = std::str::from_utf8(bytes.as_ref()).unwrap().replace(
                r#"locales = ["fr", "de"]"#,
                r#"locales = ["fr", "de", "zh-CN", "ar"]"#,
            );
            bytes = AssetBytes::Shared(manifest.into_bytes().into());
        }
        fixture.insert(uri, bytes).unwrap();
    }
    for (uri, catalog) in [
        (
            "@fret_ui/game/locales/zh-CN.ftl",
            "fret-ui-game-vital-health = 生命值\n",
        ),
        (
            "@fret_ui/game/locales/ar.ftl",
            "fret-ui-game-vital-health = الصحة\n",
        ),
        (
            "@fret_ui/hud_recipes/locales/zh-CN.ftl",
            "fret-ui-hud-hold-confirm-again = 再次确认\n\
                 fret-ui-hud-keybind-conflict = 按键已被占用\n\
                 fret-ui-hud-radial-cancel = 取消\n",
        ),
        (
            "@fret_ui/hud_recipes/locales/ar.ftl",
            "fret-ui-hud-hold-confirm-again = أكد مرة أخرى\n\
                 fret-ui-hud-keybind-conflict = الزر مستخدم بالفعل\n\
                 fret-ui-hud-radial-cancel = إلغاء\n",
        ),
    ] {
        let (package, _) = uri.rsplit_once("/locales/").unwrap();
        let canonical = crate::package_fixtures::source(&format!("{package}/locales/en.ftl"));
        let catalog = canonical
            .lines()
            .map(|line| {
                line.split_once(" = ")
                    .and_then(|(key, _)| {
                        catalog.lines().find(|translated| {
                            translated
                                .split_once(" = ")
                                .is_some_and(|(id, _)| id == key)
                        })
                    })
                    .unwrap_or(line)
            })
            .collect::<Vec<_>>()
            .join("\n");
        paths.push(uri.into());
        fixture
            .insert(uri, AssetBytes::Shared(catalog.into_bytes().into()))
            .unwrap();
    }
    let packages = EmbeddedPackages::new(
        Path::new("registry"),
        &mut fixture,
        paths.iter().map(String::as_str),
    )
    .unwrap();
    let blueprint = package_fixture::load_fixture(&packages, GAME_SOURCE, &[]).unwrap();
    let mut ui =
        FretTester::mount(blueprint, "Scene", (960.0, 1280.0), fret_base::CONTROL_TAGS).unwrap();
    for (locale, direction, texts) in [
        (
            "zh-CN",
            Direction::Ltr,
            ["生命值", "再次确认", "按键已被占用", "取消"],
        ),
        (
            "ar",
            Direction::Rtl,
            ["الصحة", "أكد مرة أخرى", "الزر مستخدم بالفعل", "إلغاء"],
        ),
    ] {
        ui.store.set_system_locale(Some(locale), direction);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.root_locale(), Some(locale));
        assert_texts(&ui, &texts);
        assert_texts(&ui, &["Aether", "● Relic", "Reserved for sprint"]);
        assert_names(&ui, &["Blink, Aether depleted", "Portal, Requires a relay"]);
    }
}

#[test]
fn vital_health_updates_numeric_projection_and_changes_copy_at_the_threshold() {
    let source = r#"@fret(1)
import { VitalBar } from "@fret_ui/game"
extern readonly health: Number
extern readonly trail: Number
export component Scene() { VitalBar(current: health, ghost: trail, w: 304dp) }
"#;
    let mut store = DataStore::new();
    let health = store.path("health");
    let trail = store.path("trail");
    assert!(store.set(health, 1.0.into()));
    assert!(store.set(trail, 1.0.into()));
    store.set_system_locale(Some("de"), Direction::Ltr);
    let mut ui = crate::package_fixtures::mount(
        source,
        "Scene",
        (400.0, 120.0),
        fret_base::CONTROL_TAGS,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let bar = crate::craft_harness::only(&ui, Finder::Role(SemanticsRole::ProgressIndicator));
    let fill = crate::package_fixtures::part(&ui, "current");
    let mut previous_width = ui.tree.paint_bounds(fill).unwrap().width;
    for frame in 0..120 {
        let fraction = (120.0 - f64::from(frame)) / 240.0;
        assert!(ui.store.set(health, fraction.into()));
        assert!(
            ui.store
                .set(trail, (1.0 - f64::from(frame + 1) / 240.0).into())
        );
        ui.pump(Duration::from_nanos(8_333_333)).unwrap();
        let semantic = ui.tree.semantic_node(bar).unwrap();
        assert_eq!(semantic.numeric.unwrap().value, fraction * 100.0);
        let expected = if frame < 60 {
            "Gesundheit"
        } else {
            "Gesundheit, Kritisch"
        };
        assert_eq!(semantic.label.as_deref(), Some(expected));
        let width = ui.tree.paint_bounds(fill).unwrap().width;
        assert!(
            width < previous_width,
            "frame {frame}: {width} >= {previous_width}"
        );
        previous_width = width;
    }
    // Keep the full localized path above for threshold changes. A host can project
    // the two retained fills directly between changes of the authored state.
    let ghost = crate::package_fixtures::part(&ui, "trail");
    let projection =
        fret_game::resource_bar::VitalBarFills::bind(&ui.tree, bar, fill, ghost).unwrap();
    let tick = Duration::from_nanos(8_333_333);
    for fraction in [0.24, 0.23] {
        assert!(projection.project(&mut ui.tree, fraction, fraction));
        ui.pump(tick).unwrap();
    }
    for frame in 1..=120 {
        let fraction = (121.0 - frame as f32) / 600.0;
        let (projected, allocations) =
            fret_test::measure_allocations(|| projection.project(&mut ui.tree, fraction, fraction));
        assert!(projected);
        assert_eq!(allocations, 0, "numeric projection at frame {frame}");
        ui.pump(tick).unwrap();
    }
    assert!(ui.tree.paint_bounds(fill).unwrap().width < previous_width);
    assert!(ui.tree.semantic_node(bar).unwrap().numeric.unwrap().value < 1.0);
}

fn mount_controls(store: DataStore) -> FretTester {
    crate::package_fixtures::mount(
        std::str::from_utf8(SOURCE).unwrap(),
        "Main",
        (400.0, 240.0),
        fret_base::CONTROL_TAGS,
        store,
    )
}

#[test]
fn mounted_controls_republish_accessible_names_on_locale_changes() {
    let mut store = DataStore::new();
    let field_label = store.path("field_label");
    assert!(store.set(field_label, "Samples".into()));
    let mut ui = mount_controls(store);
    let root = ui.root();
    let outline = ui.tree.find_by_key(root, "outline").unwrap();
    let control = ui.base.control(outline).unwrap();
    let scene = RowKey::Uint(1);
    let mut child = TreeRow::new_typed(2_u64, "Camera");
    child.parent = Some(scene.clone());
    ui.base
        .set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            control,
            [TreeRow::new_typed(scene.clone(), "Scene"), child],
        )
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();

    let view = ui.base.tree_view(control).unwrap();
    assert!(view.row_node_by_key(&scene).is_some());
    let row_part = |part| {
        ui.tree
            .node_ids()
            .find(|&node| {
                view.row_typed_key(node) == Some(&scene)
                    && ui
                        .base
                        .part_owner(node)
                        .is_some_and(|owner| owner.part == PartId(part))
            })
            .unwrap_or_else(|| panic!("missing Scene row part {part}"))
    };
    let toggle = row_part("trigger");
    let editor = row_part("input");
    let targets = [
        (
            ui.tree.find_by_key(root, "number_decrease").unwrap(),
            Role::Button,
        ),
        (
            ui.tree.find_by_key(root, "number_increase").unwrap(),
            Role::Button,
        ),
        (toggle, Role::Button),
        (editor, Role::TextInput),
    ];

    assert!(ui.tree.set_focus_in(root, outline));
    assert!(
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Function(2), Default::default()),
            repeat: false,
        })
        .consumed
    );
    ui.pump(Duration::ZERO).unwrap();

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let mut assert_names = |ui: &FretTester, targets: &[(NodeId, Role)], names: &[&str]| {
        let update = bridge
            .update(
                &ui.tree,
                root,
                &mut text,
                GraftTarget {
                    tree_id: TreeId::ROOT,
                    scale: 1.0,
                },
            )
            .pop()
            .expect("an accessibility update");
        for (&(node, role), &expected) in targets.iter().zip(names) {
            let id = bridge.published_id(node).unwrap();
            let actual = update
                .nodes
                .iter()
                .find_map(|(key, node)| (*key == id).then_some(node))
                .unwrap_or_else(|| panic!("missing accessibility update for {expected}"));
            assert_eq!(actual.role(), role, "{expected}");
            assert_eq!(actual.label(), Some(expected));
        }
    };

    assert_eq!(ui.tree.focused(), Some(editor));
    assert_names(
        &ui,
        &targets,
        &[
            "Decrease value",
            "Increase value",
            "Expand or collapse",
            "Object name",
        ],
    );

    for (catalog, expected) in [
        (
            Catalog {
                locale: "fr",
                messages: &[
                    ("fret-ui-app-number-field-decrease", "Diminuer {label}"),
                    ("fret-ui-app-number-field-increase", "Augmenter {label}"),
                    (
                        "fret-ui-studio-tree-outliner-toggle",
                        "Développer ou réduire",
                    ),
                    ("fret-ui-studio-tree-outliner-rename", "Nom de l’objet"),
                ],
            },
            [
                "Diminuer Samples",
                "Augmenter Samples",
                "Développer ou réduire",
                "Nom de l’objet",
            ],
        ),
        (
            Catalog {
                locale: "es",
                messages: &[],
            },
            [
                "Decrease value",
                "Increase value",
                "Expand or collapse",
                "Object name",
            ],
        ),
        (
            Catalog {
                locale: "de",
                messages: &[
                    ("fret-ui-app-number-field-increase", "{label} erhöhen"),
                    ("fret-ui-studio-tree-outliner-toggle", "Auf- oder zuklappen"),
                ],
            },
            [
                "Samples verringern",
                "Samples erhöhen",
                "Auf- oder zuklappen",
                "Objektname",
            ],
        ),
    ] {
        let locale = catalog.locale;
        ui.store.set_localizer(Some(Box::new(catalog)));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.root_locale(), Some(locale));
        assert_eq!(ui.tree.focused(), Some(editor));
        assert_names(&ui, &targets, &expected);
    }

    assert!(ui.store.set(field_label, "Iterations".into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_names(&ui, &targets[1..2], &["Iterations erhöhen"]);
}

#[test]
fn localized_form_submission_prioritizes_explicit_messages() {
    for (locale, submit, required, incomplete) in [
        (
            "fr",
            "Envoyer",
            "Ce champ est obligatoire.",
            "Saisissez le code PIN complet.",
        ),
        (
            "de",
            "Absenden",
            "Dieses Feld ist erforderlich.",
            "Geben Sie die vollständige PIN ein.",
        ),
    ] {
        let mut ui = localized_scene(
            r#"@fret(1)
import "@fret_ui/app/core" as app
export component Scene() {
    app::Form(show_submit: true) {
        app::Input(label: "Name", required: true)
        app::PinInput(label: "PIN", value: "12", required: true)
        app::PinInput(label: "Code", value: "34", required: true, required_message: "Host PIN")
        app::Input(label: "Email", required: true, required_message: "Host email")
    }
}
"#,
        );
        switch_locale(&mut ui, locale);
        ui.click(
            &Finder::Label(submit).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        assert_texts(&ui, &[required, incomplete, "Host PIN", "Host email"]);
    }
}

#[test]
fn timeline_selection_follows_count_and_live_locale() {
    for (count, french) in [
        (0, "Aucune sélection"),
        (1, "1 élément sélectionné"),
        (5, "5 éléments sélectionnés"),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ TimelineEditor }} from "@fret_ui/studio"
export component Scene() {{
    TimelineEditor(w: 860dp, h: 400dp, selection_count: {count}.0)
}}
"#
        );
        let mut ui = localized_scene(&source);
        for (locale, label) in [
            ("fr", french.to_owned()),
            ("de", format!("{count} ausgewählt")),
            ("en", format!("{count} selected")),
        ] {
            switch_locale(&mut ui, locale);
            assert_texts(&ui, &[&label]);
        }
    }
}

#[test]
fn palette_feedback_tracks_pending_and_stale_batches() {
    for (package, options) in [
        ("app/core", "items: [], presentation: .Embedded"),
        ("studio", "commands: []"),
    ] {
        for (loading, revision, expected, hidden) in [
            (true, 0, "Waiting", "Obsolete"),
            (false, 1, "Waiting", "Obsolete"),
            (false, 0, "Obsolete", "Waiting"),
        ] {
            let source = format!(
                r#"@fret(1)
import "@fret_ui/{package}" as ui
export component Scene() {{
    state opened: Bool = true
    ui::CommandPalette(open <=> opened, {options}, loading: {loading}, results_revision: {revision},
        loading_label: "Waiting", error: "Obsolete")
}}
"#
            );
            let mut ui = localized_scene(&source);
            ui.pump_until_settled().unwrap();
            assert_texts(&ui, &[expected]);
            assert!(ui.tree.node_ids().all(|node| !ui.tree.is_painted(node)
                || !matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text == hidden)));
        }
    }
}

#[test]
fn collection_announcements_follow_the_locale_and_host_formatter() {
    let source = r#"@fret(1)
import "@fret_ui/studio" as studio
extern readonly count: Int
extern readonly failure: String
export component Scene() {
    state opened: Bool = true
    studio::CommandPalette(open <=> opened, error: failure, commands: count == 0 ? [] : count == 1 ?
        [{id: 1u64, label: "One"}] : [{id: 1u64, label: "One"}, {id: 2u64, label: "Two"}])
}
"#;
    let mut store = DataStore::new();
    let count = store.path("count");
    let failure = store.path("failure");
    assert!(store.set(count, 0.into()));
    assert!(store.set(failure, "".into()));
    let mut ui = crate::package_fixtures::mount(
        source,
        "Scene",
        (760.0, 520.0),
        fret_base::CONTROL_TAGS,
        store,
    );
    let mut announcements = ui.tree.subscribe_a11y_announcements(ui.root());
    for (locale, one, two, failed) in [
        (
            "fr",
            "1 résultat disponible",
            "2 résultats disponibles",
            "Échec du chargement des résultats",
        ),
        (
            "de",
            "1 Ergebnis verfügbar",
            "2 Ergebnisse verfügbar",
            "Ergebnisse konnten nicht geladen werden",
        ),
        (
            "en",
            "1 result available",
            "2 results available",
            "Failed to load results",
        ),
    ] {
        switch_locale(&mut ui, locale);
        let _ = announcements.pull(&ui.tree);
        for (path, value, expected) in [
            (count, 1.into(), one),
            (count, 2.into(), two),
            (failure, "Error".into(), failed),
        ] {
            assert!(ui.store.set(path, value));
            ui.pump_until_settled().unwrap();
            let messages = announcements.pull(&ui.tree);
            assert_eq!(messages.len(), 1, "{expected}");
            assert_eq!(messages[0].text, expected);
        }
        assert!(ui.store.set(failure, "".into()));
        ui.pump_until_settled().unwrap();
    }
    ui.base
        .set_announcement_formatter(|_| "Custom feedback".to_owned());
    let _ = announcements.pull(&ui.tree);
    assert!(ui.store.set(failure, "Error".into()));
    ui.pump_until_settled().unwrap();
    assert_eq!(announcements.pull(&ui.tree)[0].text, "Custom feedback");
}
