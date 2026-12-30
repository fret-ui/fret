#![cfg(feature = "source")]

use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_core::{
    ChangeSource, CursorIcon, EventKind, NodeId, SeatId, TransactionId, UiAction, UiTree,
    input::AuthoredEventInput, semantics::SemanticsFlags,
};
use fret_data::{
    DataStore, PathPrivacy, UiValue,
    patch::EventRoute,
    runtime::{BundleMountOptions, FretBundle, ModArchive},
};
use fret_loader::MountProfile;

fn compile_app(source: &str) -> FretBundle {
    FretBundle::compile_single_module(source)
        .unwrap_or_else(|error| panic!("compile failed: {error:?}"))
}

fn node_text(tree: &UiTree, node: NodeId) -> &str {
    tree.text_content(node)
        .map(|value| value.as_str())
        .unwrap_or("")
}

fn dispatch_click(
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &fret_data::runtime::MountedBundle,
    node: NodeId,
) -> Vec<UiAction> {
    let event = EventKind::Click;
    let route = EventRoute::Authored(
        tree.authored_handler(node, &event)
            .expect("expected click route on node"),
    );
    let surface = tree.surface_origin(mount.root());
    assert!(route.dispatch(
        tree,
        node,
        node,
        &event,
        AuthoredEventInput {
            source_kind: ChangeSource::Programmatic,
            seat: SeatId::PRIMARY,
            surface,
            tx: TransactionId::allocate(),
            point: None,
            command_context: None,
            payload: None,
        },
    ));
    store
        .publish_frame(tree, [])
        .unwrap()
        .actions
        .into_iter()
        .map(|published| published.action)
        .collect()
}

fn build_cur_bytes(width: u8, height: u8) -> Vec<u8> {
    let payload = [0u8; 8];
    let mut bytes = Vec::with_capacity(6 + 16 + payload.len());
    // ICONDIR: reserved(0), type(2 = CUR), count(1)
    bytes.extend_from_slice(&[0x00, 0x00, 0x02, 0x00, 0x01, 0x00]);
    // ICONDIRENTRY (16 bytes): w, h, color_count, reserved, hotspot_x(2), hotspot_y(2), size(4), offset(4)
    bytes.push(width);
    bytes.push(height);
    bytes.push(0);
    bytes.push(0);
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&22u32.to_le_bytes());
    bytes.extend_from_slice(&payload);
    bytes
}

fn build_vp8_lossy_bytes(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(30);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&22u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBPVP8 ");
    bytes.extend_from_slice(&10u32.to_le_bytes());
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x9d, 0x01, 0x2a]);
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes
}

fn build_vp8l_lossless_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(25);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&17u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBPVP8L");
    bytes.extend_from_slice(&5u32.to_le_bytes());
    bytes.push(0x2f);
    let packed = (width - 1) | ((height - 1) << 14);
    bytes.extend_from_slice(&packed.to_le_bytes());
    bytes
}

fn build_vp8x_extended_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(30);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&22u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBPVP8X");
    bytes.extend_from_slice(&10u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    let w = width - 1;
    let h = height - 1;
    bytes.extend_from_slice(&[
        (w & 0xff) as u8,
        ((w >> 8) & 0xff) as u8,
        ((w >> 16) & 0xff) as u8,
        (h & 0xff) as u8,
        ((h >> 8) & 0xff) as u8,
        ((h >> 16) & 0xff) as u8,
    ]);
    bytes
}

#[test]
fn secret_input_and_textarea_two_way_writebacks_and_masking_do_not_leak() {
    let bundle = compile_app(
        r#"@fret(1)
extern password: String = "auth.password"
extern note: String = "auth.note"

export component Vault() {
    col {
        text_input &pw(value <=> password, secret: true, w: 180dp, h: 32dp)
        text_area &notes(value <=> note, secret: true, w: 180dp, h: 72dp)
        text &leak_attempt(password, w: 180dp, h: 20dp)
    }
}
"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let pw_path = store.path("auth.password");
    let note_path = store.path("auth.note");
    assert!(store.set(pw_path, UiValue::from("hunter2-top-secret")));
    assert!(store.set(note_path, UiValue::from("recovery-seed-phrase")));
    assert!(store.set_privacy(pw_path, PathPrivacy::Secret));
    assert!(store.set_privacy(note_path, PathPrivacy::Secret));

    let mounted = bundle
        .mount(
            "Vault",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[pw_path, note_path])
                .with(|options| options.capture_properties = true),
        )
        .unwrap();

    let pw = mounted.named_node("pw").unwrap();
    let notes = mounted.named_node("notes").unwrap();
    let leak_attempt = mounted.named_node("leak_attempt").unwrap();

    // Both sensitive editors carry SECRET flags and hydrate from SecretSlot.
    assert!(tree.semantic_flags(pw).contains(SemanticsFlags::SECRET));
    assert!(tree.semantic_flags(notes).contains(SemanticsFlags::SECRET));
    assert_eq!(tree.text_edit(pw).unwrap().draft(), "hunter2-top-secret");
    assert_eq!(
        tree.text_edit(notes).unwrap().draft(),
        "recovery-seed-phrase"
    );

    // Non-secret text nodes cannot read PathPrivacy::Secret host paths.
    assert_eq!(node_text(&tree, leak_attempt), "");

    // Two-way `<=>` writebacks connect to the secret host paths.
    let pw_write = mounted
        .node_write_binding(pw, "value")
        .expect("secret text_input must connect <=> writeback");
    assert_eq!(pw_write.path, pw_path);
    let note_write = mounted
        .node_write_binding(notes, "value")
        .expect("secret text_area must connect <=> writeback");
    assert_eq!(note_write.path, note_path);

    // Zero plaintext leakage to public store, captured property inspection, or debug formatting.
    assert!(store.public_value(pw_path).is_none());
    assert!(store.public_value(note_path).is_none());
    let debug_dump = format!("{mounted:?}");
    assert!(!debug_dump.contains("hunter2-top-secret"));
    assert!(!debug_dump.contains("recovery-seed-phrase"));
    for node in [pw, notes, leak_attempt] {
        let trace: Vec<_> = mounted
            .style_trace(&tree, &store, node)
            .into_iter()
            .flatten()
            .collect();
        let serialized = format!("{trace:?}");
        assert!(!serialized.contains("hunter2-top-secret"));
        assert!(!serialized.contains("recovery-seed-phrase"));
    }
}

#[test]
fn emit_cannot_leak_path_privacy_secret_into_host_actions_or_public_state() {
    let bundle = compile_app(
        r#"@fret(1)
extern token: String = "auth.token"
action submit_token(String) = "submit_token"
action submit_empty() = "submit_empty"

export component Login() {
    state leaked: String = ""
    state local_pw: String = "local-secret"
    col {
        text_input &tok(value <=> token, secret: true, w: 160dp, h: 32dp)
        text_input &local_tok(value <=> local_pw, secret: true, w: 160dp, h: 32dp)
        text &public_label(leaked, w: 160dp, h: 20dp)
        frame &copy_btn(w: 100dp, h: 32dp) {
            on click => {
                set leaked = token
            }
        }
        frame &emit_btn(w: 100dp, h: 32dp) {
            on click => {
                emit submit_token(token)
            }
        }
        frame &clear_btn(w: 100dp, h: 32dp) {
            on click => {
                set local_pw = ""
                emit submit_empty()
            }
        }
    }
}
"#,
    );

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let token_path = store.path("auth.token");
    assert!(store.set(token_path, UiValue::from("s3cr3t-tok-99")));
    assert!(store.set_privacy(token_path, PathPrivacy::Secret));

    let mut mounted = bundle
        .mount(
            "Login",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[token_path])
                .with_actions(&["submit_token", "submit_empty"])
                .with(|options| options.capture_properties = true),
        )
        .unwrap();

    let tok = mounted.named_node("tok").unwrap();
    let local_tok = mounted.named_node("local_tok").unwrap();
    let local_pw_path = mounted
        .node_write_binding(local_tok, "value")
        .expect("local secret text_input write binding")
        .path;
    assert_eq!(store.privacy(local_pw_path), Some(PathPrivacy::Secret));
    let public_label = mounted.named_node("public_label").unwrap();
    assert!(tree.semantic_flags(tok).contains(SemanticsFlags::SECRET));
    assert_eq!(tree.text_edit(tok).unwrap().draft(), "s3cr3t-tok-99");

    // Copying a PathPrivacy::Secret extern into public state fails closed.
    let copy_btn = mounted.named_node("copy_btn").unwrap();
    let _ = dispatch_click(&mut tree, &mut store, &mounted, copy_btn);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(node_text(&tree, public_label), "");

    // Emitting a PathPrivacy::Secret extern into a host action fails closed (no action emitted).
    let emit_btn = mounted.named_node("emit_btn").unwrap();
    let leaked_actions = dispatch_click(&mut tree, &mut store, &mounted, emit_btn);
    assert!(leaked_actions.is_empty(), "{leaked_actions:?}");

    // Clearing local secret state and emitting a unit submit action succeeds.
    let clear_btn = mounted.named_node("clear_btn").unwrap();
    let actions = dispatch_click(&mut tree, &mut store, &mounted, clear_btn);
    assert_eq!(actions.len(), 1);
    assert_eq!(store.secret_str(local_pw_path), Some(""));

    assert!(!format!("{mounted:?}").contains("s3cr3t-tok-99"));
    assert!(!format!("{mounted:?}").contains("local-secret"));
}

#[test]
fn cur_cursor_asset_and_webp_vp8_vp8l_vp8x_compile_pack_and_mount_e2e() {
    let cur = build_cur_bytes(32, 32);
    let vp8 = build_vp8_lossy_bytes(64, 48);
    let vp8l = build_vp8l_lossless_bytes(32, 16);
    let vp8x = build_vp8x_extended_bytes(48, 24);
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M0 0h16v16H0z"/></svg>"#;

    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'mod_pack']\n");
    fs.insert_text(
        "app/fret.toml",
        r#"[package]
name = "cursor_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[exports]
"." = "src/main.fret"
[assets]
include = [
    "assets/aim.cur",
    "assets/lossy.webp",
    "assets/lossless.webp",
    "assets/extended.webp",
    "assets/glyph.svg",
]
"#,
    );
    fs.insert_bytes("app/assets/aim.cur", cur.clone());
    fs.insert_bytes("app/assets/lossy.webp", vp8.clone());
    fs.insert_bytes("app/assets/lossless.webp", vp8l.clone());
    fs.insert_bytes("app/assets/extended.webp", vp8x.clone());
    fs.insert_bytes("app/assets/glyph.svg", svg.to_vec());
    fs.insert_text(
        "app/src/main.fret",
        r#"@fret(1)
extern use_custom: Bool = "ui.use_custom"
const aim_cursor: AssetRef<Cursor> = "assets/aim.cur"
const img_lossy: AssetRef<Image> = "assets/lossy.webp"
const img_lossless: AssetRef<Image> = "assets/lossless.webp"
const img_extended: AssetRef<Image> = "assets/extended.webp"
const glyph_icon: AssetRef<Icon> = "assets/glyph.svg"

export component Canvas() {
    col {
        frame &target(w: 120dp, h: 80dp, cursor: .pointer) as export part canvas: Skin<Paint> {
            when use_custom {
                cursor: aim_cursor
            }
        }
        image &img_vp8(src: img_lossy, w: 64dp, h: 48dp)
        image &img_vp8l(src: img_lossless, w: 32dp, h: 16dp)
        image &img_vp8x(src: img_extended, w: 48dp, h: 24dp)
        icon &glyph_node(icon: glyph_icon, w: 16dp, h: 16dp)
    }
}
"#,
    );

    // Also build a Mod `.fretpak` packing `.cur`, `VP8 `, `VP8L`, `VP8X`, and `.svg` assets!
    fs.insert_text(
        "mod_pack/fret.toml",
        r#"[package]
name = "cursor_mod"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"
[mod]
target = "cursor_app"
target_version = ">=1.0, <2.0"
[assets]
include = [
    "assets/aim.cur",
    "assets/lossy.webp",
    "assets/lossless.webp",
    "assets/extended.webp",
    "assets/glyph.svg",
]
"#,
    );
    fs.insert_bytes("mod_pack/assets/aim.cur", cur.clone());
    fs.insert_bytes("mod_pack/assets/lossy.webp", vp8.clone());
    fs.insert_bytes("mod_pack/assets/lossless.webp", vp8l.clone());
    fs.insert_bytes("mod_pack/assets/extended.webp", vp8x.clone());
    fs.insert_bytes("mod_pack/assets/glyph.svg", svg.to_vec());
    fs.insert_text(
        "mod_pack/src/main.fret",
        r#"@fret(1)
const aim_cursor: AssetRef<Cursor> = "assets/aim.cur"
const img_lossy: AssetRef<Image> = "assets/lossy.webp"
const img_lossless: AssetRef<Image> = "assets/lossless.webp"
const img_extended: AssetRef<Image> = "assets/extended.webp"
const glyph_icon: AssetRef<Icon> = "assets/glyph.svg"

@mod override Canvas {
    part canvas {
        cursor: aim_cursor
        bg_image: img_lossy
    }
}
"#,
    );

    let app_output = fret_compiler::compile_package(&fs, "app", None, &CompileOptions::default());
    let app_bytes = app_output
        .fretb
        .unwrap_or_else(|| panic!("app compile failed: {:?}", app_output.diagnostics));
    let app_bundle = FretBundle::from_fretb(&app_bytes, &MountProfile::default()).unwrap();

    let mod_output = fret_compiler::compile_package(
        &fs,
        "mod_pack",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let pak_bytes = mod_output
        .fretpak
        .unwrap_or_else(|| panic!("mod pack failed: {:?}", mod_output.diagnostics));
    let archive = ModArchive::from_fretpak(&pak_bytes, &MountProfile::default()).unwrap();

    // Verify `ModArchive::cursors()` and `ModArchive::icons()` expose the verified payloads.
    let cursors: Vec<_> = archive.cursors().collect();
    assert_eq!(cursors.len(), 1);
    assert_eq!(cursors[0].1, cur.as_slice());
    let cur_digest = cursors[0].0;

    let icons: Vec<_> = archive.icons().collect();
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].1, svg.as_slice());

    // Mount App with `BundleMountOptions::cursors` fallback mapping.
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let use_custom = store.path("ui.use_custom");
    assert!(store.set(use_custom, UiValue::Bool(true)));
    let extern_paths = &[use_custom];
    let mount_cursors = &[(cur_digest, CursorIcon::Crosshair)];
    let options = BundleMountOptions::default()
        .with_extern_paths(extern_paths)
        .with_cursors(mount_cursors);
    let mut mounted = app_bundle
        .mount("Canvas", &mut tree, &mut store, options)
        .unwrap();
    let target = mounted.named_node("target").unwrap();
    assert_eq!(mounted.node_cursor_asset(target), Some(cur_digest));
    assert_eq!(
        tree.style(target).unwrap().cursor,
        Some(CursorIcon::Crosshair)
    );

    // Toggle to keyword `.pointer`: clears cursor asset digest and projects `CursorIcon::Pointer`.
    assert!(store.set(use_custom, UiValue::Bool(false)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.node_cursor_asset(target), None);
    assert_eq!(
        tree.style(target).unwrap().cursor,
        Some(CursorIcon::Pointer)
    );

    // Toggle back to `AssetRef<Cursor>` and verify reload preserves cursor mapping.
    assert!(store.set(use_custom, UiValue::Bool(true)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.node_cursor_asset(target), Some(cur_digest));
    assert_eq!(
        tree.style(target).unwrap().cursor,
        Some(CursorIcon::Crosshair)
    );

    mounted
        .reload(&app_bundle, "Canvas", &mut tree, &mut store, options)
        .unwrap();
    let target_after = mounted.named_node("target").unwrap();
    assert_eq!(mounted.node_cursor_asset(target_after), Some(cur_digest));
    assert_eq!(
        tree.style(target_after).unwrap().cursor,
        Some(CursorIcon::Crosshair)
    );
}

#[test]
fn default_slot_let_provide_and_consume_project_into_slotted_children() {
    let bundle = compile_app(
        r#"@fret(1)
context accent: String

component Reader() {
    consume accent as label: String = "default"
    text &fallback(label, w: 160dp, h: 20dp)
}

component Frame() {
    col {
        slot
    }
}

export component App() {
    Frame() {
        let local_tag = "from-default-slot"
        provide accent: local_tag
        Reader()
    }
}
"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let text_node = tree
        .node_ids()
        .find(|&id| node_text(&tree, id) == "from-default-slot");
    assert!(
        text_node.is_some(),
        "default slot `let` + `provide` + `consume` must evaluate in runtime projection"
    );
    let _ = mounted;
}

#[test]
fn event_rhs_cannot_read_secret_even_when_writing_to_secret_target() {
    let bundle = compile_app(
        r#"@fret(1)
extern host_secret_src: String = "auth.src"
extern host_secret_dst: String = "auth.dst"
export component Panel() {
    state local_dst: String = "initial-local"
    state local_src: String = "local-other-secret"
    state public_dst: String = ""
    col {
        text_input &src_ed(value <=> host_secret_src, secret: true, w: 120dp, h: 32dp)
        text_input &dst_ed(value <=> host_secret_dst, secret: true, w: 120dp, h: 32dp)
        text_input &local_dst_ed(value <=> local_dst, secret: true, w: 120dp, h: 32dp)
        text_input &local_src_ed(value <=> local_src, secret: true, w: 120dp, h: 32dp)
        text &pub_out(public_dst, w: 120dp, h: 20dp)

        frame &copy_secret_to_local(w: 80dp, h: 24dp) {
            on click => { set local_dst = host_secret_src }
        }
        frame &concat_secret_to_local(w: 80dp, h: 24dp) {
            on click => { set local_dst = f"{local_src}!" }
        }
        frame &copy_secret_to_host_intent(w: 80dp, h: 24dp) {
            on click => { emit write_intent(host_secret_dst, host_secret_src) }
        }
        frame &copy_secret_to_public(w: 80dp, h: 24dp) {
            on click => { set public_dst = local_src }
        }
        frame &clear_local(w: 80dp, h: 24dp) {
            on click => { set local_dst = "" }
        }
        frame &clear_host_intent(w: 80dp, h: 24dp) {
            on click => { emit write_intent(host_secret_dst, "") }
        }
    }
}
"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let src = store.path("auth.src");
    let dst = store.path("auth.dst");
    assert!(store.set(src, "top-secret-src".into()));
    assert!(store.set_privacy(src, PathPrivacy::Secret));
    assert!(store.set(dst, "top-secret-dst".into()));
    assert!(store.set_privacy(dst, PathPrivacy::Secret));

    let mut mounted = bundle
        .mount(
            "Panel",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[src, dst]),
        )
        .unwrap();

    let local_dst_ed = mounted.named_node("local_dst_ed").unwrap();
    let local_dst_path = mounted
        .node_write_binding(local_dst_ed, "value")
        .unwrap()
        .path;
    assert_eq!(store.secret_str(local_dst_path), Some("initial-local"));

    // 1. Copying a secret extern or local secret into a secret target fails closed.
    let actions = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("copy_secret_to_local").unwrap(),
    );
    assert!(actions.is_empty());
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.secret_str(local_dst_path), Some("initial-local"));

    let actions = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("concat_secret_to_local").unwrap(),
    );
    assert!(actions.is_empty());
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.secret_str(local_dst_path), Some("initial-local"));

    // 2. Writing a secret RHS into a secret host write-intent must not emit any HostAction.
    let actions = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("copy_secret_to_host_intent").unwrap(),
    );
    assert!(
        actions.is_empty(),
        "secret RHS must not emit host edit: {actions:?}"
    );
    assert_eq!(store.secret_str(dst), Some("top-secret-dst"));

    // 3. Copying secret into public target fails closed.
    let _ = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("copy_secret_to_public").unwrap(),
    );
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(node_text(&tree, mounted.named_node("pub_out").unwrap()), "");

    // 4. Clearing a local secret slot with a public literal succeeds cleanly.
    let _ = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("clear_local").unwrap(),
    );
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.secret_str(local_dst_path), Some(""));
    assert_eq!(tree.text_edit(local_dst_ed).unwrap().draft(), "");

    // 5. Clearing a host secret slot via write-intent with public literal "" succeeds without leaking secrets.
    let actions = dispatch_click(
        &mut tree,
        &mut store,
        &mounted,
        mounted.named_node("clear_host_intent").unwrap(),
    );
    assert_eq!(actions.len(), 1);
    let serialized = format!("{actions:?}");
    assert!(!serialized.contains("top-secret-src"));
    assert!(!serialized.contains("top-secret-dst"));
}

#[test]
fn scoped_partial_rebuild_preserves_secret_slots_without_plain_instance_copies() {
    let bundle = compile_app(
        r#"@fret(1)
extern show_extra: Bool = "ui.show_extra"
state global_pw: String = "g-init"

component BackingBox(inout backing_pw: String = state("b-init")) {
    text_input &backing_ed(value <=>? backing_pw, secret: true, w: 120dp, h: 32dp)
}

export component App() {
    state local_pw: String = "l-init"
    col {
        text_input &global_ed(value <=> global_pw, secret: true, w: 120dp, h: 32dp)
        text_input &local_ed(value <=> local_pw, secret: true, w: 120dp, h: 32dp)
        BackingBox &backing_ed()
        text &leak_g(global_pw)
        text &leak_l(local_pw)
        if (show_extra) {
            col &extra_scope {
                text_input(value <=> local_pw, secret: true, w: 120dp, h: 32dp)
                BackingBox()
                text("extra-branch")
            }
        }
    }
}
"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show = store.path("ui.show_extra");
    assert!(store.set(show, false.into()));

    let mut mounted = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[show]),
        )
        .unwrap();

    let global_ed = mounted.named_node("global_ed").unwrap();
    let local_ed = mounted.named_node("local_ed").unwrap();
    let backing_ed = mounted.named_node("backing_ed").unwrap();
    let global_path = mounted.node_write_binding(global_ed, "value").unwrap().path;
    let local_path = mounted.node_write_binding(local_ed, "value").unwrap().path;
    let backing_path = mounted
        .node_write_binding(backing_ed, "value")
        .unwrap()
        .path;

    assert!(store.set_secret_str(global_path, "GLOBAL-LIVE-99"));
    assert!(store.set_secret_str(local_path, "LOCAL-LIVE-88"));
    assert!(store.set_secret_str(backing_path, "BACKING-LIVE-77"));
    mounted.flush(&mut tree, &mut store).unwrap();

    // Trigger scoped partial rebuild via `if (show_extra)` branch toggle (true -> false).
    for flag in [true, false, true] {
        assert!(store.set(show, flag.into()));
        mounted.flush(&mut tree, &mut store).unwrap();

        let g_ed = mounted.named_node("global_ed").unwrap();
        let l_ed = mounted.named_node("local_ed").unwrap();
        let b_ed = mounted.named_node("backing_ed").unwrap();
        assert_eq!(tree.text_edit(g_ed).unwrap().draft(), "GLOBAL-LIVE-99");
        assert_eq!(tree.text_edit(l_ed).unwrap().draft(), "LOCAL-LIVE-88");
        assert_eq!(tree.text_edit(b_ed).unwrap().draft(), "BACKING-LIVE-77");
        assert_eq!(node_text(&tree, mounted.named_node("leak_g").unwrap()), "");
        assert_eq!(node_text(&tree, mounted.named_node("leak_l").unwrap()), "");
        assert!(store.public_value(global_path).is_none());
        assert!(store.public_value(local_path).is_none());
        assert!(store.public_value(backing_path).is_none());

        // Plain instance maps / mounted debug state must NEVER contain secret text.
        let dump = format!("{mounted:?}");
        for secret in [
            "g-init",
            "l-init",
            "b-init",
            "GLOBAL-LIVE-99",
            "LOCAL-LIVE-88",
            "BACKING-LIVE-77",
        ] {
            assert!(
                !dump.contains(secret),
                "leaked {secret:?} into mounted instance state on toggle={flag}"
            );
        }
    }
}

#[test]
fn secret_editors_hydrate_across_inout_context_global_and_reject_composite_projections() {
    // 1. Direct inout, 2-level forwarded inout, provide/consume inout context, and global state.
    let bundle = compile_app(
        r#"@fret(1)
extern host_pw: String = "auth.pw"
state global_pin: String = "init-global"
context vault_secret: String = ""

component LeafInout(inout v: String) {
    col {
        text_input &ed_inout(value <=> v, secret: true, w: 120dp, h: 32dp)
        text &leak_inout(v)
    }
}

component MidInout(inout v: String) {
    LeafInout(v <=> v)
}

component ContextLeaf() {
    consume inout vault_secret as v
    col {
        text_input &ed_ctx(value <=>? v, secret: true, w: 120dp, h: 32dp)
        text &leak_ctx(v)
    }
}

export component App() {
    state local_ctx_secret: String = "init-ctx"
    col {
        MidInout &mid_box(v <=> host_pw)
        text_input &ed_global(value <=> global_pin, secret: true, w: 120dp, h: 32dp)
        frame &ctx_box {
            provide vault_secret <=> local_ctx_secret
            ContextLeaf()
        }
    }
}
"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let host_pw = store.path("auth.pw");
    assert!(store.set(host_pw, "host-2level-pw".into()));
    assert!(store.set_privacy(host_pw, PathPrivacy::Secret));

    let mut mounted = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[host_pw]),
        )
        .unwrap();

    let mid_box = mounted.named_node("mid_box").unwrap();
    let [ed_inout, leak_inout]: [_; 2] = tree.children(mid_box).try_into().unwrap();
    let ctx_box = mounted.named_node("ctx_box").unwrap();
    let [ctx_col]: [_; 1] = tree.children(ctx_box).try_into().unwrap();
    let [ed_ctx, leak_ctx]: [_; 2] = tree.children(ctx_col).try_into().unwrap();
    let ed_global = mounted.named_node("ed_global").unwrap();
    assert_eq!(tree.text_edit(ed_inout).unwrap().draft(), "host-2level-pw");
    assert_eq!(tree.text_edit(ed_ctx).unwrap().draft(), "init-ctx");
    assert_eq!(tree.text_edit(ed_global).unwrap().draft(), "init-global");
    assert_eq!(node_text(&tree, leak_inout), "");
    assert_eq!(node_text(&tree, leak_ctx), "");

    // Live mutations propagate through both 2-level forwarded inout AND provide/consume inout context!
    let ctx_path = mounted.node_write_binding(ed_ctx, "value").unwrap().path;
    assert_eq!(store.privacy(ctx_path), Some(PathPrivacy::Secret));
    assert!(store.set_secret_str(host_pw, "host-updated-pw"));
    assert!(store.set_secret_str(ctx_path, "ctx-updated-pw"));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_edit(ed_inout).unwrap().draft(), "host-updated-pw");
    assert_eq!(tree.text_edit(ed_ctx).unwrap().draft(), "ctx-updated-pw");
    assert_eq!(node_text(&tree, leak_inout), "");
    assert_eq!(node_text(&tree, leak_ctx), "");

    // 2. Indirect composite field projection forwarded through an inout param must be rejected at mount!
    let indirect_composite = compile_app(
        r#"@fret(1)
struct FormState { token: String, label: String }

component SecretField(inout value: String) {
    text_input &ed(value <=> value, secret: true, w: 120dp, h: 32dp)
}

export component App() {
    state form: FormState = { token: "t", label: "public-label" }
    SecretField(value <=> form.token)
}
"#,
    );
    let mut err_tree = UiTree::new();
    let mut err_store = DataStore::new();
    let err = indirect_composite
        .mount(
            "App",
            &mut err_tree,
            &mut err_store,
            BundleMountOptions::default(),
        )
        .unwrap_err();
    assert_eq!(err.diagnostic_code(), "E410", "{err:?}");
}

#[test]
fn cold_mount_protects_local_secret_from_frame_zero_on_trusted_and_sandboxed_mounts() {
    let source = r#"@fret(1)
export component App() {
    state s: String = "frame0-secret"
    col {
        text_input &ed(value <=> s, secret: true, w: 120dp, h: 32dp)
        text &leak(s, w: 120dp, h: 20dp)
    }
}
"#;
    let bundle = compile_app(source);
    let ns = fret_data::MountId("mod.local-secret".into());
    let policy = fret_data::SandboxPolicy::for_mount(ns.clone());

    for sandboxed in [false, true] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut options = BundleMountOptions::default();
        if sandboxed {
            options.namespace = Some(&ns);
            options.sandbox = Some(&policy);
        }

        let mut mounted = bundle.mount("App", &mut tree, &mut store, options).unwrap();
        let ed = mounted.named_node("ed").unwrap();
        let leak = mounted.named_node("leak").unwrap();

        // Frame 0: non-secret sibling NEVER sees "frame0-secret", masked editor hydrates cleanly!
        assert_eq!(
            node_text(&tree, leak),
            "",
            "sandboxed={sandboxed}: frame 0 leak"
        );
        assert_eq!(
            tree.text_edit(ed).unwrap().draft(),
            "frame0-secret",
            "sandboxed={sandboxed}: frame 0 hydration"
        );
        assert!(!format!("{mounted:?}").contains("frame0-secret"));

        // Post-flush, live secret update, and hot reload remain 100% consistent.
        let s_path = mounted.node_write_binding(ed, "value").unwrap().path;
        assert_eq!(store.privacy(s_path), Some(PathPrivacy::Secret));
        assert!(store.public_value(s_path).is_none());

        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(node_text(&tree, leak), "");
        assert_eq!(tree.text_edit(ed).unwrap().draft(), "frame0-secret");

        assert!(store.set_secret_str(s_path, "updated-secret"));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(node_text(&tree, leak), "");
        assert_eq!(tree.text_edit(ed).unwrap().draft(), "updated-secret");

        mounted
            .reload(&bundle, "App", &mut tree, &mut store, options)
            .unwrap();
        let ed = mounted.named_node("ed").unwrap();
        let leak = mounted.named_node("leak").unwrap();
        assert_eq!(node_text(&tree, leak), "");
        assert_eq!(tree.text_edit(ed).unwrap().draft(), "updated-secret");
        assert!(!format!("{mounted:?}").contains("updated-secret"));
    }
}
