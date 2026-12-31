use std::{path::Path, time::Duration};

use allocation_counter::measure;
use fret_base::{
    BaseRuntime, CONTROL_TAGS, PartId, PortDelta, UiSurfaceRuntime, WriteOutcome, WriteRejection,
};
use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton,
    PointerId, SeatId, UiAction, UiTree, WakeDemand,
    behaviors::{PlacementSide, PlacementTarget},
    input::PointerPhase,
    layout::{Direction, LayoutPass, ViewportMetrics},
    semantics::{HasPopup, SemanticActionRequest, SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint, UiValue,
    frame::SurfaceFrame,
    patch::{EnvironmentScope, MountOptions},
    runtime::MountedBundle,
    runtime::{BundleMountOptions, FretBundle},
};

use super::{
    common::{center, click_events, key_down, mount},
    fixture::find_by_key,
    menu_trigger_activation::collect_files,
};

const APP_MANIFEST: &str = r#"
[package]
name = "compound_menus_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
"#;

fn app_blueprint(source: &str) -> UiBlueprint {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![
        ("test/fret.toml".into(), APP_MANIFEST.as_bytes().to_vec()),
        ("test/src/main.fret".into(), source.as_bytes().to_vec()),
    ];
    for package in ["registries/fret-ui-app", "registries/fret-ui-icons"] {
        collect_files(&workspace, package, &mut files);
    }
    files[2..].sort_unstable_by(|left, right| left.0.cmp(&right.0));
    UiBlueprint::from_package_files("test", files).unwrap()
}

struct MemoryPackageProvider(Vec<(String, Vec<u8>)>);

impl fret_data::asset::PackageSourceProvider for MemoryPackageProvider {
    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{}/", path.trim_end_matches('/'))
        };
        let mut children: Vec<String> = self
            .0
            .iter()
            .filter_map(|(entry, _)| {
                let rest = entry.strip_prefix(&prefix)?;
                let child = rest.split('/').next()?;
                (!child.is_empty()).then(|| child.to_owned())
            })
            .collect();
        if children.is_empty() {
            return None;
        }
        children.sort_unstable();
        children.dedup();
        Some(children)
    }

    fn source(&self, path: &str) -> Option<&[u8]> {
        self.0
            .iter()
            .find(|(entry, _)| entry == path)
            .map(|(_, bytes)| bytes.as_slice())
    }
}

fn app_bundle(source: &str) -> FretBundle {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![
        ("test/fret.toml".into(), APP_MANIFEST.as_bytes().to_vec()),
        ("test/src/main.fret".into(), source.as_bytes().to_vec()),
    ];
    for package in ["registries/fret-ui-app", "registries/fret-ui-icons"] {
        collect_files(&workspace, package, &mut files);
    }
    files[2..].sort_unstable_by(|left, right| left.0.cmp(&right.0));
    FretBundle::compile_borrowed_package(&MemoryPackageProvider(files), "test", CONTROL_TAGS)
        .expect("compile @fret_ui/app compound menus .fretb bundle")
}

struct AppScene {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    actions: Vec<UiAction>,
    viewport: [f32; 2],
    frame: u64,
    now_ns: u64,
}

impl AppScene {
    fn new(source: &str) -> Self {
        Self::with_options(source, [640.0, 480.0], DataStore::new())
    }

    fn with_options(source: &str, viewport: [f32; 2], store: DataStore) -> Self {
        let mut base = BaseRuntime::default();
        let mut tree = UiTree::new();
        let mut store = store;
        tree.set_reduced_motion(true);
        let env = SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0);
        let mount = base
            .mount(
                &mut tree,
                &mut store,
                app_blueprint(source),
                "Main",
                MountOptions {
                    environment: EnvironmentScope::Initial(env),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut scene = Self {
            base,
            tree,
            store,
            mount,
            actions: Vec::new(),
            viewport,
            frame: 0,
            now_ns: 0,
        };
        scene.flush();
        scene
    }

    fn flush(&mut self) {
        let _ = self.tree.admit_anim_frame_requests(self.mount.root());
        for _ in 0..3 {
            let batch = UiSurfaceRuntime::new(
                SurfaceFrame {
                    tree: &mut self.tree,
                    store: &mut self.store,
                    text: &mut Default::default(),
                    paint_cache: &mut Default::default(),
                    draw_list: &mut Default::default(),
                },
                &mut self.base,
            )
            .publish([&mut self.mount], |_, _, _, _| {})
            .unwrap();
            self.actions.extend(batch.into_actions());
            self.tree
                .layout(LayoutPass::new(ViewportMetrics::new(self.viewport)));
            self.base.sync_layout(&mut self.tree);
        }
    }

    fn node(&self, key: &str) -> NodeId {
        find_by_key(&self.tree, &self.store, &self.mount, self.mount.root(), key)
            .unwrap_or_else(|| panic!("missing node `{key}`"))
    }

    fn button_trigger(&self, key: &str) -> NodeId {
        let outer = self.node(key);
        find_by_key(&self.tree, &self.store, &self.mount, outer, "button").unwrap_or(outer)
    }

    fn dispatch(&mut self, event: InputEvent) {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        );
        self.flush();
    }

    fn advance(&mut self, elapsed: Duration) {
        self.frame += 1;
        self.now_ns = self.now_ns.saturating_add(elapsed.as_nanos() as u64);
        self.tree.sample_frame_time(self.now_ns);
        let _ = self.tree.tick_animations(elapsed.as_secs_f32());
        let _ = self.tree.advance_keymap_clock(elapsed);
        self.base
            .advance(&mut self.tree, &mut self.store, self.frame, elapsed);
        self.flush();
    }

    fn wake_demand(&self) -> WakeDemand {
        self.tree
            .surface_wake_demand(self.mount.root(), self.now_ns)
            .demand
    }

    fn click(&mut self, target: NodeId) {
        for event in click_events(center(&self.tree, target)) {
            self.dispatch(event);
        }
    }

    fn right_click(&mut self, point: [f32; 2]) {
        self.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        self.dispatch(PointerPhase::Down(PointerButton::Secondary).at(PointerId::Mouse, point));
        self.dispatch(PointerPhase::Up(PointerButton::Secondary).at(PointerId::Mouse, point));
    }

    fn move_mouse(&mut self, point: [f32; 2]) {
        self.dispatch(PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, point));
    }

    fn semantic(
        &mut self,
        target: NodeId,
        action: SemanticsActions,
    ) -> fret_base::SemanticDispatch {
        let root = self.mount.root();
        let semantics_id = self.tree.semantics_id(target);
        let outcome = self.base.dispatch_semantic_detailed(
            &mut self.tree,
            &mut self.store,
            root,
            SeatId::PRIMARY,
            SemanticActionRequest {
                target,
                semantics_id,
                action,
                numeric: None,
            },
        );
        self.flush();
        outcome
    }

    fn action_names(&mut self) -> Vec<String> {
        std::mem::take(&mut self.actions)
            .into_iter()
            .filter_map(|action| match action {
                UiAction::Trigger { action, .. } => self
                    .store
                    .action_interner()
                    .resolve(action)
                    .map(str::to_string),
                _ => None,
            })
            .collect()
    }

    fn action_payloads(&mut self) -> Vec<(String, Option<UiValue>)> {
        std::mem::take(&mut self.actions)
            .into_iter()
            .filter_map(|action| match action {
                UiAction::Trigger {
                    action, payload, ..
                } => self
                    .store
                    .action_interner()
                    .resolve(action)
                    .map(|name| (name.to_string(), payload)),
                _ => None,
            })
            .collect()
    }
}

fn key_stroke(key: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, modifiers),
        repeat: false,
    }
}

fn key_up(key: KeyCode) -> InputEvent {
    InputEvent::KeyUp {
        stroke: KeyStroke::logical(key, Modifiers::default()),
    }
}

fn flush_raw(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    for _ in 0..3 {
        base.flush(tree, store, mounted).unwrap();
        let batch = store.publish_frame(tree, [&mut *mounted]).unwrap();
        actions.extend(batch.into_actions());
        base.flush(tree, store, mounted).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        base.sync_layout(tree);
    }
    actions
}

#[test]
fn unkeyed_dropdown_item_forwards_a_nullable_selection() {
    let mut scene = AppScene::new(
        r#"@fret(1)
import { DropdownMenuRoot, DropdownMenuTrigger, DropdownMenuContent, DropdownMenuItem } from "@fret_ui/app"
action picked(RowKey?)
export component Main() {
    DropdownMenuRoot {
        DropdownMenuTrigger(key: "trigger", label: "Actions")
        DropdownMenuContent {
            DropdownMenuItem(key: "entry", label: "Inspect") {
                on select(next) => emit picked(next)
            }
        }
    }
}
"#,
    );
    scene.click(scene.node("trigger"));
    scene.click(scene.node("entry"));
    assert_eq!(
        scene.action_payloads(),
        vec![("picked".into(), Some(UiValue::Null))]
    );
}

#[test]
fn compound_dropdown_menu_discovers_wrapped_child_controls_inherits_close_on_select_and_renders_arrow()
 {
    let source = r#"@fret(1)
import {
    Button,
    DropdownMenuArrow,
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuGroup,
    DropdownMenuItem,
    DropdownMenuLabel,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSeparator,
    DropdownMenuShortcut,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

action picked(String)
action toggled(Bool)

export component Main() {
    state open: Bool = false
    state status_bar: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 12px) {
        DropdownMenuRoot(
            key: "menu_root",
            open <=> open,
            close_on_select: false,
            show_arrow: true,
        ) {
            DropdownMenuTrigger(key: "menu_trig", label: "Account")
            DropdownMenuContent(key: "menu_content") {
                DropdownMenuLabel(label: "Account")
                DropdownMenuGroup() {
                    DropdownMenuItem(key: "item_profile", label: "Profile") {
                        on select => emit picked("profile")
                        DropdownMenuShortcut(chord: "Ctrl+P")
                    }
                    DropdownMenuItem(
                        key: "item_logout",
                        label: "Log out",
                        variant: .Destructive,
                        close_on_select: true,
                    ) {
                        on select => emit picked("logout")
                    }
                }
                DropdownMenuSeparator()
                DropdownMenuCheckboxItem(key: "item_status", label: "Status Bar", checked <=> status_bar) {
                    on change(next) => emit toggled(next)
                }
                DropdownMenuRadioGroup::<RowKey>(key: "rg_one") {
                    DropdownMenuRadioItem::<RowKey>(key: "radio_a", label: "Top", default_checked: true)
                    DropdownMenuRadioItem::<RowKey>(key: "radio_b", label: "Bottom")
                }
                DropdownMenuSub(key: "sub_menu") {
                    DropdownMenuSubTrigger(key: "sub_trig", label: "Invite")
                    DropdownMenuSubContent(key: "sub_content") {
                        DropdownMenuItem(key: "sub_email", label: "Email") {
                            on select => emit picked("email")
                        }
                    }
                }
            }
        }
        // Second menu exercising explicit fill arrow slot.
        DropdownMenuRoot(key: "slot_arrow_menu") {
            DropdownMenuTrigger(key: "slot_arrow_trig", label: "More")
            DropdownMenuContent(key: "slot_arrow_content") {
                fill arrow {
                    DropdownMenuArrow()
                }
                DropdownMenuItem(key: "slot_item", label: "Inspect")
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    let menu_id = scene.base.control(scene.node("menu_root")).unwrap();
    let trig = scene.node("menu_trig");
    let content = scene.node("menu_content");

    // Arrow part is discovered on both show_arrow: true and fill arrow { DropdownMenuArrow() }.
    assert!(
        scene
            .base
            .state(menu_id)
            .unwrap()
            .part(PartId("arrow"))
            .is_some(),
        "show_arrow: true must bind arrow part on headless::Menu"
    );
    let slot_menu_id = scene.base.control(scene.node("slot_arrow_menu")).unwrap();
    assert!(
        scene
            .base
            .state(slot_menu_id)
            .unwrap()
            .part(PartId("arrow"))
            .is_some(),
        "fill arrow {{ DropdownMenuArrow() }} must bind arrow part on headless::Menu"
    );

    // Open menu via click -> initial focus lands on first discovered child MenuItem (Profile).
    scene.click(trig);
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(scene.tree.focused(), Some(scene.node("item_profile")));
    let layer = scene
        .tree
        .surface_layers(scene.mount.root())
        .find(|layer| layer.root == content)
        .unwrap();
    let gap = layer.placement.unwrap().gap;
    assert!(
        gap >= 8.0,
        "show_arrow menu must keep arrow clearance >= 8dp, got {gap}"
    );

    // ArrowDown walks ALL wrapped child controls in exact DOM order without call-site `as part entry`!
    for expected in [
        "item_logout",
        "item_status",
        "radio_a",
        "radio_b",
        "sub_trig",
        "item_profile",
    ] {
        scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Down)));
        assert_eq!(
            scene.tree.focused(),
            Some(scene.node(expected)),
            "ArrowDown must visit `{expected}`"
        );
    }

    // Inherited close_on_select: false keeps menu open when activating Profile.
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(
        scene.tree.layer_surface(content).is_some(),
        "DropdownMenuRoot(close_on_select: false) must inherit into DropdownMenuItem"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("picked".into(), Some(UiValue::from("profile")))]
    );

    // Submenu item ALSO inherits close_on_select: false from DropdownMenuRoot.
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    let sub_content = scene.node("sub_content");
    assert!(scene.tree.layer_surface(sub_content).is_some());
    assert_eq!(scene.tree.focused(), Some(scene.node("sub_email")));
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(
        scene.tree.layer_surface(content).is_some(),
        "nested submenu item must inherit close_on_select: false from root"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("picked".into(), Some(UiValue::from("email")))]
    );

    // Close submenu with ArrowLeft, then activate Log out (explicit close_on_select: true).
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Left)));
    assert!(scene.tree.layer_surface(sub_content).is_none());
    scene.click(scene.node("item_logout"));
    assert!(
        scene.tree.layer_surface(content).is_none(),
        "explicit close_on_select: true on child item must override root"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("picked".into(), Some(UiValue::from("logout")))]
    );

    // P2-10: Explicit `fill arrow { DropdownMenuArrow() }` aligns default placement gap to >= 8dp.
    let slot_content = scene.node("slot_arrow_content");
    scene.click(scene.node("slot_arrow_trig"));
    assert!(scene.tree.layer_surface(slot_content).is_some());
    let slot_layer = scene
        .tree
        .surface_layers(scene.mount.root())
        .find(|layer| layer.root == slot_content)
        .unwrap();
    let slot_gap = slot_layer.placement.unwrap().gap;
    assert!(
        slot_gap >= 8.0,
        "explicit fill arrow slot must align default placement gap >= 8dp, got {slot_gap}"
    );
}

#[test]
fn compound_dropdown_menu_radio_groups_isolate_unnamed_blocks_and_support_all_three_ergonomics() {
    let source = r#"@fret(1)
import {
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSeparator,
    DropdownMenuTrigger,
} from "@fret_ui/app"

export component Main() {
    state open: Bool = false
    state check_v: Bool = false
    state two_way_a: Bool = true
    state two_way_b: Bool = false
    state controlled_pos: String = "bottom"
    col(w: 640px, h: 480px, pad: 24px) {
        DropdownMenuRoot(key: "menu", open <=> open) {
            DropdownMenuTrigger(key: "trig", label: "View")
            DropdownMenuContent(key: "content") {
                DropdownMenuCheckboxItem(key: "chk", label: "Grid", checked <=> check_v)
                DropdownMenuSeparator()
                // Two unnamed uncontrolled RadioGroups must NEVER collide!
                DropdownMenuRadioGroup::<RowKey>(key: "rg_density") {
                    DropdownMenuRadioItem::<RowKey>(key: "d_compact", label: "Compact", default_checked: true)
                    DropdownMenuRadioItem::<RowKey>(key: "d_cozy", label: "Cozy")
                }
                DropdownMenuRadioGroup::<RowKey>(key: "rg_sort") {
                    DropdownMenuRadioItem::<RowKey>(key: "s_name", label: "Name", default_checked: true)
                    DropdownMenuRadioItem::<RowKey>(key: "s_date", label: "Date")
                }
                DropdownMenuSeparator()
                // Controlled per-item two-way Bool bindings.
                DropdownMenuRadioGroup::<RowKey>(key: "rg_twoway") {
                    DropdownMenuRadioItem::<RowKey>(key: "tw_a", label: "Alpha", checked <=> two_way_a)
                    DropdownMenuRadioItem::<RowKey>(key: "tw_b", label: "Beta", checked <=> two_way_b)
                }
                DropdownMenuSeparator()
                // Controlled group-level RowKey value idiom.
                DropdownMenuRadioGroup(key: "rg_value", value: controlled_pos) {
                    DropdownMenuRadioItem(key: "pos_top", value: "top", label: "Top") {
                        on select => set controlled_pos = "top"
                    }
                    DropdownMenuRadioItem(key: "pos_bottom", value: "bottom", label: "Bottom") {
                        on select => set controlled_pos = "bottom"
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    scene.click(scene.node("trig"));
    let content = scene.node("content");
    assert!(scene.tree.layer_surface(content).is_some());

    let is_checked = |scene: &AppScene, key: &str| {
        scene
            .tree
            .semantic_node(scene.node(key))
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED)
    };

    // Initial state of all three radio groups + checkbox.
    assert!(!is_checked(&scene, "chk"));
    assert!(is_checked(&scene, "d_compact"));
    assert!(!is_checked(&scene, "d_cozy"));
    assert!(is_checked(&scene, "s_name"));
    assert!(!is_checked(&scene, "s_date"));
    assert!(is_checked(&scene, "tw_a"));
    assert!(!is_checked(&scene, "tw_b"));
    assert!(!is_checked(&scene, "pos_top"));
    assert!(is_checked(&scene, "pos_bottom"));

    // Click CheckboxItem -> toggles checked AND keeps menu open (Space/click policy).
    scene.click(scene.node("chk"));
    assert!(is_checked(&scene, "chk"));
    assert!(
        scene.tree.layer_surface(content).is_some(),
        "clicking CheckboxItem must keep menu open by default"
    );

    // Select Date in second unnamed RadioGroup -> clears Name in rg_sort, leaves Compact in rg_density untouched!
    scene.click(scene.node("s_date"));
    assert!(is_checked(&scene, "s_date"));
    assert!(!is_checked(&scene, "s_name"));
    assert!(
        is_checked(&scene, "d_compact"),
        "unnamed DropdownMenuRadioGroup blocks must be isolated from each other"
    );

    // Select Cozy in first unnamed RadioGroup -> clears Compact, leaves Date untouched!
    scene.click(scene.node("d_cozy"));
    assert!(is_checked(&scene, "d_cozy"));
    assert!(!is_checked(&scene, "d_compact"));
    assert!(is_checked(&scene, "s_date"));

    // Select Beta in per-item two-way RadioGroup -> atomically clears Alpha and writes back both.
    scene.click(scene.node("tw_b"));
    assert!(is_checked(&scene, "tw_b"));
    assert!(!is_checked(&scene, "tw_a"));

    // Select Top in group-level value RadioGroup -> updates controlled_pos and flips checked flags.
    scene.click(scene.node("pos_top"));
    assert!(is_checked(&scene, "pos_top"));
    assert!(!is_checked(&scene, "pos_bottom"));
    assert!(scene.tree.layer_surface(content).is_some());

    // Pressing Enter on CheckboxItem toggles AND closes the menu.
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("chk"))
    );
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(!is_checked(&scene, "chk"));
    assert!(
        scene.tree.layer_surface(content).is_none(),
        "Enter on CheckboxItem must close the menu by default"
    );
}

#[test]
fn compound_menu_display_contents_triggers_suppress_ghost_click_and_support_button_and_hold_button()
{
    let source = r#"@fret(1)
import {
    Button,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
    HoldButton,
} from "@fret_ui/app"

extern attached_flag: Bool
extern hide_btn: Bool
action btn_activated()
action hold_activated()

export component Main() {
    state open_btn: Bool = false
    state open_hold: Bool = false
    state open_silent_hold: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 16px) {
        DropdownMenuRoot(key: "btn_menu", open <=> open_btn) {
            DropdownMenuTrigger(key: "btn_wrap", label: "Standalone", attached: attached_flag) {
                if attached_flag {
                    Button(key: "inner_btn", label: "Actions", visible: !hide_btn) {
                        on activate => emit btn_activated()
                    }
                }
            }
            DropdownMenuContent(key: "btn_content") {
                DropdownMenuItem(key: "btn_item", label: "Rename")
            }
        }
        DropdownMenuRoot(key: "hold_menu", open <=> open_hold) {
            DropdownMenuTrigger(key: "hold_wrap", attached: true) {
                HoldButton(key: "inner_hold", label: "Hold to open", hold_ms: 120) {
                    on activate => emit hold_activated()
                }
            }
            DropdownMenuContent(key: "hold_content") {
                DropdownMenuItem(key: "hold_item", label: "Arm")
            }
        }
        DropdownMenuRoot(key: "silent_hold_menu", open <=> open_silent_hold) {
            DropdownMenuTrigger(key: "silent_hold_wrap", attached: true) {
                HoldButton(key: "silent_hold", label: "Silent hold", hold_ms: 100)
            }
            DropdownMenuContent(key: "silent_hold_content") {
                DropdownMenuItem(key: "silent_hold_item", label: "Launch")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let attached_flag = store.path("attached_flag");
    let hide_btn = store.path("hide_btn");
    assert!(store.set(attached_flag, UiValue::Bool(true)));
    assert!(store.set(hide_btn, UiValue::Bool(false)));
    let mut scene = AppScene::with_options(source, [640.0, 480.0], store);

    let btn_wrap = scene.node("btn_wrap");
    let inner_btn = scene.button_trigger("inner_btn");
    let btn_content = scene.node("btn_content");

    // 1. Display::Contents wrapper has Role::Box, FocusMode::None, NO ghost ACTIVATE.
    let wrap_sem = scene.tree.semantic_node(btn_wrap).unwrap();
    assert_eq!(wrap_sem.role, SemanticsRole::Box);
    assert!(
        !wrap_sem.actions.contains(SemanticsActions::ACTIVATE),
        "Display::Contents DropdownMenuTrigger wrapper must suppress ghost ACTIVATE"
    );
    let inner_sem = scene.tree.semantic_node(inner_btn).unwrap();
    assert_eq!(inner_sem.role, SemanticsRole::Button);
    assert_eq!(inner_sem.has_popup, Some(HasPopup::Menu));
    assert_eq!(inner_sem.controls, [btn_content]);

    // Click wrapped Button -> opens menu AND fires Button's on activate once!
    scene.click(inner_btn);
    assert!(scene.tree.layer_surface(btn_content).is_some());
    assert_eq!(
        scene.tree.layer_placement(btn_content).unwrap().target,
        PlacementTarget::Anchor(inner_btn),
        "Display::Contents trigger must anchor to wrapped Button, not 0x0 wrapper"
    );
    assert_eq!(scene.action_names(), ["btn_activated"]);

    // Escape closes and restores focus to inner_btn; Enter re-opens and fires press once.
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(btn_content).is_none());
    assert_eq!(scene.tree.focused(), Some(inner_btn));
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(scene.tree.layer_surface(btn_content).is_some());
    assert_eq!(scene.action_names(), ["btn_activated"]);

    // AccessKit ACTIVATE toggles closed and fires press once.
    assert!(
        scene
            .semantic(inner_btn, SemanticsActions::ACTIVATE)
            .handled
    );
    assert!(scene.tree.layer_surface(btn_content).is_none());
    assert_eq!(scene.action_names(), ["btn_activated"]);

    // 2. Temporary hide of wrapped Button does not turn Display::Contents wrapper into a ghost button.
    assert!(scene.store.set(hide_btn, UiValue::Bool(true)));
    scene.flush();
    let wrap_hidden_sem = scene.tree.semantic_node(btn_wrap).unwrap();
    assert_eq!(wrap_hidden_sem.role, SemanticsRole::Box);
    assert!(!wrap_hidden_sem.actions.contains(SemanticsActions::ACTIVATE));
    assert!(scene.store.set(hide_btn, UiValue::Bool(false)));
    scene.flush();

    // Flipping attached true -> false restores standalone trigger ACTIVATE cleanly.
    assert!(scene.store.set(attached_flag, UiValue::Bool(false)));
    scene.flush();
    let standalone_sem = scene.tree.semantic_node(btn_wrap).unwrap();
    assert_eq!(standalone_sem.role, SemanticsRole::Button);
    assert!(standalone_sem.actions.contains(SemanticsActions::ACTIVATE));

    // 3. HoldButton wrapped trigger (WITH on activate): quick tap does NOT open, full pointer hold opens!
    let hold_btn = scene.node("inner_hold");
    let hold_content = scene.node("hold_content");
    let hold_pt = center(&scene.tree, hold_btn);
    scene.click(hold_btn);
    assert!(
        scene.tree.layer_surface(hold_content).is_none(),
        "quick tap on HoldButton menu trigger must NOT open menu"
    );
    assert!(scene.action_names().is_empty());

    // Pointer hold past 120ms completes hold, emits hold_activated, and opens menu!
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hold_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for _ in 0..4 {
        scene.advance(Duration::from_millis(40));
    }
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    assert!(
        scene.tree.layer_surface(hold_content).is_some(),
        "completing HoldButton pointer hold must open menu"
    );
    assert_eq!(scene.action_names(), ["hold_activated"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(hold_content).is_none());

    // 4. Silent HoldButton (NO on activate): Space key hold & AccessKit ACTIVATE confirm open menu!
    let silent_hold = scene.node("silent_hold");
    let silent_content = scene.node("silent_hold_content");
    assert!(
        scene
            .tree
            .semantic_node(silent_hold)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    assert!(scene.tree.set_focus_in(scene.mount.root(), silent_hold));
    scene.dispatch(key_down(KeyCode::Space));
    for _ in 0..3 {
        scene.advance(Duration::from_millis(45));
    }
    scene.dispatch(key_up(KeyCode::Space));
    assert!(
        scene.tree.layer_surface(silent_content).is_some(),
        "silent HoldButton key hold must open menu without needing an authored on activate"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(silent_content).is_none());

    // AccessKit ACTIVATE confirm (first ACTIVATE starts hold, advancing completes, second confirms).
    assert!(
        scene
            .semantic(silent_hold, SemanticsActions::ACTIVATE)
            .handled
    );
    for _ in 0..3 {
        scene.advance(Duration::from_millis(45));
    }
    assert!(
        scene
            .semantic(silent_hold, SemanticsActions::ACTIVATE)
            .handled
    );
    assert!(
        scene.tree.layer_surface(silent_content).is_some(),
        "HoldButton AccessKit ACTIVATE confirm must open menu"
    );
    scene.dispatch(key_down(KeyCode::Escape));

    // ArrowDown on focused HoldButton menu trigger also opens menu cleanly.
    assert!(scene.tree.set_focus_in(scene.mount.root(), silent_hold));
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Down)));
    assert!(scene.tree.layer_surface(silent_content).is_some());
}

#[test]
fn compound_submenu_safe_corridor_hover_triangle_and_disabled_guards() {
    let source = r#"@fret(1)
import {
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

action picked(String)

export component Main() {
    state open: Bool = false
    col(w: 640px, h: 480px, pad: 24px) {
        DropdownMenuRoot(key: "root", open <=> open, safe_corridor: true) {
            DropdownMenuTrigger(key: "trig", label: "Edit")
            DropdownMenuContent(key: "content") {
                DropdownMenuItem(key: "disabled_first", label: "Undo", disabled: true) {
                    on select => emit picked("undo")
                }
                DropdownMenuSub(key: "sub_live") {
                    DropdownMenuSubTrigger(key: "sub_trig", label: "Share")
                    DropdownMenuSubContent(key: "sub_content") {
                        DropdownMenuItem(key: "sub_copy", label: "Copy link") {
                            on select => emit picked("copy")
                        }
                        DropdownMenuItem(key: "sub_mail", label: "Email") {
                            on select => emit picked("mail")
                        }
                    }
                }
                DropdownMenuItem(key: "sibling_below", label: "Duplicate") {
                    on select => emit picked("dup")
                }
                DropdownMenuSub(key: "sub_disabled", disabled: true) {
                    DropdownMenuSubTrigger(key: "sub_disabled_trig", label: "Restricted")
                    DropdownMenuSubContent(key: "sub_disabled_content") {
                        DropdownMenuItem(key: "sub_disabled_item", label: "Hidden")
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    scene.click(scene.node("trig"));
    let content = scene.node("content");
    let sub_trig = scene.node("sub_trig");
    let sub_content = scene.node("sub_content");
    let disabled_first = scene.node("disabled_first");

    // 1. Initial focus skips disabled first item and lands on Share submenu trigger.
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(scene.tree.focused(), Some(sub_trig));

    // Disabled item can be focused via ArrowUp, but Enter/click/AccessKit are no-ops.
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Up)));
    assert_eq!(scene.tree.focused(), Some(disabled_first));
    scene.dispatch(key_down(KeyCode::Enter));
    scene.click(disabled_first);
    let _ = scene.semantic(disabled_first, SemanticsActions::ACTIVATE);
    assert!(scene.action_names().is_empty());
    assert!(scene.tree.layer_surface(content).is_some());

    // Disabled submenu cannot open via ArrowRight or click.
    let sub_disabled_trig = scene.node("sub_disabled_trig");
    let sub_disabled_content = scene.node("sub_disabled_content");
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), sub_disabled_trig)
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    scene.click(sub_disabled_trig);
    assert!(scene.tree.layer_surface(sub_disabled_content).is_none());

    // 2. Hover Share submenu trigger -> wait 170ms -> submenu opens.
    let sub_trig_bounds = scene.tree.visual_bounds(sub_trig).unwrap();
    let start = [
        sub_trig_bounds.x + sub_trig_bounds.width * 0.5,
        sub_trig_bounds.y + sub_trig_bounds.height * 0.5,
    ];
    scene.move_mouse(start);
    scene.advance(Duration::from_millis(180));
    assert!(
        scene.tree.layer_surface(sub_content).is_some(),
        "hovering DropdownMenuSubTrigger must open submenu after hover delay"
    );

    // 3. Diagonal motion toward SubContent crossing sibling_below stays open via safe corridor!
    let sub_bounds = scene.tree.visual_bounds(sub_content).unwrap();
    let sibling_bounds = scene
        .tree
        .visual_bounds(scene.node("sibling_below"))
        .unwrap();
    let diag_mid = [
        sub_trig_bounds.x + sub_trig_bounds.width - 8.0,
        sibling_bounds.y + sibling_bounds.height * 0.4,
    ];
    let sub_target = [
        sub_bounds.x + sub_bounds.width * 0.5,
        sub_bounds.y + sub_bounds.height * 0.5,
    ];
    scene.move_mouse(diag_mid);
    scene.advance(Duration::from_millis(20));
    assert!(
        scene.tree.layer_surface(sub_content).is_some(),
        "safe corridor must keep submenu open during diagonal motion across sibling item"
    );
    scene.move_mouse(sub_target);
    scene.advance(Duration::from_millis(200));
    assert!(scene.tree.layer_surface(sub_content).is_some());
    assert_eq!(
        scene.wake_demand(),
        WakeDemand::Parked,
        "open menu + submenu must park once settled"
    );

    // 4. Negative control: moving outside the safe corridor onto sibling_below for > 160ms closes submenu!
    let outside_corridor_pt = [
        sibling_bounds.x + 12.0,
        sibling_bounds.y + sibling_bounds.height * 0.65,
    ];
    scene.move_mouse(outside_corridor_pt);
    scene.advance(Duration::from_millis(220));
    assert!(
        scene.tree.layer_surface(sub_content).is_none(),
        "moving outside safe corridor onto sibling for > 160ms must close submenu"
    );
    assert!(scene.tree.layer_surface(content).is_some());

    // 5. Escape with stationary pointer over subtrigger closes submenu and keeps it closed!
    scene.move_mouse(start);
    scene.advance(Duration::from_millis(180));
    assert!(scene.tree.layer_surface(sub_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(
        scene.tree.layer_surface(sub_content).is_none(),
        "Escape must close submenu immediately even with stationary pointer over subtrigger"
    );
    scene.advance(Duration::from_millis(260));
    assert!(
        scene.tree.layer_surface(sub_content).is_none(),
        "stationary pointer over subtrigger must NOT re-open submenu after Escape"
    );

    // Re-open via ArrowRight and click item inside submenu to close entire chain and return to Parked!
    assert!(scene.tree.set_focus_in(scene.mount.root(), sub_trig));
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(scene.tree.layer_surface(sub_content).is_some());
    scene.click(scene.node("sub_copy"));
    assert!(scene.tree.layer_surface(sub_content).is_none());
    assert!(scene.tree.layer_surface(content).is_none());
    assert_eq!(
        scene.action_payloads(),
        vec![("picked".into(), Some(UiValue::from("copy")))]
    );
    scene.advance(Duration::from_millis(500));
    assert_eq!(scene.wake_demand(), WakeDemand::Parked);
}

#[test]
fn compound_context_menu_display_contents_trigger_right_click_touch_keyboard_and_semantic() {
    let source = r#"@fret(1)
import {
    Button,
    ContextMenuCheckboxItem,
    ContextMenuContent,
    ContextMenuGroup,
    ContextMenuItem,
    ContextMenuLabel,
    ContextMenuRadioGroup,
    ContextMenuRadioItem,
    ContextMenuRoot,
    ContextMenuSeparator,
    ContextMenuShortcut,
    ContextMenuSub,
    ContextMenuSubContent,
    ContextMenuSubTrigger,
    ContextMenuTrigger,
} from "@fret_ui/app"

action ctx_action(String)
action child_btn_clicked()

export component Main() {
    state ctx_open: Bool = false
    state prog_open: Bool = false
    state bookmarks: Bool = true
    state person: String = "pedro"
    col(w: 640px, h: 480px, pad: 24px, gap: 16px) {
        ContextMenuRoot(key: "ctx_root", open <=> ctx_open) {
            ContextMenuTrigger(key: "ctx_wrap", attached: true) {
                col(key: "ctx_surface", w: 280px, h: 140px, pad: 12px) {
                    Button(key: "surface_btn", label: "Inner button") {
                        on activate => emit child_btn_clicked()
                    }
                }
            }
            ContextMenuContent(key: "ctx_content") {
                ContextMenuGroup() {
                    ContextMenuItem(key: "ctx_back", label: "Back", inset: true) {
                        on select => emit ctx_action("back")
                        ContextMenuShortcut(chord: "Ctrl+[")
                    }
                    ContextMenuItem(key: "ctx_reload", label: "Reload", inset: true) {
                        on select => emit ctx_action("reload")
                    }
                }
                ContextMenuSub(key: "ctx_sub") {
                    ContextMenuSubTrigger(key: "ctx_sub_trig", label: "More Tools", inset: true)
                    ContextMenuSubContent(key: "ctx_sub_content") {
                        ContextMenuItem(key: "ctx_devtools", label: "DevTools") {
                            on select => emit ctx_action("devtools")
                        }
                    }
                }
                ContextMenuSeparator()
                ContextMenuCheckboxItem(key: "ctx_bm", label: "Show Bookmarks", checked <=> bookmarks)
                ContextMenuSeparator()
                ContextMenuLabel(label: "People", inset: true)
                ContextMenuRadioGroup(value: person) {
                    ContextMenuRadioItem(key: "ctx_pedro", value: "pedro", label: "Pedro") {
                        on select => set person = "pedro"
                    }
                    ContextMenuRadioItem(key: "ctx_colm", value: "colm", label: "Colm") {
                        on select => set person = "colm"
                    }
                }
            }
        }
        // Programmatic open with Display::Contents trigger (no focusable children inside).
        ContextMenuRoot(key: "prog_root", open <=> prog_open) {
            ContextMenuTrigger(key: "prog_wrap", attached: true) {
                frame(key: "prog_box", w: 200px, h: 80px)
            }
            ContextMenuContent(key: "prog_content") {
                ContextMenuItem(key: "prog_item", label: "Inspect")
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    let ctx_wrap = scene.node("ctx_wrap");
    let ctx_surface = scene.node("ctx_surface");
    let surface_btn = scene.button_trigger("surface_btn");
    let ctx_content = scene.node("ctx_content");

    // 1. Display::Contents ContextMenuTrigger suppresses default click on wrapper and never hijacks child Button.
    assert_eq!(
        scene.tree.semantic_node(ctx_wrap).unwrap().role,
        SemanticsRole::Box
    );
    assert!(
        !scene
            .tree
            .semantic_node(ctx_wrap)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    assert!(
        scene
            .tree
            .semantic_node(ctx_surface)
            .unwrap()
            .actions
            .contains(SemanticsActions::SHOW_CONTEXT_MENU)
    );
    scene.click(surface_btn);
    assert!(scene.tree.layer_surface(ctx_content).is_none());
    assert_eq!(scene.action_names(), ["child_btn_clicked"]);

    // 2. Right-click inside attached surface opens ContextMenu at cursor point.
    let surface_rect = scene.tree.visual_bounds(ctx_surface).unwrap();
    let click_pt = [surface_rect.x + 180.0, surface_rect.y + 90.0];
    scene.right_click(click_pt);
    assert!(scene.tree.layer_surface(ctx_content).is_some());
    let panel_rect = scene.tree.visual_bounds(ctx_content).unwrap();
    assert!(
        (panel_rect.x - click_pt[0]).abs() <= 24.0 && (panel_rect.y - click_pt[1]).abs() <= 24.0,
        "right-click context menu must position near {click_pt:?}, got {panel_rect:?}"
    );

    // Exercise submenu & radio inside ContextMenu.
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("ctx_sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ctx_sub_content"))
            .is_some()
    );
    scene.click(scene.node("ctx_devtools"));
    assert!(scene.tree.layer_surface(ctx_content).is_none());
    assert_eq!(
        scene.action_payloads(),
        vec![("ctx_action".into(), Some(UiValue::from("devtools")))]
    );

    // 3. Shift+F10 on child Button opens ContextMenu cleanly.
    assert!(scene.tree.set_focus_in(scene.mount.root(), surface_btn));
    scene.dispatch(key_stroke(
        KeyCode::Function(10),
        Modifiers {
            shift: true,
            ..Default::default()
        },
    ));
    assert!(scene.tree.layer_surface(ctx_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(ctx_content).is_none());

    // 4. ContextMenu key opens ContextMenu cleanly.
    assert!(scene.tree.set_focus_in(scene.mount.root(), surface_btn));
    scene.dispatch(key_down(KeyCode::ContextMenu));
    assert!(scene.tree.layer_surface(ctx_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));

    // 5. AccessKit SHOW_CONTEXT_MENU on plain surface child anchors to real child bounds (not 0x0 wrapper!).
    let prog_box = scene.node("prog_box");
    let prog_content = scene.node("prog_content");
    let box_rect = scene.tree.visual_bounds(prog_box).unwrap();
    assert!(box_rect.width >= 199.0 && box_rect.height >= 79.0);
    let root = scene.mount.root();
    let req = SemanticActionRequest {
        target: prog_box,
        semantics_id: scene.tree.semantics_id(prog_box),
        action: SemanticsActions::SHOW_CONTEXT_MENU,
        numeric: None,
    };
    assert!(scene.base.show_context_menu(
        &mut scene.tree,
        &mut scene.store,
        root,
        SeatId::PRIMARY,
        req
    ));
    scene.flush();
    assert!(scene.tree.layer_surface(prog_content).is_some());
    let prog_panel_rect = scene.tree.visual_bounds(prog_content).unwrap();
    assert!(
        prog_panel_rect.y >= box_rect.y,
        "ContextMenuTrigger(attached: true) must anchor to real child box {box_rect:?}, got {prog_panel_rect:?}"
    );
    scene.dispatch(key_down(KeyCode::Escape));

    // 6. Touch 500ms hold opens ContextMenu at touch point.
    let touch_pt = [surface_rect.x + 200.0, surface_rect.y + 100.0];
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(1), touch_pt));
    scene.advance(Duration::from_millis(520));
    assert!(
        scene.tree.layer_surface(ctx_content).is_some(),
        "touch 500ms hold inside Display::Contents ContextMenuTrigger must open ContextMenu"
    );
}

#[test]
fn compound_menu_rtl_direction_submenu_side_and_typeahead_ignores_shortcuts() {
    let source = r#"@fret(1)
import {
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuShortcut,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

export component Main() {
    state open: Bool = false
    col(w: 640px, h: 480px, pad: 40px, align_x: .start, direction: .rtl) {
        DropdownMenuRoot(key: "rtl_menu", open <=> open, side: .Bottom, align: .Start) {
            DropdownMenuTrigger(key: "rtl_trig", label: "Menu")
            DropdownMenuContent(key: "rtl_content") {
                // Shortcut uses Ctrl+Z; typing "z" must NOT match Alpha!
                DropdownMenuItem(key: "alpha", label: "Alpha") {
                    DropdownMenuShortcut(key: "alpha_kbd", chord: "Ctrl+Z")
                }
                DropdownMenuItem(key: "disabled_beta", label: "Beta", disabled: true)
                // Slot-only item without label prop (name-from-content).
                DropdownMenuItem(key: "slot_gamma") {
                    text("Gamma")
                }
                DropdownMenuSub(key: "rtl_sub") {
                    DropdownMenuSubTrigger(key: "rtl_sub_trig", label: "Zebra Tools")
                    DropdownMenuSubContent(key: "rtl_sub_content") {
                        DropdownMenuItem(key: "rtl_sub_item", label: "Inner")
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    let trig = scene.node("rtl_trig");
    let content = scene.node("rtl_content");
    scene.click(trig);
    assert!(scene.tree.layer_surface(content).is_some());

    // 1. RTL align: .Start aligns popup's right edge with trigger's right edge.
    let trig_rect = scene.tree.visual_bounds(trig).unwrap();
    let panel_rect = scene.tree.visual_bounds(content).unwrap();
    assert!(
        ((panel_rect.x + panel_rect.width) - (trig_rect.x + trig_rect.width)).abs() <= 1.5,
        "RTL align:.Start must align right edges: trigger={trig_rect:?} panel={panel_rect:?}"
    );

    // Shortcut stays physical LTR.
    let kbd = scene.node("alpha_kbd");
    assert_eq!(scene.tree.resolved_layout_direction(kbd), Direction::Ltr);

    // 2. Typeahead: typing "g" matches slot-only "Gamma"; typing "z" skips Alpha's Ctrl+Z shortcut and matches "Zebra Tools"!
    scene.dispatch(InputEvent::TextCommit("g".into()));
    assert_eq!(
        scene.tree.focused(),
        Some(scene.node("slot_gamma")),
        "typeahead must match slot-only item text"
    );
    scene.advance(Duration::from_millis(750));
    scene.dispatch(InputEvent::TextCommit("z".into()));
    assert_eq!(
        scene.tree.focused(),
        Some(scene.node("rtl_sub_trig")),
        "decorative DropdownMenuShortcut must NOT pollute typeahead labels"
    );

    // 3. In RTL, ArrowLeft opens submenu to PlacementSide::Left and ArrowRight closes it.
    let sub_content = scene.node("rtl_sub_content");
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Left)));
    assert!(scene.tree.layer_surface(sub_content).is_some());
    let sub_trig_rect = scene
        .tree
        .visual_bounds(scene.node("rtl_sub_trig"))
        .unwrap();
    let sub_rect = scene.tree.visual_bounds(sub_content).unwrap();
    assert!(
        sub_rect.x < panel_rect.x && sub_rect.x + sub_rect.width <= sub_trig_rect.x + 2.0,
        "RTL submenu must open to the left of parent panel: parent={panel_rect:?} sub_trig={sub_trig_rect:?} sub={sub_rect:?}"
    );
    assert_eq!(
        scene.tree.layer_placement(sub_content).unwrap().side,
        PlacementSide::Left
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(scene.tree.layer_surface(sub_content).is_none());
}

#[test]
fn compound_menus_nested_inside_dialog_and_popover_dismiss_independently_and_stage_context() {
    let source = r#"@fret(1)
import {
    Button,
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRoot,
    ContextMenuTrigger,
    DialogContent,
    DialogHeader,
    DialogRoot,
    DialogTitle,
    DialogTrigger,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
    PopoverContent,
    PopoverRoot,
    PopoverTrigger,
} from "@fret_ui/app"

export component Main() {
    state dlg_open: Bool = false
    state inner_menu_open: Bool = false
    state pop_open: Bool = false
    state pop_inner_ctx_open: Bool = false
    state ctx_open: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 16px) {
        DialogRoot(key: "dlg_root", open <=> dlg_open) {
            DialogTrigger(key: "dlg_trig", label: "Open dialog")
            DialogContent(key: "dlg_content") {
                DialogHeader() {
                    DialogTitle(title: "Settings")
                }
                DropdownMenuRoot(key: "inner_menu", open <=> inner_menu_open) {
                    DropdownMenuTrigger(key: "inner_trig", attached: true) {
                        Button(key: "inner_trig_btn", label: "More actions")
                    }
                    DropdownMenuContent(key: "inner_content") {
                        DropdownMenuItem(key: "inner_item", label: "Reset")
                    }
                }
            }
        }
        row(w: 100%, gap: 260px, align_y: .start) {
            PopoverRoot(key: "pop_root", open <=> pop_open) {
                PopoverTrigger(key: "pop_trig", label: "Open popover")
                PopoverContent(key: "pop_content") {
                    ContextMenuRoot(key: "pop_inner_ctx", open <=> pop_inner_ctx_open) {
                        ContextMenuTrigger(key: "pop_inner_ctx_trig", attached: true) {
                            frame(key: "pop_inner_ctx_zone", w: 180px, h: 64px) {
                                text("Popover body")
                            }
                        }
                        ContextMenuContent(key: "pop_inner_ctx_content") {
                            ContextMenuItem(key: "pop_inner_ctx_item", label: "Inspect inside")
                        }
                    }
                }
            }
            ContextMenuRoot(key: "ctx_root", open <=> ctx_open) {
                ContextMenuTrigger(key: "ctx_trig", attached: true) {
                    frame(key: "ctx_zone", w: 200px, h: 80px)
                }
                ContextMenuContent(key: "ctx_content") {
                    ContextMenuItem(key: "ctx_item", label: "Paste")
                }
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);
    let dlg_content = scene.node("dlg_content");
    let inner_content = scene.node("inner_content");

    // 1. Open Dialog -> open nested DropdownMenu -> Escape closes ONLY inner menu, NOT Dialog!
    scene.click(scene.node("dlg_trig"));
    assert!(scene.tree.layer_surface(dlg_content).is_some());
    scene.click(scene.button_trigger("inner_trig_btn"));
    assert!(scene.tree.layer_surface(inner_content).is_some());

    scene.dispatch(key_down(KeyCode::Escape));
    assert!(
        scene.tree.layer_surface(inner_content).is_none(),
        "Escape must close inner DropdownMenu first"
    );
    assert!(
        scene.tree.layer_surface(dlg_content).is_some(),
        "Escape on inner DropdownMenu must NOT close enclosing Dialog"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(dlg_content).is_none());

    // 2. Genuine nested ContextMenu INSIDE PopoverContent: right-click opens ContextMenu
    //    without dismissing Popover, then first Escape closes ONLY ContextMenu, second closes Popover!
    let pop_content = scene.node("pop_content");
    let pop_inner_ctx_content = scene.node("pop_inner_ctx_content");
    scene.click(scene.node("pop_trig"));
    assert!(scene.tree.layer_surface(pop_content).is_some());
    let inner_zone_pt = center(&scene.tree, scene.node("pop_inner_ctx_zone"));
    scene.right_click(inner_zone_pt);
    assert!(
        scene.tree.layer_surface(pop_inner_ctx_content).is_some(),
        "right-clicking inside PopoverContent must open nested ContextMenu"
    );
    assert!(
        scene.tree.layer_surface(pop_content).is_some(),
        "opening nested ContextMenu inside Popover must keep Popover open"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(
        scene.tree.layer_surface(pop_inner_ctx_content).is_none(),
        "first Escape must close nested ContextMenu"
    );
    assert!(
        scene.tree.layer_surface(pop_content).is_some(),
        "first Escape must keep enclosing Popover open"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(pop_content).is_none());

    // 3. Open Popover -> right-click outside ContextMenuTrigger dismisses Popover and invokes sibling ContextMenu!
    let ctx_content = scene.node("ctx_content");
    scene.click(scene.node("pop_trig"));
    assert!(scene.tree.layer_surface(pop_content).is_some());
    let zone_pt = center(&scene.tree, scene.node("ctx_zone"));
    scene.right_click(zone_pt);
    assert!(
        scene.tree.layer_surface(pop_content).is_none(),
        "right-clicking outside Popover must dismiss Popover"
    );
    assert!(
        scene.tree.layer_surface(ctx_content).is_some(),
        "staged right-click must invoke ContextMenu after Popover dismisses"
    );
}

#[test]
fn compound_menus_source_bundle_parity_and_zero_byte_steady_state_across_ten_closed_menus() {
    let parity_source = r#"@fret(1)
action selected()
component OpenBtn() wraps headless::Button {
    row(key: "open_btn", w: 110px, h: 32px, a11y_label: "Actions") @wire(headless::Button::Trigger) as export part trigger {
        text("Actions")
    }
}
component ActionEntry() wraps headless::MenuItem {
    row(key: "entry_one", w: 160px, h: 28px, a11y_label: "Rename") {
        on select => emit selected()
        text("Rename")
    }
}
component RadioEntry(key_name: String, label: String, init: Bool) wraps headless::MenuItemRadio {
    row(key: key_name, w: 160px, h: 28px, default_value: init, a11y_label: label) {
        text(label)
    }
}
export component Main() {
    col(w: 640px, h: 480px, pad: 24px, gap: 12px) {
        menu(key: "m") {
            row(key: "trig_wrap", display: .contents) @wire(headless::Menu::Trigger) as export part trigger {
                OpenBtn()
            }
            col(key: "panel", w: 180px) @wire(headless::Menu::Content) as export part content {
                ActionEntry()
                col(key: "rg1") @wire(headless::Menu::MenuRadioGroup) as export part menu_radio_group {
                    RadioEntry(key_name: "r1a", label: "Small", init: true)
                    RadioEntry(key_name: "r1b", label: "Large", init: false)
                }
                col(key: "rg2") @wire(headless::Menu::MenuRadioGroup) as export part menu_radio_group {
                    RadioEntry(key_name: "r2a", label: "Asc", init: true)
                    RadioEntry(key_name: "r2b", label: "Desc", init: false)
                }
                menu(key: "sub") {
                    row(key: "sub_trig", w: 160px, h: 28px, a11y_label: "More") @wire(headless::Menu::MenuSubTrigger) as export part menu_sub_trigger {
                        text("More")
                    }
                    col(key: "sub_panel", w: 140px) @wire(headless::Menu::Content) as export part content {
                        ActionEntry()
                    }
                }
            }
        }
    }
}
"#;
    // 1. Source mount vs compiled .fretb bundle parity.
    let (mut s_base, mut s_tree, mut s_store, mut s_mount) =
        mount(parity_source, "Main", DataStore::new());
    flush_raw(&mut s_base, &mut s_tree, &mut s_store, &mut s_mount);
    let s_btn = find_by_key(&s_tree, &s_store, &s_mount, s_mount.root(), "open_btn").unwrap();
    let s_panel = find_by_key(&s_tree, &s_store, &s_mount, s_mount.root(), "panel").unwrap();
    for event in click_events(center(&s_tree, s_btn)) {
        s_base.dispatch(
            &mut s_tree,
            &mut s_store,
            s_mount.root(),
            event,
            Default::default(),
        );
    }
    flush_raw(&mut s_base, &mut s_tree, &mut s_store, &mut s_mount);
    assert!(s_tree.layer_surface(s_panel).is_some());
    let s_r2b = find_by_key(&s_tree, &s_store, &s_mount, s_mount.root(), "r2b").unwrap();
    let s_r1a = find_by_key(&s_tree, &s_store, &s_mount, s_mount.root(), "r1a").unwrap();
    for event in click_events(center(&s_tree, s_r2b)) {
        s_base.dispatch(
            &mut s_tree,
            &mut s_store,
            s_mount.root(),
            event,
            Default::default(),
        );
    }
    flush_raw(&mut s_base, &mut s_tree, &mut s_store, &mut s_mount);
    let s_r1a_checked = s_tree
        .semantic_node(s_r1a)
        .unwrap()
        .flags
        .contains(SemanticsFlags::CHECKED);
    let s_r2b_checked = s_tree
        .semantic_node(s_r2b)
        .unwrap()
        .flags
        .contains(SemanticsFlags::CHECKED);
    assert!(s_r1a_checked && s_r2b_checked);

    let bundle = FretBundle::compile_single_module(parity_source).expect("compile menu bundle");
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_actions(&["selected"])
                .with(|o| o.capture_properties = true),
        )
        .expect("mount menu bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach menu bundle");
    for _ in 0..3 {
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        let _ = b_store.publish_frame(&mut b_tree, [&mut b_mount]).unwrap();
        b_tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        b_base.sync_layout(&mut b_tree);
    }
    let find_bundle =
        |mount: &fret_data::runtime::MountedBundle, tree: &UiTree, store: &DataStore, key: &str| {
            mount
                .live_nodes()
                .find(|&n| {
                    mount
                        .active_property(store, n, "key")
                        .and_then(UiValue::as_str)
                        == Some(key)
                        && tree.kind(n).is_some()
                })
                .unwrap()
        };
    let b_btn = find_bundle(&b_mount, &b_tree, &b_store, "open_btn");
    let b_panel = find_bundle(&b_mount, &b_tree, &b_store, "panel");
    for event in click_events(center(&b_tree, b_btn)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    for _ in 0..3 {
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        let _ = b_store.publish_frame(&mut b_tree, [&mut b_mount]).unwrap();
        b_tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        b_base.sync_layout(&mut b_tree);
    }
    assert!(b_tree.layer_surface(b_panel).is_some());
    let b_r2b = find_bundle(&b_mount, &b_tree, &b_store, "r2b");
    let b_r1a = find_bundle(&b_mount, &b_tree, &b_store, "r1a");
    for event in click_events(center(&b_tree, b_r2b)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    for _ in 0..3 {
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        let _ = b_store.publish_frame(&mut b_tree, [&mut b_mount]).unwrap();
        b_tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        b_base.sync_layout(&mut b_tree);
    }
    assert_eq!(
        b_tree
            .semantic_node(b_r1a)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        s_r1a_checked
    );
    assert_eq!(
        b_tree
            .semantic_node(b_r2b)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        s_r2b_checked
    );

    // 2. 0 B steady-state allocation across 10 closed compound DropdownMenu + ContextMenu instances + Parked.
    let ten_menus_source = r#"@fret(1)
import {
    Button,
    ContextMenuCheckboxItem,
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRadioGroup,
    ContextMenuRadioItem,
    ContextMenuRoot,
    ContextMenuTrigger,
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

component ClosedDropdown(title: String) {
    DropdownMenuRoot() {
        DropdownMenuTrigger(attached: true) {
            Button(label: title, variant: .Outline)
        }
        DropdownMenuContent() {
            DropdownMenuItem(label: "Edit")
            DropdownMenuCheckboxItem(label: "Pin", default_checked: true)
            DropdownMenuRadioGroup::<RowKey>() {
                DropdownMenuRadioItem::<RowKey>(label: "One", default_checked: true)
                DropdownMenuRadioItem::<RowKey>(label: "Two")
            }
            DropdownMenuSub() {
                DropdownMenuSubTrigger(label: "More")
                DropdownMenuSubContent() {
                    DropdownMenuItem(label: "Archive")
                }
            }
        }
    }
}

component ClosedContext(title: String) {
    ContextMenuRoot() {
        ContextMenuTrigger(attached: true) {
            row(w: 110px, h: 32px) { text(title, selectable: false) }
        }
        ContextMenuContent() {
            ContextMenuItem(label: "Copy")
            ContextMenuCheckboxItem(label: "Wrap", default_checked: false)
            ContextMenuRadioGroup::<RowKey>() {
                ContextMenuRadioItem::<RowKey>(label: "A", default_checked: true)
                ContextMenuRadioItem::<RowKey>(label: "B")
            }
        }
    }
}

export component Main() {
    col(w: 640px, h: 480px, pad: 16px, gap: 8px) {
        row(gap: 8px) {
            ClosedDropdown(title: "D1")
            ClosedDropdown(title: "D2")
            ClosedDropdown(title: "D3")
            ClosedDropdown(title: "D4")
            ClosedDropdown(title: "D5")
        }
        row(gap: 8px) {
            ClosedContext(title: "C1")
            ClosedContext(title: "C2")
            ClosedContext(title: "C3")
            ClosedContext(title: "C4")
            ClosedContext(title: "C5")
        }
    }
}
"#;
    let mut scene = AppScene::new(ten_menus_source);
    let root = scene.mount.root();
    // Warm up caches & settle.
    for x in [20.0_f32, 160.0, 320.0] {
        scene.frame += 1;
        scene.now_ns += 16_000_000;
        scene.base.dispatch(
            &mut scene.tree,
            &mut scene.store,
            root,
            PointerPhase::Move([10.0, 0.0]).at(PointerId::Mouse, [x, 30.0]),
            Default::default(),
        );
        let _ = scene.tree.advance_keymap_clock(Duration::from_millis(16));
        scene.base.advance(
            &mut scene.tree,
            &mut scene.store,
            scene.frame,
            Duration::from_millis(16),
        );
        scene.base.sync_layout(&mut scene.tree);
    }
    assert_eq!(scene.wake_demand(), WakeDemand::Parked);

    for round in 0..4 {
        let px = 40.0 + round as f32 * 48.0;
        scene.frame += 1;
        scene.now_ns += 16_000_000;
        let frame = scene.frame;
        let allocs = measure(|| {
            scene.base.dispatch(
                &mut scene.tree,
                &mut scene.store,
                root,
                PointerPhase::Move([12.0, 0.0]).at(PointerId::Mouse, [px, 32.0]),
                Default::default(),
            );
            let _ = scene.tree.advance_keymap_clock(Duration::from_millis(16));
            scene.base.advance(
                &mut scene.tree,
                &mut scene.store,
                frame,
                Duration::from_millis(16),
            );
            scene.base.sync_layout(&mut scene.tree);
        });
        assert_eq!(
            allocs.bytes_total, 0,
            "10 closed compound menus round {round} allocated heap memory: {allocs:?}"
        );
        assert_eq!(allocs.count_total, 0);
        assert_eq!(scene.wake_demand(), WakeDemand::Parked);
    }
}

#[test]
fn compound_menus_default_open_event_relays_delegation_cleanup_and_active_zero_alloc() {
    // 1. T1 + T2: default_open: true (omitted open) + event relays (open_change, dismiss, select)
    //    verified through real @fret_ui/app components in BOTH source and .fretb bundle mounts.
    let relay_source = r#"@fret(1)
import {
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
} from "@fret_ui/app"

action root_open_changed(Bool)
action content_dismissed()
action item_picked()
action check_selected()
action check_changed(Bool)

export component Main() {
    state ctrl_open: Bool = false
    state ctrl_chk: Bool = true
    col(w: 640px, h: 480px, pad: 24px, gap: 12px) {
        DropdownMenuRoot(key: "def_root", default_open: true) {
            DropdownMenuTrigger(key: "def_trig", label: "Uncontrolled")
            DropdownMenuContent(key: "def_content") {
                on dismiss => emit content_dismissed()
                DropdownMenuItem(key: "def_a", label: "Alpha") {
                    on select => emit item_picked()
                }
                DropdownMenuCheckboxItem(key: "def_chk", label: "Pinned", default_checked: true) {
                    on select => emit check_selected()
                }
                DropdownMenuRadioGroup::<RowKey>() {
                    DropdownMenuRadioItem::<RowKey>(key: "def_r1", label: "Compact", default_checked: true)
                    DropdownMenuRadioItem::<RowKey>(key: "def_r2", label: "Cozy")
                }
            }
        }
        DropdownMenuRoot(key: "ctrl_root", open: ctrl_open) {
            on open_change(next) => {
                emit root_open_changed(next)
                set ctrl_open = next
            }
            DropdownMenuTrigger(key: "ctrl_trig", label: "AuthoredControlled")
            DropdownMenuContent(key: "ctrl_content") {
                on dismiss => emit content_dismissed()
                DropdownMenuItem(key: "ctrl_a", label: "Action") {
                    on select => emit item_picked()
                }
                DropdownMenuCheckboxItem(key: "ctrl_chk", label: "Controlled pin", checked: ctrl_chk) {
                    on change(next) => {
                        emit check_changed(next)
                        set ctrl_chk = next
                    }
                }
            }
        }
    }
}
"#;
    // Source mount verification.
    let mut scene = AppScene::new(relay_source);
    let content = scene.node("def_content");
    let chk = scene.node("def_chk");
    let r1 = scene.node("def_r1");
    assert!(
        scene.tree.layer_surface(content).is_some(),
        "DropdownMenuRoot(default_open: true) with omitted open must open on initial mount"
    );
    assert!(
        scene
            .tree
            .semantic_node(chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        "DropdownMenuCheckboxItem(default_checked: true) with omitted checked must start checked"
    );
    assert!(
        scene
            .tree
            .semantic_node(r1)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        "DropdownMenuRadioItem(default_checked: true) with omitted checked must start checked"
    );

    // T13: Active keyboard roving inside an OPEN compound DropdownMenu allocates 0 B in steady state,
    //      moves focus step-by-step, and parks while open!
    let root = scene.mount.root();
    let def_a = scene.node("def_a");
    let def_chk = scene.node("def_chk");
    assert!(scene.tree.set_focus_in(root, def_a));
    // Warm up focus & roving paths once.
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Down)));
    assert_eq!(scene.tree.focused(), Some(def_chk));
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Up)));
    assert_eq!(scene.tree.focused(), Some(def_a));
    assert_eq!(
        scene.wake_demand(),
        WakeDemand::Parked,
        "settled open DropdownMenu must report WakeDemand::Parked"
    );
    let _ = scene.action_names();
    for step in 0..4 {
        let (dir, expected) = if step % 2 == 0 {
            (NavDirection::Down, def_chk)
        } else {
            (NavDirection::Up, def_a)
        };
        scene.frame += 1;
        scene.now_ns += 16_000_000;
        let frame = scene.frame;
        let allocs = measure(|| {
            scene.base.dispatch(
                &mut scene.tree,
                &mut scene.store,
                root,
                key_down(KeyCode::Arrow(dir)),
                Default::default(),
            );
            let _ = scene.tree.advance_keymap_clock(Duration::from_millis(16));
            scene.base.advance(
                &mut scene.tree,
                &mut scene.store,
                frame,
                Duration::from_millis(16),
            );
            scene.base.sync_layout(&mut scene.tree);
        });
        assert_eq!(
            scene.tree.focused(),
            Some(expected),
            "active roving step {step} must actually move focus to expected menu item"
        );
        assert_eq!(
            allocs.bytes_total, 0,
            "active compound menu keyboard roving step {step} allocated heap memory: {allocs:?}"
        );
        assert_eq!(allocs.count_total, 0);
        assert_eq!(scene.wake_demand(), WakeDemand::Parked);
    }

    // Dismiss uncontrolled default_open menu via Escape -> fires content dismiss().
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(content).is_none());
    let payloads = scene.action_payloads();
    assert!(
        payloads.contains(&("content_dismissed".into(), None)),
        "expected content dismiss() relay on Escape, got {payloads:?}"
    );

    // Reopen uncontrolled menu & toggle checkbox -> flips locally and emits select().
    scene.click(scene.node("def_trig"));
    assert!(scene.tree.layer_surface(content).is_some());
    scene.click(chk);
    assert!(
        !scene
            .tree
            .semantic_node(chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    assert!(
        scene
            .action_payloads()
            .contains(&("check_selected".into(), None))
    );
    scene.dispatch(key_down(KeyCode::Escape));
    let _ = scene.action_payloads();

    // T2: One-way AuthoredControlled DropdownMenuRoot fires open_change(true), checkbox change(false), and open_change(false) + dismiss() on Escape!
    let ctrl_trig = scene.node("ctrl_trig");
    let ctrl_content = scene.node("ctrl_content");
    let ctrl_chk = scene.node("ctrl_chk");
    scene.click(ctrl_trig);
    assert!(scene.tree.layer_surface(ctrl_content).is_some());
    assert!(
        scene
            .action_payloads()
            .contains(&("root_open_changed".into(), Some(UiValue::Bool(true))))
    );
    scene.click(ctrl_chk);
    assert!(
        !scene
            .tree
            .semantic_node(ctrl_chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    assert!(
        scene
            .action_payloads()
            .contains(&("check_changed".into(), Some(UiValue::Bool(false))))
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(ctrl_content).is_none());
    let ctrl_payloads = scene.action_payloads();
    assert!(
        ctrl_payloads.contains(&("root_open_changed".into(), Some(UiValue::Bool(false)))),
        "expected root open_change(false) relay on Escape, got {ctrl_payloads:?}"
    );
    assert!(
        ctrl_payloads.contains(&("content_dismissed".into(), None)),
        "expected content dismiss() relay on Escape, got {ctrl_payloads:?}"
    );

    // .fretb bundle parity for default_open + open_change + dismiss + select relays.
    let bundle = app_bundle(relay_source);
    let mut b_base = BaseRuntime::default();
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    b_tree.set_reduced_motion(true);
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_actions(&[
                    "root_open_changed",
                    "content_dismissed",
                    "item_picked",
                    "check_selected",
                    "check_changed",
                ])
                .with(|o| o.capture_properties = true),
        )
        .expect("mount relay menu bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach relay menu bundle");
    let flush_bundle = |base: &mut BaseRuntime,
                        tree: &mut UiTree,
                        store: &mut DataStore,
                        mount: &mut fret_data::runtime::MountedBundle| {
        let mut actions = Vec::new();
        for _ in 0..3 {
            base.flush_bundle(tree, store, mount).unwrap();
            let batch = store.publish_frame(tree, [&mut *mount]).unwrap();
            base.flush_bundle(tree, store, mount).unwrap();
            base.settle_bundle_edits(tree, store, mount, &batch.settlements);
            actions.extend(batch.into_actions());
            tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
            base.sync_layout(tree);
        }
        actions
    };
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let find_bundle =
        |mount: &fret_data::runtime::MountedBundle, tree: &UiTree, store: &DataStore, key: &str| {
            mount
                .live_nodes()
                .find(|&n| {
                    mount
                        .active_property(store, n, "key")
                        .and_then(UiValue::as_str)
                        == Some(key)
                        && tree.kind(n).is_some()
                })
                .unwrap()
        };
    let b_content = find_bundle(&b_mount, &b_tree, &b_store, "def_content");
    let b_chk = find_bundle(&b_mount, &b_tree, &b_store, "def_chk");
    assert!(b_tree.layer_surface(b_content).is_some());
    assert!(
        b_tree
            .semantic_node(b_chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    // Verify checkable activation in .fretb bundle (uncontrolled def_chk AND controlled ctrl_chk).
    for event in click_events(center(&b_tree, b_chk)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let b_chk_actions = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        !b_tree
            .semantic_node(b_chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle uncontrolled CheckboxItem click must uncheck"
    );
    assert!(b_chk_actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, .. }
            if b_store.action_interner().resolve(*action) == Some("check_selected")
    )));
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_mount.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    let b_dismiss_actions = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(b_tree.layer_surface(b_content).is_none());
    let b_dismiss_names: Vec<_> = b_dismiss_actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger { action, .. } => b_store.action_interner().resolve(*action),
            _ => None,
        })
        .collect();
    assert!(b_dismiss_names.contains(&"content_dismissed"));

    // Verify AuthoredControlled open_change(true), ctrl_chk change(false), and open_change(false) relay in .fretb bundle!
    let b_ctrl_trig = find_bundle(&b_mount, &b_tree, &b_store, "ctrl_trig");
    let b_ctrl_content = find_bundle(&b_mount, &b_tree, &b_store, "ctrl_content");
    let b_ctrl_chk = find_bundle(&b_mount, &b_tree, &b_store, "ctrl_chk");
    for event in click_events(center(&b_tree, b_ctrl_trig)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let b_open_actions = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(b_tree.layer_surface(b_ctrl_content).is_some());
    assert!(b_open_actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, payload: Some(UiValue::Bool(true)), .. }
            if b_store.action_interner().resolve(*action) == Some("root_open_changed")
    )));
    for event in click_events(center(&b_tree, b_ctrl_chk)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let b_ctrl_chk_actions = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        !b_tree
            .semantic_node(b_ctrl_chk)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle AuthoredControlled CheckboxItem click must settle unchecked"
    );
    assert!(b_ctrl_chk_actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, payload: Some(UiValue::Bool(false)), .. }
            if b_store.action_interner().resolve(*action) == Some("check_changed")
    )));
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_mount.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    let b_close_actions = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(b_tree.layer_surface(b_ctrl_content).is_none());
    assert!(b_close_actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, payload: Some(UiValue::Bool(false)), .. }
            if b_store.action_interner().resolve(*action) == Some("root_open_changed")
    )));
    assert!(b_close_actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, .. }
            if b_store.action_interner().resolve(*action) == Some("content_dismissed")
    )));

    // 2. T8-T9: Swapping raw child inside Display::Contents ContextMenuTrigger revokes FocusMode
    //    and SHOW_CONTEXT_MENU on the retired raw child and delegates to the newly visible child.
    let swap_source = r#"@fret(1)
import {
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRoot,
    ContextMenuTrigger,
} from "@fret_ui/app"

extern show_first: Bool

export component Main() {
    col(w: 640px, h: 480px, pad: 24px) {
        ContextMenuRoot(key: "swap_ctx") {
            ContextMenuTrigger(key: "swap_wrap", attached: true) {
                col(key: "swap_a", w: 180px, h: 60px, visible: show_first) {
                    text("First")
                }
                col(key: "swap_b", w: 180px, h: 60px, visible: !show_first) {
                    text("Second")
                }
            }
            ContextMenuContent(key: "swap_content") {
                ContextMenuItem(key: "swap_item", label: "Inspect")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let show_first = store.path("show_first");
    assert!(store.set(show_first, UiValue::Bool(true)));
    let mut swap_scene = AppScene::with_options(swap_source, [640.0, 480.0], store);
    let swap_a = swap_scene.node("swap_a");
    let swap_b = swap_scene.node("swap_b");
    assert_eq!(
        swap_scene.tree.focus_mode(swap_a),
        fret_core::FocusMode::All
    );
    assert!(
        swap_scene
            .tree
            .semantic_node(swap_a)
            .unwrap()
            .actions
            .contains(SemanticsActions::SHOW_CONTEXT_MENU)
    );
    assert_eq!(
        swap_scene.tree.focus_mode(swap_b),
        fret_core::FocusMode::None
    );

    // Swap visibility -> swap_a loses delegated FocusMode & SHOW_CONTEXT_MENU; swap_b gains both!
    assert!(swap_scene.store.set(show_first, UiValue::Bool(false)));
    swap_scene.flush();
    assert_eq!(
        swap_scene.tree.focus_mode(swap_a),
        fret_core::FocusMode::None,
        "retired Display::Contents raw child must clear FocusMode::None"
    );
    assert_eq!(
        swap_scene.tree.focus_mode(swap_b),
        fret_core::FocusMode::All
    );
    assert!(
        swap_scene
            .tree
            .semantic_node(swap_b)
            .unwrap()
            .actions
            .contains(SemanticsActions::SHOW_CONTEXT_MENU)
    );
}

#[test]
fn compound_subtrigger_attached_slot_click_corridor_and_hold_button() {
    let source = r#"@fret(1)
import {
    Button,
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRoot,
    ContextMenuSub,
    ContextMenuSubContent,
    ContextMenuSubTrigger,
    ContextMenuTrigger,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
    HoldButton,
} from "@fret_ui/app"

action sub_btn_clicked(String)
action sub_hold_clicked(String)
action leaf_picked(String)

export component Main() {
    state dd_open: Bool = false
    state ctx_open: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 16px) {
        DropdownMenuRoot(key: "dd_root", open <=> dd_open, safe_corridor: true) {
            DropdownMenuTrigger(key: "dd_trig", label: "Dropdown")
            DropdownMenuContent(key: "dd_content") {
                DropdownMenuSub(key: "dd_sub_btn") {
                    DropdownMenuSubTrigger(key: "dd_sub_btn_wrap", attached: true) {
                        Button(key: "dd_inner_btn", label: "Custom Share") {
                            on activate => emit sub_btn_clicked("dd")
                        }
                    }
                    DropdownMenuSubContent(key: "dd_sub_btn_content") {
                        DropdownMenuItem(key: "dd_sub_btn_leaf", label: "Copy") {
                            on select => emit leaf_picked("dd_copy")
                        }
                    }
                }
                DropdownMenuItem(key: "dd_sibling", label: "Below Share")
                DropdownMenuSub(key: "dd_sub_hold") {
                    DropdownMenuSubTrigger(key: "dd_sub_hold_wrap", attached: true) {
                        HoldButton(key: "dd_inner_hold", label: "Hold Export", hold_ms: 120) {
                            on activate => emit sub_hold_clicked("dd")
                        }
                    }
                    DropdownMenuSubContent(key: "dd_sub_hold_content") {
                        DropdownMenuItem(key: "dd_sub_hold_leaf", label: "Export PDF")
                    }
                }
            }
        }
        ContextMenuRoot(key: "ctx_root", open <=> ctx_open, safe_corridor: true) {
            ContextMenuTrigger(key: "ctx_trig", attached: true) {
                frame(key: "ctx_zone", w: 220px, h: 90px) {
                    text("Right click here")
                }
            }
            ContextMenuContent(key: "ctx_content") {
                ContextMenuSub(key: "ctx_sub_btn") {
                    ContextMenuSubTrigger(key: "ctx_sub_btn_wrap", attached: true) {
                        Button(key: "ctx_inner_btn", label: "Context Share") {
                            on activate => emit sub_btn_clicked("ctx")
                        }
                    }
                    ContextMenuSubContent(key: "ctx_sub_btn_content") {
                        ContextMenuItem(key: "ctx_sub_btn_leaf", label: "Link") {
                            on select => emit leaf_picked("ctx_link")
                        }
                    }
                }
                ContextMenuItem(key: "ctx_sibling", label: "Below Context Share")
                ContextMenuSub(key: "ctx_sub_hold") {
                    ContextMenuSubTrigger(key: "ctx_sub_hold_wrap", attached: true) {
                        HoldButton(key: "ctx_inner_hold", label: "Hold Danger", hold_ms: 120) {
                            on activate => emit sub_hold_clicked("ctx")
                        }
                    }
                    ContextMenuSubContent(key: "ctx_sub_hold_content") {
                        ContextMenuItem(key: "ctx_sub_hold_leaf", label: "Purge")
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = AppScene::new(source);

    // 1. DropdownMenuSubTrigger(attached: true): real mouse click, hover safe-corridor, and HoldButton.
    scene.click(scene.node("dd_trig"));
    assert!(scene.tree.layer_surface(scene.node("dd_content")).is_some());

    let dd_inner_btn = scene.button_trigger("dd_inner_btn");
    let dd_sub_btn_content = scene.node("dd_sub_btn_content");
    scene.click(dd_inner_btn);
    assert!(
        scene.tree.layer_surface(dd_sub_btn_content).is_some(),
        "clicking Button inside DropdownMenuSubTrigger(attached: true) must open submenu"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("sub_btn_clicked".into(), Some(UiValue::from("dd")))]
    );

    // Close submenu, move pointer away briefly, then hover wrapped Button -> opens via hover delay + keeps open across diagonal corridor!
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(dd_sub_btn_content).is_none());
    let sib_rect = scene.tree.visual_bounds(scene.node("dd_sibling")).unwrap();
    scene.move_mouse([sib_rect.x + 12.0, sib_rect.y + sib_rect.height * 0.5]);
    let btn_rect = scene.tree.visual_bounds(dd_inner_btn).unwrap();
    scene.move_mouse([
        btn_rect.x + btn_rect.width * 0.5,
        btn_rect.y + btn_rect.height * 0.5,
    ]);
    scene.advance(Duration::from_millis(180));
    assert!(
        scene.tree.layer_surface(dd_sub_btn_content).is_some(),
        "hovering Button inside DropdownMenuSubTrigger(attached: true) must open submenu"
    );
    let sub_rect = scene.tree.visual_bounds(dd_sub_btn_content).unwrap();
    scene.move_mouse([
        btn_rect.x + btn_rect.width - 6.0,
        sib_rect.y + sib_rect.height * 0.4,
    ]);
    scene.advance(Duration::from_millis(20));
    assert!(
        scene.tree.layer_surface(dd_sub_btn_content).is_some(),
        "safe corridor must work for DropdownMenuSubTrigger(attached: true)"
    );
    scene.move_mouse([
        sub_rect.x + sub_rect.width * 0.5,
        sub_rect.y + sub_rect.height * 0.5,
    ]);
    scene.advance(Duration::from_millis(180));
    assert!(scene.tree.layer_surface(dd_sub_btn_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(dd_sub_btn_content).is_none());

    // HoldButton inside DropdownMenuSubTrigger(attached: true): quick click no-op, full hold opens!
    let dd_inner_hold = scene.node("dd_inner_hold");
    let dd_sub_hold_content = scene.node("dd_sub_hold_content");
    scene.click(dd_inner_hold);
    assert!(
        scene.tree.layer_surface(dd_sub_hold_content).is_none(),
        "quick tap on HoldButton inside DropdownMenuSubTrigger(attached: true) must not open"
    );
    assert!(scene.action_payloads().is_empty());
    let hold_pt = center(&scene.tree, dd_inner_hold);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hold_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for _ in 0..4 {
        scene.advance(Duration::from_millis(40));
    }
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    assert!(
        scene.tree.layer_surface(dd_sub_hold_content).is_some(),
        "completing HoldButton hold inside DropdownMenuSubTrigger(attached: true) must open submenu"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("sub_hold_clicked".into(), Some(UiValue::from("dd")))]
    );
    scene.dispatch(key_down(KeyCode::Escape));
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(scene.node("dd_content")).is_none());

    // 2. ContextMenuSubTrigger(attached: true): real mouse click, hover safe-corridor, and HoldButton.
    let ctx_zone_pt = center(&scene.tree, scene.node("ctx_zone"));
    scene.right_click(ctx_zone_pt);
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ctx_content"))
            .is_some()
    );

    let ctx_inner_btn = scene.button_trigger("ctx_inner_btn");
    let ctx_sub_btn_content = scene.node("ctx_sub_btn_content");
    scene.click(ctx_inner_btn);
    assert!(
        scene.tree.layer_surface(ctx_sub_btn_content).is_some(),
        "clicking Button inside ContextMenuSubTrigger(attached: true) must open submenu"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("sub_btn_clicked".into(), Some(UiValue::from("ctx")))]
    );

    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(ctx_sub_btn_content).is_none());
    let ctx_sib_rect = scene.tree.visual_bounds(scene.node("ctx_sibling")).unwrap();
    scene.move_mouse([
        ctx_sib_rect.x + 12.0,
        ctx_sib_rect.y + ctx_sib_rect.height * 0.5,
    ]);
    let ctx_btn_rect = scene.tree.visual_bounds(ctx_inner_btn).unwrap();
    scene.move_mouse([
        ctx_btn_rect.x + ctx_btn_rect.width * 0.5,
        ctx_btn_rect.y + ctx_btn_rect.height * 0.5,
    ]);
    scene.advance(Duration::from_millis(180));
    assert!(
        scene.tree.layer_surface(ctx_sub_btn_content).is_some(),
        "hovering Button inside ContextMenuSubTrigger(attached: true) must open submenu"
    );
    let ctx_sub_rect = scene.tree.visual_bounds(ctx_sub_btn_content).unwrap();
    scene.move_mouse([
        ctx_btn_rect.x + ctx_btn_rect.width - 6.0,
        ctx_sib_rect.y + ctx_sib_rect.height * 0.4,
    ]);
    scene.advance(Duration::from_millis(20));
    assert!(
        scene.tree.layer_surface(ctx_sub_btn_content).is_some(),
        "safe corridor must work for ContextMenuSubTrigger(attached: true)"
    );
    scene.move_mouse([
        ctx_sub_rect.x + ctx_sub_rect.width * 0.5,
        ctx_sub_rect.y + ctx_sub_rect.height * 0.5,
    ]);
    scene.advance(Duration::from_millis(180));
    assert!(scene.tree.layer_surface(ctx_sub_btn_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(ctx_sub_btn_content).is_none());

    let ctx_inner_hold = scene.node("ctx_inner_hold");
    let ctx_sub_hold_content = scene.node("ctx_sub_hold_content");
    scene.click(ctx_inner_hold);
    assert!(scene.tree.layer_surface(ctx_sub_hold_content).is_none());
    assert!(scene.action_payloads().is_empty());
    let ctx_hold_pt = center(&scene.tree, ctx_inner_hold);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, ctx_hold_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, ctx_hold_pt));
    for _ in 0..4 {
        scene.advance(Duration::from_millis(40));
    }
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, ctx_hold_pt));
    assert!(
        scene.tree.layer_surface(ctx_sub_hold_content).is_some(),
        "completing HoldButton hold inside ContextMenuSubTrigger(attached: true) must open submenu"
    );
    assert_eq!(
        scene.action_payloads(),
        vec![("sub_hold_clicked".into(), Some(UiValue::from("ctx")))]
    );
}

#[test]
fn compound_menu_raw_trigger_bidirectional_focusable_and_hidden_inner_failover() {
    let source = r#"@fret(1)
import {
    Button,
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRoot,
    ContextMenuTrigger,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
} from "@fret_ui/app"

extern a_focus: Bool
extern b_focus: Bool
extern show_primary: Bool
extern show_ctx_btn: Bool

export component Main() {
    state raw_open: Bool = false
    state fail_open: Bool = false
    state ctx_open: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 16px) {
        // P1-2: Retained-node bidirectional focusable toggle inside DropdownMenuTrigger(attached: true).
        DropdownMenuRoot(key: "raw_menu", open <=> raw_open) {
            DropdownMenuTrigger(key: "raw_wrap", attached: true) {
                row(key: "raw_a", w: 120px, h: 32px, focusable: a_focus, a11y_label: "Raw A") {
                    text("Raw A")
                }
                row(key: "raw_b", w: 120px, h: 32px, focusable: b_focus, a11y_label: "Raw B") {
                    text("Raw B")
                }
            }
            DropdownMenuContent(key: "raw_content") {
                DropdownMenuItem(key: "raw_item", label: "Raw Item")
            }
        }
        // P2-2: Hidden inner Button TRIGGER part fails over to sibling Button and recovers when visible again.
        DropdownMenuRoot(key: "fail_menu", open <=> fail_open) {
            DropdownMenuTrigger(key: "fail_wrap", attached: true) {
                Button(key: "primary_btn", label: "Primary", visible: show_primary)
                Button(key: "fallback_btn", label: "Fallback")
            }
            DropdownMenuContent(key: "fail_content") {
                DropdownMenuItem(key: "fail_item", label: "Failover Item")
            }
        }
        // P2-2: ContextMenuTrigger skips hidden focusable descendants when delegating FocusMode::All.
        ContextMenuRoot(key: "ctx_menu", open <=> ctx_open) {
            ContextMenuTrigger(key: "ctx_wrap", attached: true) {
                col(key: "ctx_host", w: 200px, h: 72px) {
                    Button(key: "ctx_hidden_btn", label: "Hidden Child", visible: show_ctx_btn)
                    text("Surface")
                }
            }
            ContextMenuContent(key: "ctx_content") {
                ContextMenuItem(key: "ctx_item", label: "Inspect")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let a_focus = store.path("a_focus");
    let b_focus = store.path("b_focus");
    let show_primary = store.path("show_primary");
    let show_ctx_btn = store.path("show_ctx_btn");
    assert!(store.set(a_focus, UiValue::Bool(true)));
    assert!(store.set(b_focus, UiValue::Bool(false)));
    assert!(store.set(show_primary, UiValue::Bool(true)));
    assert!(store.set(show_ctx_btn, UiValue::Bool(false)));

    let mut scene = AppScene::with_options(source, [640.0, 480.0], store);
    let raw_a = scene.node("raw_a");
    let raw_b = scene.node("raw_b");
    let raw_content = scene.node("raw_content");

    // 1. P1-2: raw_a starts as trigger -> toggle A false / B true -> cleanly hands off to raw_b -> toggle back to raw_a!
    assert_eq!(scene.tree.focus_mode(raw_a), FocusMode::All);
    assert_eq!(
        scene.tree.semantic_node(raw_a).unwrap().has_popup,
        Some(HasPopup::Menu)
    );
    assert_eq!(scene.tree.focus_mode(raw_b), FocusMode::None);
    assert_eq!(scene.tree.semantic_node(raw_b).unwrap().has_popup, None);

    assert!(scene.store.set(a_focus, UiValue::Bool(false)));
    assert!(scene.store.set(b_focus, UiValue::Bool(true)));
    scene.flush();
    assert_eq!(
        scene.tree.focus_mode(raw_a),
        FocusMode::None,
        "switching raw_a focusable true->false must revoke delegated FocusMode::All"
    );
    assert_eq!(
        scene.tree.semantic_node(raw_a).unwrap().has_popup,
        None,
        "retired raw_a must revoke HasPopup::Menu"
    );
    assert_eq!(scene.tree.focus_mode(raw_b), FocusMode::All);
    assert_eq!(
        scene.tree.semantic_node(raw_b).unwrap().has_popup,
        Some(HasPopup::Menu)
    );
    scene.click(raw_b);
    assert!(scene.tree.layer_surface(raw_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(raw_content).is_none());

    // Toggle back: raw_a true, raw_b false -> raw_b revokes and raw_a regains ownership!
    assert!(scene.store.set(a_focus, UiValue::Bool(true)));
    assert!(scene.store.set(b_focus, UiValue::Bool(false)));
    scene.flush();
    assert_eq!(scene.tree.focus_mode(raw_b), FocusMode::None);
    assert_eq!(scene.tree.semantic_node(raw_b).unwrap().has_popup, None);
    assert_eq!(scene.tree.focus_mode(raw_a), FocusMode::All);
    assert_eq!(
        scene.tree.semantic_node(raw_a).unwrap().has_popup,
        Some(HasPopup::Menu)
    );

    // 2. P2-2: Hidden inner Button failover & recovery.
    let primary_btn = scene.button_trigger("primary_btn");
    let fallback_btn = scene.button_trigger("fallback_btn");
    let fail_content = scene.node("fail_content");
    assert_eq!(
        scene.tree.semantic_node(primary_btn).unwrap().has_popup,
        Some(HasPopup::Menu)
    );
    assert_eq!(
        scene.tree.semantic_node(fallback_btn).unwrap().has_popup,
        None
    );

    assert!(scene.store.set(show_primary, UiValue::Bool(false)));
    scene.flush();
    assert_eq!(
        scene.tree.semantic_node(fallback_btn).unwrap().has_popup,
        Some(HasPopup::Menu),
        "hiding primary Button trigger must fail over to visible fallback Button"
    );
    scene.click(fallback_btn);
    assert!(scene.tree.layer_surface(fail_content).is_some());
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(fail_content).is_none());

    assert!(scene.store.set(show_primary, UiValue::Bool(true)));
    scene.flush();
    assert_eq!(
        scene.tree.semantic_node(primary_btn).unwrap().has_popup,
        Some(HasPopup::Menu),
        "re-showing primary Button trigger must recover trigger ownership"
    );
    assert_eq!(
        scene.tree.semantic_node(fallback_btn).unwrap().has_popup,
        None
    );

    // 3. P2-2: Hidden focusable descendant inside ContextMenuTrigger(attached: true).
    let ctx_host = scene.node("ctx_host");
    assert_eq!(
        scene.tree.focus_mode(ctx_host),
        FocusMode::All,
        "hidden Button inside ContextMenuTrigger must not suppress FocusMode::All on host surface"
    );
    assert!(
        scene
            .tree
            .semantic_node(ctx_host)
            .unwrap()
            .actions
            .contains(SemanticsActions::SHOW_CONTEXT_MENU)
    );
    assert!(scene.store.set(show_ctx_btn, UiValue::Bool(true)));
    scene.flush();
    assert_eq!(
        scene.tree.focus_mode(ctx_host),
        FocusMode::None,
        "once inner Button becomes visible, container must release delegated FocusMode::All"
    );
}

#[test]
fn compound_menu_trigger_rebind_cancels_hold_and_drag_release_and_readonly_button() {
    let source = r#"@fret(1)
import {
    Button,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
    HoldButton,
} from "@fret_ui/app"

extern hold_str_key: String
extern hold_int_key: Int
extern drag_str_key: String
extern drag_int_key: Int
action hold_fired()
action drag_selected()
action ro_fired()

export component Main() {
    state hold_str_open: Bool = false
    state hold_int_open: Bool = false
    state drag_str_open: Bool = false
    state drag_int_open: Bool = false
    state ro_open: Bool = false
    state bare_open: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 10px) {
        DropdownMenuRoot(key: "hold_str_menu", open <=> hold_str_open) {
            DropdownMenuTrigger(key: "hold_str_wrap", attached: true, item_key: hold_str_key) {
                HoldButton(key: "hold_str_btn", label: "Hold Str Trigger", hold_ms: 140) {
                    on activate => emit hold_fired()
                }
            }
            DropdownMenuContent(key: "hold_str_content") {
                DropdownMenuItem(key: "hold_str_item", label: "Confirm Str")
            }
        }
        DropdownMenuRoot(key: "hold_int_menu", open <=> hold_int_open) {
            DropdownMenuTrigger(key: "hold_int_wrap", attached: true, item_key: hold_int_key) {
                HoldButton(key: "hold_int_btn", label: "Hold Int Trigger", hold_ms: 140) {
                    on activate => emit hold_fired()
                }
            }
            DropdownMenuContent(key: "hold_int_content") {
                DropdownMenuItem(key: "hold_int_item", label: "Confirm Int")
            }
        }
        Button(key: "other_focus_btn", label: "Other Focus")
        DropdownMenuRoot(key: "drag_str_menu", open <=> drag_str_open) {
            DropdownMenuTrigger(key: "drag_str_trig", label: "Drag Str", item_key: drag_str_key)
            DropdownMenuContent(key: "drag_str_content") {
                DropdownMenuItem(key: "drag_str_item", label: "Drag Select Str") {
                    on select => emit drag_selected()
                }
            }
        }
        DropdownMenuRoot(key: "drag_int_menu", open <=> drag_int_open) {
            DropdownMenuTrigger(key: "drag_int_trig", label: "Drag Int", item_key: drag_int_key)
            DropdownMenuContent(key: "drag_int_content") {
                DropdownMenuItem(key: "drag_int_item", label: "Drag Select Int") {
                    on select => emit drag_selected()
                }
            }
        }
        DropdownMenuRoot(key: "ro_menu", open <=> ro_open) {
            DropdownMenuTrigger(key: "ro_wrap", attached: true) {
                Button(key: "ro_btn", label: "Read Only", read_only: true) {
                    on activate => emit ro_fired()
                }
            }
            DropdownMenuContent(key: "ro_content") {
                DropdownMenuItem(key: "ro_item", label: "Blocked")
            }
        }
        DropdownMenuRoot(key: "bare_menu", open <=> bare_open) {
            DropdownMenuTrigger(key: "bare_wrap", attached: true) {
                Button(key: "bare_btn", label: "Bare Writable")
            }
            DropdownMenuContent(key: "bare_content") {
                DropdownMenuItem(key: "bare_item", label: "Allowed")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let hold_str_key = store.path("hold_str_key");
    let hold_int_key = store.path("hold_int_key");
    let drag_str_key = store.path("drag_str_key");
    let drag_int_key = store.path("drag_int_key");
    assert!(store.set(hold_str_key, UiValue::from("a")));
    assert!(store.set(hold_int_key, UiValue::I64(1)));
    assert!(store.set(drag_str_key, UiValue::from("k1")));
    assert!(store.set(drag_int_key, UiValue::I64(1)));
    let mut scene = AppScene::with_options(source, [640.0, 480.0], store);

    let root = scene.mount.root();
    let hold_str_btn = scene.node("hold_str_btn");
    let hold_str_content = scene.node("hold_str_content");
    let hold_str_pt = center(&scene.tree, hold_str_btn);
    let hold_int_btn = scene.node("hold_int_btn");
    let hold_int_content = scene.node("hold_int_content");
    let hold_int_pt = center(&scene.tree, hold_int_btn);

    // 1. P1-3: Pointer hold mid-way -> string wrapper item_key rebind cancels cleanly!
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hold_str_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_str_pt));
    scene.advance(Duration::from_millis(80));
    assert!(scene.store.set(hold_str_key, UiValue::from("b")));
    scene.flush();
    for _ in 0..3 {
        scene.advance(Duration::from_millis(45));
    }
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_str_pt));
    assert!(
        scene.tree.layer_surface(hold_str_content).is_none(),
        "rebinding wrapper string item_key mid-pointer-hold must cancel hold and not open menu"
    );
    assert!(scene.action_names().is_empty());

    // P1-3: Keyboard Space hold mid-way -> numeric item_key rebind (1 -> 2) cancels cleanly!
    assert!(scene.tree.set_focus_in(root, hold_int_btn));
    scene.dispatch(key_down(KeyCode::Space));
    scene.advance(Duration::from_millis(80));
    assert!(scene.store.set(hold_int_key, UiValue::I64(2)));
    scene.flush();
    for _ in 0..3 {
        scene.advance(Duration::from_millis(45));
    }
    scene.dispatch(key_up(KeyCode::Space));
    assert!(
        scene.tree.layer_surface(hold_int_content).is_none(),
        "rebinding wrapper numeric item_key mid-key-hold must cancel hold and not open menu"
    );
    assert!(scene.action_names().is_empty());

    // P1-3: AccessKit confirm hold -> rebinding wrapper item_key cancels before confirm!
    assert!(
        scene
            .semantic(hold_int_btn, SemanticsActions::ACTIVATE)
            .handled
    );
    for _ in 0..4 {
        scene.advance(Duration::from_millis(45));
    }
    assert!(scene.store.set(hold_int_key, UiValue::I64(3)));
    scene.flush();
    let _ = scene.semantic(hold_int_btn, SemanticsActions::ACTIVATE);
    assert!(
        scene.tree.layer_surface(hold_int_content).is_none(),
        "rebinding wrapper item_key before AccessKit confirm must cancel old hold"
    );
    assert!(scene.action_names().is_empty());
    scene.advance(Duration::from_millis(400));

    // P1-3: Decay/resume path -> rebinding wrapper item_key during decay cancels residual progress!
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hold_int_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_int_pt));
    scene.advance(Duration::from_millis(100));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_int_pt));
    scene.advance(Duration::from_millis(20));
    assert!(scene.store.set(hold_int_key, UiValue::I64(4)));
    scene.flush();
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_int_pt));
    scene.advance(Duration::from_millis(70));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_int_pt));
    assert!(
        scene.tree.layer_surface(hold_int_content).is_none(),
        "rebinding wrapper item_key during decay must cancel old hold progress before resume"
    );
    assert!(scene.action_names().is_empty());
    scene.advance(Duration::from_millis(400));

    // 2. P2-3: Layout-phase hold cancellation via programmatic focus shift preserves menu trigger projection!
    assert!(scene.tree.set_focus_in(root, hold_int_btn));
    scene.dispatch(key_down(KeyCode::Space));
    scene.advance(Duration::from_millis(60));
    let other_btn = scene.button_trigger("other_focus_btn");
    assert!(scene.tree.set_focus_in(root, other_btn));
    scene.flush();
    scene.dispatch(key_up(KeyCode::Space));
    let hold_sem = scene.tree.semantic_node(hold_int_btn).unwrap();
    assert_eq!(
        hold_sem.has_popup,
        Some(HasPopup::Menu),
        "layout-phase hold cancellation must preserve HasPopup::Menu on wrapped HoldButton"
    );
    assert_eq!(hold_sem.controls, [hold_int_content]);
    assert!(scene.tree.set_focus_in(root, hold_int_btn));
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Down)));
    assert!(
        scene.tree.layer_surface(hold_int_content).is_some(),
        "ArrowDown must still open menu after layout-phase hold cancellation"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(hold_int_content).is_none());

    // 3. P1-4: Press -> drag -> release baseline works, while string OR numeric item_key rebind cancels MenuBarPress!
    let drag_str_trig = scene.node("drag_str_trig");
    let drag_str_content = scene.node("drag_str_content");
    let drag_str_item = scene.node("drag_str_item");
    let str_trig_pt = center(&scene.tree, drag_str_trig);

    // Baseline (no rebind): press on trigger -> drag to item -> release activates item!
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, str_trig_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, str_trig_pt));
    assert!(scene.tree.layer_surface(drag_str_content).is_some());
    let str_item_pt = center(&scene.tree, drag_str_item);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, str_item_pt));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, str_item_pt));
    assert_eq!(scene.action_names(), ["drag_selected"]);
    assert!(scene.tree.layer_surface(drag_str_content).is_none());

    // String item_key rebind mid-drag cancels MenuBarPress release!
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, str_trig_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, str_trig_pt));
    assert!(scene.tree.layer_surface(drag_str_content).is_some());
    assert!(scene.store.set(drag_str_key, UiValue::from("k2")));
    scene.flush();
    let str_item_pt = center(&scene.tree, drag_str_item);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, str_item_pt));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, str_item_pt));
    assert!(
        scene.action_names().is_empty(),
        "string item_key rebind mid-drag must cancel MenuBarPress drag-release activation"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(drag_str_content).is_none());

    // Numeric item_key rebind (1 -> 2) mid-drag cancels MenuBarPress release!
    let drag_int_trig = scene.node("drag_int_trig");
    let drag_int_content = scene.node("drag_int_content");
    let drag_int_item = scene.node("drag_int_item");
    let int_trig_pt = center(&scene.tree, drag_int_trig);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, int_trig_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, int_trig_pt));
    assert!(scene.tree.layer_surface(drag_int_content).is_some());
    assert!(scene.store.set(drag_int_key, UiValue::I64(2)));
    scene.flush();
    let int_item_pt = center(&scene.tree, drag_int_item);
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, int_item_pt));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, int_item_pt));
    assert!(
        scene.action_names().is_empty(),
        "numeric item_key rebind (1 -> 2) mid-drag must cancel MenuBarPress drag-release activation"
    );
    scene.dispatch(key_down(KeyCode::Escape));

    // 4. P2-4: READ_ONLY wrapped Button rejects press AND does not toggle menu; writable listener-less Button toggles cleanly!
    let ro_btn = scene.button_trigger("ro_btn");
    let ro_content = scene.node("ro_content");
    assert!(
        !scene
            .tree
            .semantic_node(ro_btn)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "read_only wrapped Button menu trigger must withhold ACTIVATE"
    );
    scene.click(ro_btn);
    assert!(scene.tree.layer_surface(ro_content).is_none());
    assert!(scene.action_names().is_empty());
    assert!(scene.tree.set_focus_in(root, ro_btn));
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(scene.tree.layer_surface(ro_content).is_none());
    assert!(scene.action_names().is_empty());

    let bare_btn = scene.button_trigger("bare_btn");
    let bare_content = scene.node("bare_content");
    assert!(
        scene
            .tree
            .semantic_node(bare_btn)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "writable listener-less wrapped Button menu trigger must expose ACTIVATE"
    );
    scene.click(bare_btn);
    assert!(scene.tree.layer_surface(bare_content).is_some());
    scene.click(bare_btn);
    assert!(scene.tree.layer_surface(bare_content).is_none());
}

#[test]
fn compound_menu_controlled_radio_group_lifecycle_isolation_and_row_keys() {
    let source = r#"@fret(1)
import {
    ContextMenuContent,
    ContextMenuRadioGroup,
    ContextMenuRadioItem,
    ContextMenuRoot,
    ContextMenuSub,
    ContextMenuSubContent,
    ContextMenuSubTrigger,
    ContextMenuTrigger,
    DropdownMenuContent,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

extern host_val: String?
extern int_val: Int?
extern u64_val: RowKey?
extern u64_a: RowKey
extern u64_b: RowKey
action radio_req(String)
action int_req(Int)
action u64_req(String)

export component Main() {
    state open_ctrl: Bool = false
    state open_iso: Bool = false
    state open_ctx: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 12px) {
        // P1-5 & P2-9: Controlled group-level RadioItem (String + Int) with close_on_select: true.
        DropdownMenuRoot(key: "ctrl_menu", open <=> open_ctrl) {
            DropdownMenuTrigger(key: "ctrl_trig", label: "Controlled Radio")
            DropdownMenuContent(key: "ctrl_content") {
                DropdownMenuRadioGroup(key: "ctrl_rg", value: host_val) {
                    DropdownMenuRadioItem(key: "r_one", value: "one", label: "One", close_on_select: true) {
                        on select => emit radio_req("one")
                    }
                    DropdownMenuRadioItem(key: "r_two", value: "two", label: "Two", close_on_select: true) {
                        on select => emit radio_req("two")
                    }
                    DropdownMenuRadioItem(key: "r_three", value: "three", label: "Three", close_on_select: true) {
                        on select => emit radio_req("three")
                    }
                    DropdownMenuRadioItem(key: "r_ro", value: "ro", label: "ReadOnly", close_on_select: true)
                }
                DropdownMenuRadioGroup(key: "int_rg", value: int_val) {
                    DropdownMenuRadioItem(key: "ri_1", value: 1, label: "Int 1") {
                        on select => emit int_req(1)
                    }
                    DropdownMenuRadioItem(key: "ri_2", value: 2, label: "Int 2") {
                        on select => emit int_req(2)
                    }
                }
            }
        }
        // P1-6: Outer RadioGroup must NEVER leak across DropdownMenuSub boundary!
        DropdownMenuRoot(key: "iso_menu", open <=> open_iso) {
            DropdownMenuTrigger(key: "iso_trig", label: "Isolation")
            DropdownMenuContent(key: "iso_content") {
                DropdownMenuRadioGroup(key: "outer_rg", value: "shared") {
                    DropdownMenuRadioItem(key: "outer_shared", value: "shared", label: "Outer Shared") {
                        on select => emit radio_req("outer_shared")
                    }
                    DropdownMenuSub(key: "iso_sub") {
                        DropdownMenuSubTrigger(key: "iso_sub_trig", label: "Nested Sub")
                        DropdownMenuSubContent(key: "iso_sub_content") {
                            DropdownMenuRadioItem(key: "sub_same", value: "shared", label: "Sub Same")
                            DropdownMenuRadioItem(key: "sub_diff", value: "other", label: "Sub Diff", default_checked: true)
                        }
                    }
                }
            }
        }
        // P1-6 & P2-9: ContextMenuRadioGroup with u64 RowKey + ContextMenuSub boundary reset!
        ContextMenuRoot(key: "ctx_menu", open <=> open_ctx) {
            ContextMenuTrigger(key: "ctx_trig", attached: true) {
                frame(key: "ctx_zone", w: 200px, h: 72px) {
                    text("Context Zone")
                }
            }
            ContextMenuContent(key: "ctx_content") {
                ContextMenuRadioGroup(key: "u64_rg", value: u64_val) {
                    ContextMenuRadioItem(key: "u64_item_a", value: u64_a, label: "U64 A") {
                        on select => emit u64_req("a")
                    }
                    ContextMenuRadioItem(key: "u64_item_b", value: u64_b, label: "U64 B") {
                        on select => emit u64_req("b")
                    }
                    ContextMenuSub(key: "ctx_iso_sub") {
                        ContextMenuSubTrigger(key: "ctx_iso_sub_trig", label: "Ctx Sub")
                        ContextMenuSubContent(key: "ctx_iso_sub_content") {
                            ContextMenuRadioItem(key: "ctx_sub_same", value: u64_a, label: "Ctx Sub Same")
                            ContextMenuRadioItem(key: "ctx_sub_diff", value: "other", label: "Ctx Sub Diff", default_checked: true)
                        }
                    }
                }
            }
        }
    }
}
"#;
    let init_store = || {
        let mut store = DataStore::new();
        let host_p = store.path("host_val");
        let int_p = store.path("int_val");
        let u64_a_p = store.path("u64_a");
        let u64_b_p = store.path("u64_b");
        let u64_val_p = store.path("u64_val");
        assert!(store.set(host_p, UiValue::from("one")));
        assert!(store.set(int_p, UiValue::I64(1)));
        assert!(store.set(u64_a_p, UiValue::U64(42_000_000_001)));
        assert!(store.set(u64_b_p, UiValue::U64(42_000_000_002)));
        assert!(store.set(u64_val_p, UiValue::U64(42_000_000_001)));
        store
    };

    let mut scene = AppScene::with_options(source, [640.0, 480.0], init_store());
    let host_val = scene.store.path("host_val");
    let int_val = scene.store.path("int_val");
    let u64_val = scene.store.path("u64_val");
    let is_checked = |scene: &AppScene, key: &str| {
        scene
            .tree
            .semantic_node(scene.node(key))
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED)
    };

    // 1. P1-5: Open controlled radio menu & verify read-only item has no writable port.
    scene.click(scene.node("ctrl_trig"));
    let ctrl_content = scene.node("ctrl_content");
    assert!(scene.tree.layer_surface(ctrl_content).is_some());
    assert!(is_checked(&scene, "r_one"));
    assert!(!is_checked(&scene, "r_two"));
    let r_ro_id = scene.base.control(scene.node("r_ro")).unwrap();
    assert!(
        matches!(
            scene.base.state(r_ro_id).unwrap().port(),
            fret_base::ValuePort::Controlled { .. }
        ),
        "controlled RadioItem without on select / on change must be read-only ValuePort::Controlled"
    );
    scene.click(scene.node("r_ro"));
    assert!(!is_checked(&scene, "r_ro"));
    assert!(scene.tree.layer_surface(ctrl_content).is_some());

    // Host reject/veto: click r_two -> pending receipt -> host rejects via WriteOutcome::Rejected ->
    // 0 ValueChanged deltas, stays unchecked, menu stays open!
    let _ = scene.base.take_delta();
    let r_two_id = scene.base.control(scene.node("r_two")).unwrap();
    scene.click(scene.node("r_two"));
    assert_eq!(
        scene.action_payloads(),
        vec![("radio_req".into(), Some(UiValue::from("two")))]
    );
    let pending_reject = scene
        .base
        .state(r_two_id)
        .unwrap()
        .edit_key()
        .expect("controlled RadioItem click must open pending receipt");
    assert!(scene.base.acknowledge_write(
        &mut scene.tree,
        &mut scene.store,
        pending_reject,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Vetoed by host".into(),
        }),
    ));
    scene.flush();
    let reject_delta = scene.base.take_delta();
    assert!(
        !reject_delta.ports.iter().any(|delta| matches!(
            delta,
            PortDelta::ValueChanged { control, .. } if *control == r_two_id
        )),
        "host-rejected controlled RadioItem must emit zero PortDelta::ValueChanged, got {:?}",
        reject_delta.ports
    );
    assert!(!is_checked(&scene, "r_two"));
    assert!(is_checked(&scene, "r_one"));
    assert!(
        scene.tree.layer_surface(ctrl_content).is_some(),
        "host-rejected controlled RadioItem must NOT close menu"
    );

    // Retry accept: click r_two again -> host accepts -> r_two settles checked, ValueChanged emits once, menu closes!
    scene.click(scene.node("r_two"));
    assert_eq!(
        scene.action_payloads(),
        vec![("radio_req".into(), Some(UiValue::from("two")))]
    );
    assert!(scene.store.set(host_val, UiValue::from("two")));
    scene.flush();
    let accept_delta = scene.base.take_delta();
    assert!(
        accept_delta.ports.iter().any(|delta| matches!(
            delta,
            PortDelta::ValueChanged {
                control,
                current: UiValue::Bool(true),
                ..
            } if *control == r_two_id
        )),
        "accepted controlled RadioItem must emit PortDelta::ValueChanged(true)"
    );
    assert!(is_checked(&scene, "r_two"));
    assert!(!is_checked(&scene, "r_one"));
    assert!(
        scene.tree.layer_surface(ctrl_content).is_none(),
        "accepted controlled RadioItem with close_on_select: true must close menu"
    );

    // Delayed receipt: reopen -> click r_three -> flush 1 frame before host updates -> then host updates -> settles & closes!
    scene.click(scene.node("ctrl_trig"));
    assert!(scene.tree.layer_surface(ctrl_content).is_some());
    scene.click(scene.node("r_three"));
    assert_eq!(
        scene.action_payloads(),
        vec![("radio_req".into(), Some(UiValue::from("three")))]
    );
    scene.flush();
    assert!(
        scene.tree.layer_surface(ctrl_content).is_some(),
        "menu must wait for delayed host receipt before closing"
    );
    assert!(scene.store.set(host_val, UiValue::from("three")));
    scene.flush();
    assert!(is_checked(&scene, "r_three"));
    assert!(!is_checked(&scene, "r_two"));
    assert!(scene.tree.layer_surface(ctrl_content).is_none());

    // External correction while pending: reopen -> click r_one, host externally sets "two" instead -> r_two checked!
    scene.click(scene.node("ctrl_trig"));
    assert!(scene.tree.layer_surface(ctrl_content).is_some());
    scene.click(scene.node("r_one"));
    assert_eq!(
        scene.action_payloads(),
        vec![("radio_req".into(), Some(UiValue::from("one")))]
    );
    assert!(scene.store.set(host_val, UiValue::from("two")));
    scene.flush();
    assert!(is_checked(&scene, "r_two"));
    assert!(!is_checked(&scene, "r_one"));

    // P2-9: Int RowKey in DropdownMenuRadioGroup.
    assert!(is_checked(&scene, "ri_1"));
    assert!(!is_checked(&scene, "ri_2"));
    scene.click(scene.node("ri_2"));
    assert_eq!(
        scene.action_payloads(),
        vec![("int_req".into(), Some(UiValue::I64(2)))]
    );
    assert!(scene.store.set(int_val, UiValue::I64(2)));
    scene.flush();
    assert!(is_checked(&scene, "ri_2"));
    assert!(!is_checked(&scene, "ri_1"));
    scene.dispatch(key_down(KeyCode::Escape));

    // 2. P1-6: DropdownMenuSub resets outer RadioGroup context (both same-value and different-value items)!
    scene.click(scene.node("iso_trig"));
    assert!(is_checked(&scene, "outer_shared"));
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("iso_sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("iso_sub_content"))
            .is_some()
    );
    assert!(
        !is_checked(&scene, "sub_same"),
        "outer RadioGroup(value: \"shared\") must NOT leak into nested DropdownMenuSub same-value RadioItem"
    );
    assert!(
        is_checked(&scene, "sub_diff"),
        "nested DropdownMenuSub RadioItem must honor its own default_checked without outer RadioGroup interference"
    );
    scene.click(scene.node("sub_same"));
    assert!(is_checked(&scene, "sub_same"));
    assert!(!is_checked(&scene, "sub_diff"));
    assert!(is_checked(&scene, "outer_shared"));
    scene.dispatch(key_down(KeyCode::Escape));
    scene.dispatch(key_down(KeyCode::Escape));

    // 3. P1-6 & P2-9: ContextMenuRadioGroup with u64 RowKey + ContextMenuSub boundary reset!
    scene.right_click(center(&scene.tree, scene.node("ctx_zone")));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ctx_content"))
            .is_some()
    );
    assert!(is_checked(&scene, "u64_item_a"));
    assert!(!is_checked(&scene, "u64_item_b"));
    scene.click(scene.node("u64_item_b"));
    assert_eq!(
        scene.action_payloads(),
        vec![("u64_req".into(), Some(UiValue::from("b")))]
    );
    assert!(scene.store.set(u64_val, UiValue::U64(42_000_000_002)));
    scene.flush();
    assert!(is_checked(&scene, "u64_item_b"));
    assert!(!is_checked(&scene, "u64_item_a"));

    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("ctx_iso_sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ctx_iso_sub_content"))
            .is_some()
    );
    assert!(
        !is_checked(&scene, "ctx_sub_same"),
        "outer ContextMenuRadioGroup must NOT leak into nested ContextMenuSub"
    );
    assert!(is_checked(&scene, "ctx_sub_diff"));
    scene.dispatch(key_down(KeyCode::Escape));
    scene.dispatch(key_down(KeyCode::Escape));

    // 4. P1-5 & P2-9 .fretb bundle parity (capture_properties: false!): controlled reject -> retry accept + Int & u64 RowKeys!
    let bundle = app_bundle(source);
    let mut b_base = BaseRuntime::default();
    let mut b_tree = UiTree::new();
    let mut b_store = init_store();
    let b_externs = [
        b_store.path("host_val"),
        b_store.path("int_val"),
        b_store.path("u64_val"),
        b_store.path("u64_a"),
        b_store.path("u64_b"),
    ];
    b_tree.set_reduced_motion(true);
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_extern_paths(&b_externs)
                .with_actions(&["radio_req", "int_req", "u64_req"]),
        )
        .expect("mount controlled radio bundle with capture_properties=false");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach controlled radio bundle");
    let flush_bundle = |base: &mut BaseRuntime,
                        tree: &mut UiTree,
                        store: &mut DataStore,
                        mount: &mut fret_data::runtime::MountedBundle| {
        let mut actions = Vec::new();
        for _ in 0..3 {
            base.flush_bundle(tree, store, mount).unwrap();
            let batch = store.publish_frame(tree, [&mut *mount]).unwrap();
            base.flush_bundle(tree, store, mount).unwrap();
            base.settle_bundle_edits(tree, store, mount, &batch.settlements);
            actions.extend(batch.into_actions());
            tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
            base.sync_layout(tree);
        }
        actions
    };
    let find_by_role_label = |mount: &fret_data::runtime::MountedBundle,
                              tree: &UiTree,
                              role: SemanticsRole,
                              label: &str| {
        mount
            .live_nodes()
            .find(|&n| {
                tree.semantic_node(n)
                    .is_some_and(|s| s.role == role && s.label.as_deref() == Some(label))
            })
            .unwrap_or_else(|| panic!("missing bundle node `{label}` with role {role:?}"))
    };
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let b_trig = find_by_role_label(&b_mount, &b_tree, SemanticsRole::Button, "Controlled Radio");
    for event in click_events(center(&b_tree, b_trig)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
        let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    }
    let b_r_one = find_by_role_label(&b_mount, &b_tree, SemanticsRole::MenuItemRadio, "One");
    let b_r_two = find_by_role_label(&b_mount, &b_tree, SemanticsRole::MenuItemRadio, "Two");
    let b_ri_2 = find_by_role_label(&b_mount, &b_tree, SemanticsRole::MenuItemRadio, "Int 2");
    assert!(
        b_tree
            .semantic_node(b_r_one)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle initial String controlled RadioItem must start checked"
    );
    // Reject on bundle (host vetoes via WriteOutcome::Rejected), then retry accept!
    let b_r_two_id = b_base.control(b_r_two).unwrap();
    for event in click_events(center(&b_tree, b_r_two)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let b_pending = b_base
        .state(b_r_two_id)
        .unwrap()
        .edit_key()
        .expect("bundle controlled RadioItem click must open pending receipt");
    assert!(b_base.acknowledge_write(
        &mut b_tree,
        &mut b_store,
        b_pending,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Vetoed in bundle".into(),
        }),
    ));
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        !b_tree
            .semantic_node(b_r_two)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle rejected controlled RadioItem must remain unchecked"
    );
    // Retry accept on bundle + Int RowKey check.
    for event in click_events(center(&b_tree, b_ri_2)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let b_int_val = b_store.path("int_val");
    assert!(b_store.set(b_int_val, UiValue::I64(2)));
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        b_tree
            .semantic_node(b_ri_2)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle Int RowKey RadioItem must settle checked"
    );
    for event in click_events(center(&b_tree, b_r_two)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
    }
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let b_host_val = b_store.path("host_val");
    assert!(b_store.set(b_host_val, UiValue::from("two")));
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        b_tree
            .semantic_node(b_r_two)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle retry-accepted controlled RadioItem must settle checked"
    );
    // u64 RowKey on .fretb bundle via ContextMenu.
    let b_ctx_zone = b_mount
        .live_nodes()
        .find(|&n| {
            b_tree
                .semantic_node(n)
                .is_some_and(|s| s.actions.contains(SemanticsActions::SHOW_CONTEXT_MENU))
        })
        .expect("missing ContextMenu zone in bundle");
    let ctx_pt = center(&b_tree, b_ctx_zone);
    for event in [
        PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, ctx_pt),
        PointerPhase::Down(PointerButton::Secondary).at(PointerId::Mouse, ctx_pt),
        PointerPhase::Up(PointerButton::Secondary).at(PointerId::Mouse, ctx_pt),
    ] {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
        let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    }
    let b_u64_a = find_by_role_label(&b_mount, &b_tree, SemanticsRole::MenuItemRadio, "U64 A");
    let b_u64_b = find_by_role_label(&b_mount, &b_tree, SemanticsRole::MenuItemRadio, "U64 B");
    assert!(
        b_tree
            .semantic_node(b_u64_a)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle initial u64 RowKey RadioItem must start checked"
    );
    for event in click_events(center(&b_tree, b_u64_b)) {
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_mount.root(),
            event,
            Default::default(),
        );
        let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    }
    let b_u64_val = b_store.path("u64_val");
    assert!(b_store.set(b_u64_val, UiValue::U64(42_000_000_002)));
    let _ = flush_bundle(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert!(
        b_tree
            .semantic_node(b_u64_b)
            .unwrap()
            .flags
            .contains(SemanticsFlags::CHECKED),
        ".fretb bundle u64 RowKey RadioItem must settle checked"
    );
}

#[test]
fn compound_menu_root_sub_select_dismiss_routing_and_trigger_open_event() {
    let source = r#"@fret(1)
import {
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuRoot,
    ContextMenuSub,
    ContextMenuSubContent,
    ContextMenuSubTrigger,
    ContextMenuTrigger,
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

extern del_root_open: Bool
extern del_both_open: Bool
action ev(String)

export component Main() {
    state r_only_open: Bool = false
    state both_open: Bool = false
    state ctx_open: Bool = false
    state trig_open_state: Bool = false
    col(w: 640px, h: 480px, pad: 24px, gap: 10px) {
        // 1. Root/Sub-only listeners (none on Content or Item).
        DropdownMenuRoot(key: "ro_root", open <=> r_only_open) {
            on select => emit ev("root_sel")
            on dismiss => emit ev("root_dis")
            DropdownMenuTrigger(key: "ro_trig", label: "Root Only")
            DropdownMenuContent(key: "ro_content") {
                DropdownMenuItem(key: "ro_item", label: "Root Item", close_on_select: false)
                DropdownMenuCheckboxItem(key: "ro_chk", label: "Root Check")
                DropdownMenuRadioGroup::<RowKey>() {
                    DropdownMenuRadioItem::<RowKey>(key: "ro_rad", label: "Root Radio")
                }
                DropdownMenuSub(key: "ro_sub") {
                    on select => emit ev("sub_sel")
                    on dismiss => emit ev("sub_dis")
                    DropdownMenuSubTrigger(key: "ro_sub_trig", label: "Sub")
                    DropdownMenuSubContent(key: "ro_sub_content") {
                        DropdownMenuItem(key: "ro_sub_item", label: "Sub Item", close_on_select: false)
                    }
                }
            }
        }
        // 2. Both Root AND Content/Item attached -> each fires ONCE (no double-fire).
        DropdownMenuRoot(key: "both_root", open <=> both_open) {
            on select => emit ev("both_root_sel")
            on dismiss => emit ev("both_root_dis")
            DropdownMenuTrigger(key: "both_trig", label: "Both")
            DropdownMenuContent(key: "both_content") {
                on dismiss => emit ev("both_content_dis")
                DropdownMenuItem(key: "both_item", label: "Both Item", close_on_select: false) {
                    on select => emit ev("both_item_sel")
                }
            }
        }
        // 3. ContextMenuRoot + ContextMenuSub root/sub-only listeners.
        ContextMenuRoot(key: "ctx_root", open <=> ctx_open) {
            on select => emit ev("ctx_root_sel")
            on dismiss => emit ev("ctx_root_dis")
            ContextMenuTrigger(key: "ctx_trig", attached: true) {
                frame(key: "ctx_zone", w: 180px, h: 48px) { text("Ctx") }
            }
            ContextMenuContent(key: "ctx_content") {
                ContextMenuItem(key: "ctx_item", label: "Ctx Item", close_on_select: false)
                ContextMenuSub(key: "ctx_sub") {
                    on select => emit ev("ctx_sub_sel")
                    on dismiss => emit ev("ctx_sub_dis")
                    ContextMenuSubTrigger(key: "ctx_sub_trig", label: "Ctx Sub")
                    ContextMenuSubContent(key: "ctx_sub_content") {
                        ContextMenuItem(key: "ctx_sub_item", label: "Ctx Sub Item", close_on_select: false)
                    }
                }
            }
        }
        // 4. Delegated dismiss (read-only open prop): Root-only vs Both-attached.
        DropdownMenuRoot(key: "del_root", open: del_root_open) {
            on dismiss => emit ev("del_root_dis")
            DropdownMenuTrigger(key: "del_root_trig", label: "Del Root")
            DropdownMenuContent(key: "del_root_content") {
                DropdownMenuItem(key: "del_root_item", label: "A")
            }
        }
        DropdownMenuRoot(key: "del_both", open: del_both_open) {
            on dismiss => emit ev("del_both_root_dis")
            DropdownMenuTrigger(key: "del_both_trig", label: "Del Both")
            DropdownMenuContent(key: "del_both_content") {
                on dismiss => emit ev("del_both_content_dis")
                DropdownMenuItem(key: "del_both_item", label: "B")
            }
        }
        // 5. P2-5: Standalone DropdownMenuTrigger event open() fires ONCE on open (all input modes) and NEVER on close.
        DropdownMenuRoot(key: "open_ev_root", open <=> trig_open_state) {
            DropdownMenuTrigger(key: "open_ev_trig", label: "Open Event") {
                on open => emit ev("trig_open")
            }
            DropdownMenuContent(key: "open_ev_content") {
                DropdownMenuItem(key: "open_ev_item", label: "Item")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let del_root_open = store.path("del_root_open");
    let del_both_open = store.path("del_both_open");
    assert!(store.set(del_root_open, UiValue::Bool(false)));
    assert!(store.set(del_both_open, UiValue::Bool(false)));
    let mut scene = AppScene::with_options(source, [640.0, 480.0], store);
    let take_ev = |scene: &mut AppScene| -> Vec<String> {
        scene
            .action_payloads()
            .into_iter()
            .filter_map(|(name, payload)| {
                (name == "ev").then(|| payload.and_then(|v| v.as_str().map(str::to_string)))?
            })
            .collect()
    };

    // 1. P1-7: Root/Sub-only listeners on DropdownMenuRoot + DropdownMenuSub.
    scene.click(scene.node("ro_trig"));
    let _ = take_ev(&mut scene);
    scene.click(scene.node("ro_item"));
    assert_eq!(take_ev(&mut scene), ["root_sel"]);
    scene.click(scene.node("ro_chk"));
    assert_eq!(take_ev(&mut scene), ["root_sel"]);
    scene.click(scene.node("ro_rad"));
    assert_eq!(take_ev(&mut scene), ["root_sel"]);

    // Open submenu -> activating sub item emits ONLY sub_sel (preserving hierarchy!), Escape emits ONLY sub_dis!
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("ro_sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ro_sub_content"))
            .is_some()
    );
    scene.click(scene.node("ro_sub_item"));
    assert_eq!(take_ev(&mut scene), ["sub_sel"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(
        scene
            .tree
            .layer_surface(scene.node("ro_sub_content"))
            .is_none()
    );
    assert_eq!(take_ev(&mut scene), ["sub_dis"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(scene.node("ro_content")).is_none());
    assert_eq!(take_ev(&mut scene), ["root_dis"]);

    // 2. P1-7: Both Root AND Content/Item attached -> each fires ONCE with zero duplicates!
    scene.click(scene.node("both_trig"));
    let _ = take_ev(&mut scene);
    scene.click(scene.node("both_item"));
    let sel_events = take_ev(&mut scene);
    assert_eq!(
        sel_events
            .iter()
            .filter(|e| e.as_str() == "both_item_sel")
            .count(),
        1,
        "item select must fire once: {sel_events:?}"
    );
    assert_eq!(
        sel_events
            .iter()
            .filter(|e| e.as_str() == "both_root_sel")
            .count(),
        1,
        "root select must fire once: {sel_events:?}"
    );
    scene.dispatch(key_down(KeyCode::Escape));
    let dis_events = take_ev(&mut scene);
    assert_eq!(
        dis_events
            .iter()
            .filter(|e| e.as_str() == "both_content_dis")
            .count(),
        1,
        "content dismiss must fire once: {dis_events:?}"
    );
    assert_eq!(
        dis_events
            .iter()
            .filter(|e| e.as_str() == "both_root_dis")
            .count(),
        1,
        "root dismiss must fire once: {dis_events:?}"
    );

    // 3. P1-7: ContextMenuRoot + ContextMenuSub root/sub-only listeners.
    scene.right_click(center(&scene.tree, scene.node("ctx_zone")));
    let _ = take_ev(&mut scene);
    scene.click(scene.node("ctx_item"));
    assert_eq!(take_ev(&mut scene), ["ctx_root_sel"]);
    assert!(
        scene
            .tree
            .set_focus_in(scene.mount.root(), scene.node("ctx_sub_trig"))
    );
    scene.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    scene.click(scene.node("ctx_sub_item"));
    assert_eq!(take_ev(&mut scene), ["ctx_sub_sel"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert_eq!(take_ev(&mut scene), ["ctx_sub_dis"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert_eq!(take_ev(&mut scene), ["ctx_root_dis"]);

    // 4. P1-7: Delegated dismiss (Root-only AND Both-attached).
    assert!(scene.store.set(del_root_open, UiValue::Bool(true)));
    scene.flush();
    assert!(
        scene
            .tree
            .layer_surface(scene.node("del_root_content"))
            .is_some()
    );
    scene.dispatch(key_down(KeyCode::Escape));
    assert_eq!(take_ev(&mut scene), ["del_root_dis"]);
    assert!(scene.store.set(del_root_open, UiValue::Bool(false)));
    scene.flush();

    assert!(scene.store.set(del_both_open, UiValue::Bool(true)));
    scene.flush();
    assert!(
        scene
            .tree
            .layer_surface(scene.node("del_both_content"))
            .is_some()
    );
    scene.dispatch(key_down(KeyCode::Escape));
    let del_both_events = take_ev(&mut scene);
    assert_eq!(
        del_both_events
            .iter()
            .filter(|e| e.as_str() == "del_both_content_dis")
            .count(),
        1,
        "delegated content dismiss must fire once: {del_both_events:?}"
    );
    assert_eq!(
        del_both_events
            .iter()
            .filter(|e| e.as_str() == "del_both_root_dis")
            .count(),
        1,
        "delegated root dismiss must fire once: {del_both_events:?}"
    );
    assert!(scene.store.set(del_both_open, UiValue::Bool(false)));
    scene.flush();

    // 5. P2-5: Standalone DropdownMenuTrigger event open() across mouse, touch, Enter, Space, and semantic ACTIVATE!
    let trig = scene.node("open_ev_trig");
    let content = scene.node("open_ev_content");
    let root = scene.mount.root();

    // Mouse click open -> fires ONCE; mouse click trigger close -> ZERO!
    scene.click(trig);
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(take_ev(&mut scene), ["trig_open"]);
    scene.click(trig);
    assert!(scene.tree.layer_surface(content).is_none());
    assert!(take_ev(&mut scene).is_empty());

    // Touch tap open -> fires ONCE; Escape close -> ZERO!
    let pt = center(&scene.tree, trig);
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(1), pt));
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Touch(1), pt));
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(take_ev(&mut scene), ["trig_open"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(content).is_none());
    assert!(take_ev(&mut scene).is_empty());

    // Enter open -> fires ONCE; Escape close -> ZERO!
    assert!(scene.tree.set_focus_in(root, trig));
    scene.dispatch(key_down(KeyCode::Enter));
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(take_ev(&mut scene), ["trig_open"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(content).is_none());
    assert!(take_ev(&mut scene).is_empty());

    // Space open -> fires ONCE; Escape close -> ZERO!
    assert!(scene.tree.set_focus_in(root, trig));
    scene.dispatch(key_down(KeyCode::Space));
    scene.dispatch(key_up(KeyCode::Space));
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(take_ev(&mut scene), ["trig_open"]);
    scene.dispatch(key_down(KeyCode::Escape));
    assert!(scene.tree.layer_surface(content).is_none());
    assert!(take_ev(&mut scene).is_empty());

    // Semantic ACTIVATE open -> fires ONCE; semantic ACTIVATE close -> ZERO!
    assert!(scene.semantic(trig, SemanticsActions::ACTIVATE).handled);
    assert!(scene.tree.layer_surface(content).is_some());
    assert_eq!(take_ev(&mut scene), ["trig_open"]);
    assert!(scene.semantic(trig, SemanticsActions::ACTIVATE).handled);
    assert!(scene.tree.layer_surface(content).is_none());
    assert!(take_ev(&mut scene).is_empty());
}

#[test]
fn compound_menu_structural_ownership_and_projection_revocation() {
    let source = r#"@fret(1)
extern keep_trigger: Bool
action picked(String)

export component Main() {
    col(w: 640px, h: 480px, pad: 24px, gap: 12px) {
        menu(key: "outer_menu", default_open: true) {
            row(key: "outer_trig", w: 120px, h: 32px, a11y_label: "Outer") @wire(headless::Menu::Trigger) as export part trigger {
                text("Outer")
            }
            col(key: "outer_panel", w: 220px) @wire(headless::Menu::Content) as export part content {
                // Nested item inside another item must NOT be discovered, projected, or activated!
                row(key: "outer_item", w: 200px, h: 32px, a11y_label: "Outer Item") @wire(headless::Menu::Item) as export part item {
                    on select => emit picked("outer")
                    row(key: "nested_item", w: 80px, h: 24px, a11y_label: "Nested") @wire(headless::Menu::Item) as export part item {
                        on select => emit picked("nested")
                    }
                }
                // Submenu containing a foreign Button's trigger before its own menu_sub_trigger:
                // must prefer controller-scoped menu_sub_trigger over foreign nested trigger!
                menu(key: "sub_menu") {
                    button(key: "foreign_btn") {
                        row(key: "foreign_trig", w: 100px, h: 28px, a11y_label: "Foreign") @wire(headless::Menu::Trigger) as export part trigger {
                            text("Foreign")
                        }
                    }
                    row(key: "real_sub_trig", w: 200px, h: 28px, a11y_label: "Real Sub") @wire(headless::Menu::MenuSubTrigger) as export part menu_sub_trigger {
                        text("Real Sub")
                    }
                    col(key: "sub_panel", w: 160px) @wire(headless::Menu::Content) as export part content {
                        row(key: "sub_leaf", w: 140px, h: 28px, a11y_label: "Leaf") @wire(headless::Menu::Item) as export part item {
                            text("Leaf")
                        }
                    }
                }
            }
        }
        // Live node exiting trigger ownership revokes projection cleanly.
        menu(key: "revoke_menu") {
            row(key: "revoke_wrap", display: .contents) @wire(headless::Menu::Trigger) as export part trigger {
                row(key: "live_a", w: 120px, h: 32px, focusable: true, visible: keep_trigger, a11y_label: "Live A") {
                    text("Live A")
                }
                row(key: "live_b", w: 120px, h: 32px, focusable: true, a11y_label: "Live B") {
                    text("Live B")
                }
            }
            col(key: "revoke_panel", w: 160px) @wire(headless::Menu::Content) as export part content {
                row(key: "revoke_item", w: 140px, h: 28px, a11y_label: "Go") @wire(headless::Menu::Item) as export part item {
                    text("Go")
                }
            }
        }
        context_menu(key: "revoke_ctx") {
            row(key: "revoke_ctx_wrap", display: .contents) @wire(headless::ContextMenu::Trigger) as export part trigger {
                row(key: "ctx_live_a", w: 120px, h: 32px, visible: keep_trigger, a11y_label: "Ctx A") {
                    text("Ctx A")
                }
                row(key: "ctx_live_b", w: 120px, h: 32px, a11y_label: "Ctx B") {
                    text("Ctx B")
                }
            }
            col(key: "revoke_ctx_panel", w: 160px) @wire(headless::ContextMenu::Content) as export part content {
                row(key: "revoke_ctx_item", w: 140px, h: 28px, a11y_label: "Ctx Go") @wire(headless::ContextMenu::Item) as export part item {
                    text("Ctx Go")
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let keep_trigger = store.path("keep_trigger");
    assert!(store.set(keep_trigger, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_raw(&mut base, &mut tree, &mut store, &mut mounted);

    let outer_item = find_by_key(&tree, &store, &mounted, mounted.root(), "outer_item").unwrap();
    let nested_item = find_by_key(&tree, &store, &mounted, mounted.root(), "nested_item").unwrap();
    let foreign_trig =
        find_by_key(&tree, &store, &mounted, mounted.root(), "foreign_trig").unwrap();
    let real_sub_trig =
        find_by_key(&tree, &store, &mounted, mounted.root(), "real_sub_trig").unwrap();
    let live_a = find_by_key(&tree, &store, &mounted, mounted.root(), "live_a").unwrap();
    let live_b = find_by_key(&tree, &store, &mounted, mounted.root(), "live_b").unwrap();
    let ctx_live_a = find_by_key(&tree, &store, &mounted, mounted.root(), "ctx_live_a").unwrap();
    let ctx_live_b = find_by_key(&tree, &store, &mounted, mounted.root(), "ctx_live_b").unwrap();

    // 1. Nested item inside another item is NOT projected as MenuItem and is skipped by keyboard roving!
    assert_eq!(
        tree.semantic_node(outer_item).unwrap().role,
        SemanticsRole::MenuItem
    );
    assert_ne!(
        tree.semantic_node(nested_item).unwrap().role,
        SemanticsRole::MenuItem,
        "nested item inside another item must NOT receive MenuItem projection"
    );
    assert!(tree.set_focus_in(mounted.root(), outer_item));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Arrow(NavDirection::Down)),
        Default::default(),
    );
    flush_raw(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.focused(),
        Some(real_sub_trig),
        "ArrowDown from outer_item must skip nested_item and land on real_sub_trig"
    );

    // 2. Submenu prefers its own controller-scoped MENU_SUB_TRIGGER over foreign nested TRIGGER!
    assert_eq!(
        tree.semantic_node(real_sub_trig).unwrap().has_popup,
        Some(HasPopup::Menu),
        "submenu must project HasPopup::Menu onto controller-scoped menu_sub_trigger"
    );
    assert_eq!(
        tree.semantic_node(foreign_trig).unwrap().has_popup,
        None,
        "foreign nested button trigger must NOT be hijacked by outer submenu"
    );

    // 3. Live node exiting ownership revokes HasPopup and delegated FocusMode cleanly!
    assert_eq!(
        tree.semantic_node(live_a).unwrap().has_popup,
        Some(HasPopup::Menu)
    );
    assert_eq!(tree.focus_mode(ctx_live_a), FocusMode::All);
    assert!(store.set(keep_trigger, UiValue::Bool(false)));
    flush_raw(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.semantic_node(live_a).unwrap().has_popup,
        None,
        "retired menu trigger node must revoke HasPopup"
    );
    assert_eq!(
        tree.semantic_node(live_b).unwrap().has_popup,
        Some(HasPopup::Menu)
    );
    assert_eq!(
        tree.focus_mode(ctx_live_a),
        FocusMode::None,
        "retired non-focusable context_menu trigger node must revoke delegated FocusMode::All"
    );
    assert_eq!(tree.focus_mode(ctx_live_b), FocusMode::All);
}

#[test]
fn compound_menu_hold_progress_zero_alloc_large_tail_hover_and_five_deep_submenus() {
    // 1. P1-8: Wrapped HoldButton allocates 0 B / 0 count across mid-hold pointer, keyboard, and decay frames
    //    in BOTH source and .fretb bundle mounts!
    let hold_source = r#"@fret(1)
import {
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
    HoldButton,
} from "@fret_ui/app"

export component Main() {
    state open: Bool = false
    col(w: 640px, h: 480px, pad: 24px) {
        DropdownMenuRoot(key: "hold_menu", open <=> open) {
            DropdownMenuTrigger(key: "hold_wrap", attached: true) {
                HoldButton(key: "hold_btn", label: "Hold Zero Alloc", hold_ms: 400)
            }
            DropdownMenuContent(key: "hold_content") {
                DropdownMenuItem(key: "hold_item", label: "Go")
            }
        }
    }
}
"#;
    // Source mount P1-8 check.
    let mut scene = AppScene::new(hold_source);
    let root = scene.mount.root();
    let hold_btn = scene.node("hold_btn");
    let hold_pt = center(&scene.tree, hold_btn);
    let step_dt = Duration::from_millis(20);

    // Warm up string interner for the exact hold + decay progress cadence once.
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hold_pt));
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for _ in 0..8 {
        scene.advance(step_dt);
    }
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for _ in 0..14 {
        scene.advance(step_dt);
    }
    assert!(scene.tree.set_focus_in(root, hold_btn));
    scene.dispatch(key_down(KeyCode::Space));
    for _ in 0..8 {
        scene.advance(step_dt);
    }
    scene.dispatch(key_up(KeyCode::Space));
    for _ in 0..14 {
        scene.advance(step_dt);
    }

    // Measure pointer mid-hold progress frames (0 B / 0 count).
    scene.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for tick in 0..6 {
        scene.frame += 1;
        scene.now_ns += step_dt.as_nanos() as u64;
        let frame = scene.frame;
        let allocs = measure(|| {
            scene
                .base
                .advance(&mut scene.tree, &mut scene.store, frame, step_dt);
            scene.base.sync_layout(&mut scene.tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "source wrapped HoldButton pointer-hold frame {tick} allocated: {allocs:?}"
        );
    }
    // Release early and measure decay frames (0 B / 0 count).
    scene.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_pt));
    for tick in 0..4 {
        scene.frame += 1;
        scene.now_ns += step_dt.as_nanos() as u64;
        let frame = scene.frame;
        let allocs = measure(|| {
            scene
                .base
                .advance(&mut scene.tree, &mut scene.store, frame, step_dt);
            scene.base.sync_layout(&mut scene.tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "source wrapped HoldButton decay frame {tick} allocated: {allocs:?}"
        );
    }
    for _ in 0..10 {
        scene.advance(step_dt);
    }

    // Measure keyboard Space mid-hold progress frames (0 B / 0 count).
    assert!(scene.tree.set_focus_in(root, hold_btn));
    scene.dispatch(key_down(KeyCode::Space));
    for tick in 0..6 {
        scene.frame += 1;
        scene.now_ns += step_dt.as_nanos() as u64;
        let frame = scene.frame;
        let allocs = measure(|| {
            scene
                .base
                .advance(&mut scene.tree, &mut scene.store, frame, step_dt);
            scene.base.sync_layout(&mut scene.tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "source wrapped HoldButton keyboard-hold frame {tick} allocated: {allocs:?}"
        );
    }
    scene.dispatch(key_up(KeyCode::Space));

    // .fretb bundle mount P1-8 check.
    let bundle = app_bundle(hold_source);
    let mut b_base = BaseRuntime::default();
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    b_tree.set_reduced_motion(true);
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .expect("mount hold zero-alloc bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach hold zero-alloc bundle");
    let mut b_frame = 0u64;
    let flush_b = |base: &mut BaseRuntime,
                   tree: &mut UiTree,
                   store: &mut DataStore,
                   mount: &mut fret_data::runtime::MountedBundle| {
        for _ in 0..3 {
            base.flush_bundle(tree, store, mount).unwrap();
            let _ = store.publish_frame(tree, [&mut *mount]).unwrap();
            tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
            base.sync_layout(tree);
        }
    };
    flush_b(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let b_hold = b_mount
        .live_nodes()
        .find(|&n| {
            b_tree
                .semantic_node(n)
                .is_some_and(|s| s.label.as_deref() == Some("Hold Zero Alloc"))
        })
        .unwrap();
    let b_pt = center(&b_tree, b_hold);
    let b_root = b_mount.root();
    // Warm up bundle interning.
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, b_pt),
        Default::default(),
    );
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, b_pt),
        Default::default(),
    );
    for _ in 0..8 {
        b_frame += 1;
        b_base.advance(&mut b_tree, &mut b_store, b_frame, step_dt);
        flush_b(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    }
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, b_pt),
        Default::default(),
    );
    for _ in 0..14 {
        b_frame += 1;
        b_base.advance(&mut b_tree, &mut b_store, b_frame, step_dt);
        flush_b(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    }
    // Measure bundle pointer-hold & decay frames (0 B / 0 count).
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, b_pt),
        Default::default(),
    );
    flush_b(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    for tick in 0..6 {
        b_frame += 1;
        let allocs = measure(|| {
            b_base.advance(&mut b_tree, &mut b_store, b_frame, step_dt);
            b_base.sync_layout(&mut b_tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "bundle wrapped HoldButton pointer-hold frame {tick} allocated: {allocs:?}"
        );
    }
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, b_pt),
        Default::default(),
    );
    flush_b(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    for tick in 0..4 {
        b_frame += 1;
        let allocs = measure(|| {
            b_base.advance(&mut b_tree, &mut b_store, b_frame, step_dt);
            b_base.sync_layout(&mut b_tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "bundle wrapped HoldButton decay frame {tick} allocated: {allocs:?}"
        );
    }

    // 2. P2-7: 16 / 128 / 512 item tail-hover regression (O(n) cursor traversal, 0 B steady-state hover).
    let build_large_menu = |count: usize| -> String {
        let mut items = String::with_capacity(count * 48);
        for idx in 0..count {
            items.push_str(&format!(
                "                DropdownMenuItem(key: \"item_{idx}\", label: \"Item {idx}\")\n"
            ));
        }
        format!(
            r#"@fret(1)
import {{
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
}} from "@fret_ui/app"

export component Main() {{
    state open: Bool = true
    col(w: 640px, h: 20000px, pad: 12px) {{
        DropdownMenuRoot(key: "big_menu", open <=> open) {{
            DropdownMenuTrigger(key: "big_trig", label: "Large")
            DropdownMenuContent(key: "big_content", h: clamp(0px, .fit, 19000px)) {{
{items}            }}
        }}
    }}
}}
"#
        )
    };
    for count in [16usize, 128, 512] {
        let mut big =
            AppScene::with_options(&build_large_menu(count), [640.0, 20000.0], DataStore::new());
        let tail_key = format!("item_{}", count - 1);
        let prev_key = format!("item_{}", count - 2);
        let tail = big.node(&tail_key);
        let prev = big.node(&prev_key);
        let tail_pt = center(&big.tree, tail);
        let prev_pt = center(&big.tree, prev);
        big.move_mouse(tail_pt);
        assert_eq!(
            big.tree.focused(),
            Some(tail),
            "{count}-item menu tail hover must focus last item"
        );
        if count == 512 {
            // Warm up alternating tail hover, then verify 0 B steady-state on 512-item menu!
            big.move_mouse(prev_pt);
            big.move_mouse(tail_pt);
            let b_root = big.mount.root();
            for step in 0..4 {
                let pt = if step % 2 == 0 { prev_pt } else { tail_pt };
                big.frame += 1;
                let frame = big.frame;
                let allocs = measure(|| {
                    big.base.dispatch(
                        &mut big.tree,
                        &mut big.store,
                        b_root,
                        PointerPhase::Move([0.0, 1.0]).at(PointerId::Mouse, pt),
                        Default::default(),
                    );
                    big.base
                        .advance(&mut big.tree, &mut big.store, frame, step_dt);
                    big.base.sync_layout(&mut big.tree);
                });
                assert_eq!(
                    (allocs.bytes_total, allocs.count_total),
                    (0, 0),
                    "512-item menu tail-hover step {step} allocated heap memory: {allocs:?}"
                );
            }
        }
    }

    // 3. P2-8: 5-deep open submenu chain allocates 0 B / 0 count in steady state!
    let five_deep_source = r#"@fret(1)
import {
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
} from "@fret_ui/app"

export component Main() {
    state open: Bool = false
    col(w: 1200px, h: 480px, pad: 16px) {
        DropdownMenuRoot(key: "m1", open <=> open) {
            DropdownMenuTrigger(key: "t1", label: "Root")
            DropdownMenuContent(key: "c1") {
                DropdownMenuSub(key: "m2") {
                    DropdownMenuSubTrigger(key: "t2", label: "L2")
                    DropdownMenuSubContent(key: "c2") {
                        DropdownMenuSub(key: "m3") {
                            DropdownMenuSubTrigger(key: "t3", label: "L3")
                            DropdownMenuSubContent(key: "c3") {
                                DropdownMenuSub(key: "m4") {
                                    DropdownMenuSubTrigger(key: "t4", label: "L4")
                                    DropdownMenuSubContent(key: "c4") {
                                        DropdownMenuSub(key: "m5") {
                                            DropdownMenuSubTrigger(key: "t5", label: "L5")
                                            DropdownMenuSubContent(key: "c5") {
                                                DropdownMenuItem(key: "leaf_a", label: "Leaf A")
                                                DropdownMenuItem(key: "leaf_b", label: "Leaf B")
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut deep = AppScene::with_options(five_deep_source, [1200.0, 480.0], DataStore::new());
    deep.click(deep.node("t1"));
    for _ in 0..4 {
        deep.dispatch(key_down(KeyCode::Arrow(NavDirection::Right)));
    }
    for key in ["c1", "c2", "c3", "c4", "c5"] {
        assert!(
            deep.tree.layer_surface(deep.node(key)).is_some(),
            "5-deep submenu layer `{key}` must be open simultaneously"
        );
    }
    let leaf_a = deep.node("leaf_a");
    let leaf_b = deep.node("leaf_b");
    let pt_a = center(&deep.tree, leaf_a);
    let pt_b = center(&deep.tree, leaf_b);
    deep.move_mouse(pt_a);
    deep.move_mouse(pt_b);
    deep.advance(Duration::from_millis(200));
    let d_root = deep.mount.root();
    for step in 0..4 {
        let pt = if step % 2 == 0 { pt_a } else { pt_b };
        deep.frame += 1;
        let frame = deep.frame;
        let allocs = measure(|| {
            deep.base.dispatch(
                &mut deep.tree,
                &mut deep.store,
                d_root,
                PointerPhase::Move([0.0, 1.0]).at(PointerId::Mouse, pt),
                Default::default(),
            );
            deep.base
                .advance(&mut deep.tree, &mut deep.store, frame, step_dt);
            deep.base.sync_layout(&mut deep.tree);
        });
        assert_eq!(
            (allocs.bytes_total, allocs.count_total),
            (0, 0),
            "5-deep open submenu chain step {step} allocated heap memory: {allocs:?}"
        );
    }
}
