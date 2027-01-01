use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, compile_package};
use fret_core::{ChangeSource, CommitPolicy, EditMode, EditPhase, UiTree, ValueEdit};
use fret_data::{
    BlueprintDraft, DataStore, MountId, PathPrivacy, SandboxPolicy,
    asset::{AssetBytes, AssetUri, LoadOutcome, MemoryAssetProvider, load_blueprint_with_policy},
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle, ModArchive, MountedBundle},
};
use fret_loader::{BundleRole, MountProfile};

const HOST: &str = r#"@fret(1)
extern public_title: String = "host.title"
extern readonly private_title: String = "host.secret"
action save() = "host.save"
export component Main() {
    col {
        text &editor(value <=> public_title)
        text_input &secret(value: private_title, secret: true, w: 80dp, h: 20dp)
        row &card(opacity: 0.8) as export part card: Skin<Paint, Composite, Typography, Transform, Motion>
        row &private(opacity: 0.9) as part private: Skin<Paint>
    }
}
"#;

fn package(source: &str, target: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'theme']\n");
    fs.insert_text("host/fret.toml", "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n");
    fs.insert_text("host/src/main.fret", HOST);
    fs.insert_text("theme/fret.toml", format!("[package]\nname = 'theme'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '{target}'\n"));
    fs.insert_text("theme/src/main.fret", format!("@fret(1)\n{source}"));
    fs
}

fn compile_mod(source: &str) -> CompileOutput {
    compile_package(
        &package(source, ">=1.0, <2.0"),
        "theme",
        None,
        &CompileOptions::default().with_pack_mod(true),
    )
}

fn archive(source: &str, profile: &MountProfile) -> ModArchive {
    let output = compile_mod(source);
    let bytes = output
        .fretpak
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    ModArchive::from_fretpak(&bytes, profile).unwrap()
}

fn mount_host(tree: &mut UiTree, store: &mut DataStore, profile: MountProfile) -> MountedBundle {
    mount_host_source(tree, store, profile, HOST)
}

fn mount_host_source(
    tree: &mut UiTree,
    store: &mut DataStore,
    profile: MountProfile,
    source: &str,
) -> MountedBundle {
    let mut fs = package("", ">=1.0, <2.0");
    fs.insert_text("host/src/main.fret", source);
    let title = store.path("host.title");
    let secret = store.path("host.secret");
    assert!(store.set(title, "Trusted HUD".into()));
    assert!(store.set(secret, "Private profile".into()));
    assert!(store.set_privacy(secret, PathPrivacy::Secret));
    let bundle =
        FretBundle::compile_package(&fs, "host", None, &CompileOptions::default()).unwrap();
    bundle
        .mount(
            "Main",
            tree,
            store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("host"))
                .with_extern_paths(&[title, secret])
                .with_actions(&["host.save"])
                .with(|options| options.profile = profile),
        )
        .unwrap()
}

fn authoring_policy() -> SandboxPolicy {
    SandboxPolicy::for_mount(MountId("mod.editor".into()))
}

#[test]
fn app_and_mod_share_a_tree_with_separate_authority() {
    let profile = MountProfile::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut host = mount_host(&mut tree, &mut store, profile);
    let card = host.named_node("card").unwrap();
    let private = host.named_node("private").unwrap();
    let editor = host.named_node("editor").unwrap();
    let secret = host.named_node("secret").unwrap();
    let before = host.pool_watermark();
    let overlay = archive(
        "@mod override Main { part card { opacity: 0.35 } }",
        &profile,
    );
    assert_eq!(overlay.bundle().header().role, BundleRole::Mod);
    assert!(overlay.bundle().host_bus().is_none());
    let id = host
        .mount_mod(&overlay, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    host.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(card).unwrap().opacity, 0.35);
    assert_eq!(tree.style(private).unwrap().opacity, 0.9);
    assert_eq!(tree.text_content(editor).unwrap().as_str(), "Trusted HUD");
    assert!(tree.secret_text(secret));
    assert_eq!(tree.text_edit(secret).unwrap().draft(), "Private profile");
    assert!(
        store
            .public_value(store.find_path("host.secret").unwrap())
            .is_none()
    );
    assert!(tree.edit_bound_value(
        editor,
        "value",
        ValueEdit {
            mode: EditMode::Absolute("Local edit".into()),
            phase: EditPhase::Commit,
            trigger: CommitPolicy::Change,
            source_kind: ChangeSource::Keyboard,
        }
    ));
    assert_eq!(
        store.publish_frame(&mut tree, []).unwrap().actions().len(),
        1
    );

    host.unmount_mod(id, &mut tree).unwrap();
    host.flush(&mut tree, &mut store).unwrap();
    assert_eq!(host.pool_watermark(), before);
    assert_eq!(host.named_node("card"), Some(card));
    assert_eq!(tree.style(card).unwrap().opacity, 0.8);
}

#[test]
fn mod_role_rejects_even_unreferenced_host_declarations() {
    for declaration in [
        "extern value: String = \"host.title\"",
        "extern readonly value: String = \"host.secret\"",
        "action send() = \"host.save\"",
        "state mood: Int = 1",
        "computed score: Int = 1",
        "context name: String = \"default\"",
        "component Unused() { row }",
        "component Unused() { host_slot(key: \"overlay\") }",
        "keymap Empty {}",
    ] {
        let output = compile_mod(&format!(
            "{declaration}\n@mod override Main {{ part card {{ opacity: 0.5 }} }}"
        ));
        assert!(output.fretpak.is_none(), "{declaration}");
        assert!(
            output.diagnostics.iter().any(|item| item.code == "E507"),
            "{declaration}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn mod_cannot_attach_private_parts_or_request_ungranted_capabilities() {
    for (part, property) in [
        ("private", "opacity: 0.4"),
        ("card", "w: 32dp"),
        ("card", "a11y_hidden: true"),
        ("card", "hit: .none"),
    ] {
        let output = compile_mod(&format!(
            "@mod override Main {{ part {part} {{ {property} }} }}"
        ));
        assert!(output.fretpak.is_none(), "{part}: {property}");
        assert!(
            output.diagnostics.iter().any(|item| item.code == "E412"),
            "{:?}",
            output.diagnostics
        );
    }
}

#[test]
fn mod_motion_cannot_emit_host_events_or_cues() {
    for directive in [
        r#"@cue(haptic: "selection")"#,
        r#"@focus(scope: .trap)"#,
        r#"@animation(frames: pulse, track: "danger", duration: 100ms, reduced_motion: .keep)"#,
        r#"@animation(frames: pulse, track: "danger", duration: 100ms, iterations: .infinite)"#,
    ] {
        let output = compile_mod(&format!(
            r#"
keyframes pulse {{ from {{ opacity: 0.5 }} to {{ opacity: 0.8 }} }}
@mod override Main {{ part card {{ {directive} }} }}
"#
        ));
        assert!(output.fretpak.is_none(), "{directive}");
        assert!(!output.diagnostics.is_empty());
    }
    let output = compile_mod("keyframes pulse { to { opacity: 0.8; emit save() } }");
    assert!(output.fretpak.is_none());
    assert!(output.diagnostics.iter().any(|item| item.code == "E504"));
}

#[test]
fn mod_profile_rechecks_compositing_before_publishing() {
    let generous = MountProfile::default();
    let output = compile_mod("@mod override Main { part card { backdrop_blur: 12dp } }");
    let bytes = output
        .fretpak
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
    let candidate = ModArchive::from_fretpak(&bytes, &generous).unwrap();
    let tight = generous.with(|profile| profile.max_mod_blur_radius_dp = 8.0);
    assert!(ModArchive::from_fretpak(&bytes, &tight).is_err());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut host = mount_host(&mut tree, &mut store, tight);
    let prior = archive(
        "@mod override Main { part card { opacity: 0.5 } }",
        &generous,
    );
    host.mount_mod(&prior, &mut tree, &mut store).unwrap();
    let before = host.pool_watermark();
    let card = host.named_node("card").unwrap();
    assert!(host.mount_mod(&candidate, &mut tree, &mut store).is_err());
    host.flush(&mut tree, &mut store).unwrap();
    assert_eq!(host.pool_watermark(), before);
    assert_eq!(tree.style(card).unwrap().opacity, 0.5);
    assert_eq!(tree.style(card).unwrap().backdrop_blur, 0.0);
}

#[test]
fn restricted_source_loader_enforces_path_boundaries_and_parse_limits() {
    const SOURCE: &[u8] = b"@fret(1)\nexport component Main() { col { row { text(\"hello\") } } }";
    let mut assets = MemoryAssetProvider::default();
    let page = AssetUri::new("pages/editor/main.fret").unwrap();
    let sibling = AssetUri::new("pages/editors/main.fret").unwrap();
    assets
        .insert(page.as_str(), AssetBytes::Static(SOURCE))
        .unwrap();
    assets
        .insert(sibling.as_str(), AssetBytes::Static(SOURCE))
        .unwrap();
    let mut policy = authoring_policy();
    policy.allow_asset_prefix("pages/editor/");
    assert!(matches!(
        load_blueprint_with_policy(&mut assets, &page, &policy).unwrap(),
        LoadOutcome::Ready(_)
    ));
    let denied = load_blueprint_with_policy(&mut assets, &sibling, &policy).unwrap_err();
    assert!(denied.message.contains(sibling.as_str()));
    policy.limits.max_depth = 2;
    let too_deep = load_blueprint_with_policy(&mut assets, &page, &policy).unwrap_err();
    assert!(too_deep.message.contains("depth"), "{too_deep}");
}

#[test]
fn restricted_source_mount_admits_the_app_entry_and_rejects_unknown_entries() {
    let source = parse_blueprint("@fret(1)\nexport component Main() { row &panel }").unwrap();
    let draft = BlueprintDraft::new(source);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let parent = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let mut mount = draft
        .mount(
            &mut tree,
            &mut store,
            "Main",
            Some(MountId("mod.editor".into())),
            &authoring_policy(),
        )
        .unwrap();
    assert!(mount.named_node("panel").is_some());
    mount.unmount(&mut tree, &mut store);
    let error = draft
        .mount(
            &mut tree,
            &mut store,
            "Missing",
            Some(MountId("mod.editor".into())),
            &authoring_policy(),
        )
        .unwrap_err();
    assert!(
        error.iter().any(|issue| issue.message().contains("entry")),
        "{error:?}"
    );
    assert!(tree.children(parent).is_empty());
}

#[test]
fn fixed_pixel_mod_outline_tracks_density_clamp_both_ways() {
    use fret_core::layout::ViewportMetrics;
    use fret_data::SurfaceEnvironment;

    let profile = MountProfile::default();
    let decoration = archive(
        "@mod override Main { part card { outline: { color: #ffffff, width: 8px } } }",
        &profile,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut host = mount_host(&mut tree, &mut store, profile);
    host.mount_mod(&decoration, &mut tree, &mut store).unwrap();
    let card = host.named_node("card").unwrap();
    for (scale, width) in [(1.0, 8.0), (0.5, 4.0), (1.0, 8.0)] {
        host.set_surface_environment(
            SurfaceEnvironment::new(ViewportMetrics::new([800.0, 600.0]), 1.0, 1.0)
                .with_hud_scale(scale),
        );
        host.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(card).unwrap().decoration.unwrap().ring_width,
            width
        );
    }
}

#[test]
fn fixed_pixel_mod_transform_token_tracks_density_clamp_both_ways() {
    use fret_core::layout::ViewportMetrics;
    use fret_data::SurfaceEnvironment;

    let profile = MountProfile::default();
    let transform_mod = archive(
        r#"tokens ModPalette { space: Length = 12px }
@mod override Main { part card { x: $ModPalette.space } }"#,
        &profile,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut host = mount_host(&mut tree, &mut store, profile);
    host.mount_mod(&transform_mod, &mut tree, &mut store)
        .unwrap();
    let card = host.named_node("card").unwrap();
    for (scale, expected_x) in [(1.0, 12.0), (0.5, 8.0), (1.0, 12.0)] {
        host.set_surface_environment(
            SurfaceEnvironment::new(ViewportMetrics::new([800.0, 600.0]), 1.0, 1.0)
                .with_hud_scale(scale),
        );
        host.flush(&mut tree, &mut store).unwrap();
        let actual_x = tree.transform(card).map_or(0.0, |t| t.translate[0]);
        assert_eq!(actual_x, expected_x, "hud_scale={scale}");
    }
}

#[test]
fn mount_profile_tightened_is_monotonic_and_never_weakens_sandbox_to_trusted() {
    use fret_data::{GpuSurfaceBounds, MountProfile};
    use std::num::NonZeroU32;

    let trusted = MountProfile::trusted();
    assert!(trusted.is_trusted());
    assert!(trusted.sandbox_policy().is_none());
    assert!(trusted.tightened(&MountProfile::Trusted).is_trusted());

    // Passing SandboxPolicy::trusted() into MountProfile::sandboxed must STILL force sandboxed mode.
    let forced = MountProfile::sandboxed(SandboxPolicy::trusted());
    assert!(!forced.is_trusted());
    assert!(forced.sandbox_policy().is_some());

    let mut p1 = authoring_policy();
    p1.limits.max_nodes = 100;
    p1.limits.max_attribute_owners = 16;
    p1.gpu_surface = Some(
        GpuSurfaceBounds::new([1280, 720], 1.5, NonZeroU32::new(2).unwrap())
            .expect("valid GPU surface bounds"),
    );
    let s1 = MountProfile::sandboxed(p1.clone());

    // Trusted -> Sandboxed tightens; Sandboxed -> Trusted NEVER weakens.
    assert!(!trusted.tightened(&s1).is_trusted());
    let still_sandboxed = s1.tightened(&trusted);
    assert!(!still_sandboxed.is_trusted());
    assert_eq!(
        still_sandboxed.sandbox_policy().unwrap().limits.max_nodes,
        100
    );

    // Sandboxed intersect Sandboxed narrows limits and widens worst-case gpu_surface envelope.
    let mut p2 = authoring_policy();
    p2.limits.max_nodes = 250;
    p2.limits.max_attribute_owners = 8;
    p2.gpu_surface = Some(
        GpuSurfaceBounds::new([1920, 600], 2.0, NonZeroU32::new(4).unwrap())
            .expect("valid GPU surface bounds"),
    );
    let s2 = MountProfile::sandboxed(p2);
    let combined = s1.tightened(&s2);
    let combined_policy = combined.sandbox_policy().unwrap();
    assert_eq!(combined_policy.limits.max_nodes, 100);
    assert_eq!(combined_policy.limits.max_attribute_owners, 8);
    let bounds = combined_policy.gpu_surface.unwrap();
    assert_eq!(bounds.attachment_extent(), [1920, 720]);
    assert_eq!(bounds.max_scale(), 2.0);
    assert_eq!(bounds.max_samples_per_pixel(), NonZeroU32::new(4).unwrap());

    // Unproved gpu_surface (None) stays None even when combined with Some(_).
    let mut unproved = authoring_policy();
    unproved.gpu_surface = None;
    let s_unproved = MountProfile::sandboxed(unproved);
    assert!(
        s_unproved
            .tightened(&s1)
            .sandbox_policy()
            .unwrap()
            .gpu_surface
            .is_none()
    );
}

#[test]
fn mod_blur_replaces_the_deferred_host_program() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    let profile = MountProfile::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = HOST.replace(
        "opacity: 0.8",
        "opacity: 0.8, size: 100px, backdrop_blur: 10%",
    );
    let mut host = mount_host_source(&mut tree, &mut store, profile, &source);
    let layer = archive(
        "@mod override Main { part card { backdrop_blur: 4dp } }",
        &profile,
    );
    host.mount_mod(&layer, &mut tree, &mut store).unwrap();
    host.flush(&mut tree, &mut store).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])));
    assert_eq!(
        tree.style(host.named_node("card").unwrap())
            .unwrap()
            .backdrop_blur,
        4.
    );
    assert_eq!(host.lower_fault_count(), 0);
}

#[test]
fn sandboxed_mount_rejects_path_privacy_secret_even_when_explicitly_granted() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let secret = store.path("host.secret");
    assert!(store.set(secret, "top-secret-token".into()));
    assert!(store.set_privacy(secret, PathPrivacy::Secret));

    let mut policy = authoring_policy();
    policy.allow_read("host.secret");
    policy.allow_write("host.secret");

    let namespace = MountId("mod.editor".into());
    for source in [
        r#"@fret(1)
extern readonly secret_val: String = "host.secret"
export component Main() { text(secret_val) }
"#,
        r#"@fret(1)
extern secret_val: String = "host.secret"
export component Main() { text_input(value <=> secret_val, secret: true, w: 120dp, h: 32dp) }
"#,
    ] {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let error = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[secret])
                    .with(|options| {
                        options.namespace = Some(&namespace);
                        options.sandbox = Some(&policy);
                    }),
            )
            .unwrap_err();
        assert_eq!(error.diagnostic_code(), "E410", "{error:?}");
        assert!(
            !error.to_string().contains("namespace"),
            "rejection must come from secret path access, not namespace: {error:?}"
        );
    }

    // Even if a path starts public on a sandboxed mount and is later promoted to
    // PathPrivacy::Secret, a secret: true editor inside a sandboxed mount must not hydrate it.
    let promoted = store.path("host.promoted");
    assert!(store.set(promoted, "initially-public".into()));
    policy.allow_read("host.promoted");
    policy.allow_write("host.promoted");
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern val: String = "host.promoted"
export component Main() {
    col {
        text &plain(val)
        text_input &editor(value <=> val, secret: true, w: 120dp, h: 32dp)
    }
}
"#,
    )
    .unwrap();
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[promoted])
                .with(|options| {
                    options.namespace = Some(&namespace);
                    options.sandbox = Some(&policy);
                }),
        )
        .unwrap();
    let plain = mounted.named_node("plain").unwrap();
    let editor = mounted.named_node("editor").unwrap();
    assert_eq!(
        tree.text_content(plain).unwrap().as_str(),
        "initially-public"
    );

    assert!(store.set_privacy(promoted, PathPrivacy::Secret));
    assert!(store.set_secret_str(promoted, "now-secret"));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(plain).unwrap().as_str(), "");
    assert_eq!(
        tree.text_edit(editor).unwrap().draft(),
        "",
        "revoking access on a masked editor must clear the stale draft"
    );

    // Restoring public visibility recovers normal hydration.
    assert!(store.set_privacy(promoted, PathPrivacy::Public));
    assert!(store.set(promoted, "restored-public".into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.text_content(plain).unwrap().as_str(),
        "restored-public"
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "restored-public");
}

#[test]
fn mod_cannot_import_or_read_a_path_privacy_secret_exported_keyed_table() {
    let host_source = r#"@fret(1)
export extern readonly secret_table: KeyedTable<u64, Number> = "host.secret_table"
export component Main() {
    row &card(opacity: 0.8) as export part card: Skin<Paint>
}
"#;
    let mod_source = r#"@fret(1)
import { secret_table } from "host"
@mod override Main {
    part card { opacity: lookup(secret_table, 7) ?? 0.4 }
}
"#;
    let mut fs = package("", ">=1.0, <2.0");
    fs.insert_text("host/src/main.fret", host_source);
    fs.insert_text("theme/src/main.fret", mod_source);
    let profile = MountProfile::default();
    let host_bundle =
        FretBundle::compile_package(&fs, "host", None, &CompileOptions::default()).unwrap();
    let mod_out = compile_package(
        &fs,
        "theme",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let overlay = ModArchive::from_fretpak(
        mod_out
            .fretpak
            .as_deref()
            .unwrap_or_else(|| panic!("{:#?}", mod_out.diagnostics)),
        &profile,
    )
    .unwrap();

    // 1. Mount-time rejection: when the exported table path is PathPrivacy::Secret, mount_mod fails.
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("host.secret_table");
    let table = store.create_keyed_table();
    store
        .upsert_keyed_entry(
            table,
            fret_data::ValueKey::U64(7),
            fret_data::UiValue::F64(0.15),
        )
        .unwrap();
    store.set_keyed_table(path, table).unwrap();
    assert!(store.set_privacy(path, PathPrivacy::Secret));
    let mut mounted = host_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("host"))
                .with_extern_paths(&[path]),
        )
        .unwrap();
    let err = mounted
        .mount_mod(&overlay, &mut tree, &mut store)
        .unwrap_err();
    assert!(
        matches!(
            err,
            fret_data::runtime::BundleError::Load(fret_loader::LoadError::TokenAbiMismatch)
        ),
        "expected TokenAbiMismatch when importing PathPrivacy::Secret table, got {err:?}"
    );

    // 2. Runtime revocation: promoting an already-imported public table to PathPrivacy::Secret revokes reads.
    assert!(store.set_privacy(path, PathPrivacy::Public));
    mounted.mount_mod(&overlay, &mut tree, &mut store).unwrap();
    mounted.flush(&mut tree, &mut store).unwrap();
    let card = mounted.named_node("card").unwrap();
    assert_eq!(tree.style(card).unwrap().opacity, 0.15);

    assert!(store.set_privacy(path, PathPrivacy::Secret));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_ne!(tree.style(card).unwrap().opacity, 0.15);
}

#[test]
fn generic_mod_broadcast() {
    let src = r#"@fret(1)
import { Helper } from "./helper.fret"
export component Select<T>(value: T) {
    col(opacity: 0.9) as export part card: Skin<Paint> {
        frame(opacity: 0.8) as part private: Skin<Paint>
    }
}
component Branch() @max_depth(3, remaining as rem) {
    col {
        Select::<Int>(value: 42)
        Select::<String>(value: "yes")
        if rem > 0 { Branch() }
    }
}
export component Main() { col { Branch(); Helper() } }
"#;
    let mut fs = package(
        "@mod override Select { part card { opacity: 0.35 } }",
        ">=1.0, <2.0",
    );
    fs.insert_text("host/src/main.fret", src);
    fs.insert_text(
        "host/src/helper.fret",
        r#"@fret(1)
component Select() { frame(opacity:0.8) as export part card: Skin<Paint> }
export component Helper() { Select() }
"#,
    );
    let profile = MountProfile::default();
    let bundle =
        FretBundle::compile_package(&fs, "host", None, &CompileOptions::default()).unwrap();
    let output = compile_package(
        &fs,
        "theme",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let overlay = ModArchive::from_fretpak(
        &output
            .fretpak
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics)),
        &profile,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut host = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|o| o.package = Some("host")),
        )
        .unwrap();
    let mut nodes = vec![host.root()];
    let mut cards = Vec::new();
    let mut private = Vec::new();
    while let Some(id) = nodes.pop() {
        nodes.extend_from_slice(tree.children(id));
        match tree.style(id).unwrap().opacity {
            0.9 => cards.push(id),
            0.8 => private.push(id),
            _ => {}
        }
    }
    assert_eq!(cards.len(), 6);
    assert_eq!(private.len(), 7);
    host.mount_mod(&overlay, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    host.flush(&mut tree, &mut store).unwrap();
    for id in cards {
        assert_eq!(tree.style(id).unwrap().opacity, 0.35);
    }
    for id in private {
        assert_eq!(tree.style(id).unwrap().opacity, 0.8);
    }
}

#[test]
fn mod_line_height_checks_mixed_units_before_mount() {
    for (value, valid) in [
        ("20dp", true),
        ("calc(1rem + 4dp)", true),
        ("calc(12rem + 192dp)", false),
        ("193px", false),
    ] {
        let result = compile_mod(&format!(
            "@mod override Main {{ part card {{ line_height:{value} }} }}"
        ));
        assert_eq!(
            result.fretpak.is_some(),
            valid,
            "{value} {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn mod_line_height_rechecks_scaled_pixels_and_restores_valid_values() {
    use fret_core::{
        NodeKind,
        layout::{LayoutPass, Size, ViewportMetrics},
        text::{LineHeight, ResolvedTextStyle},
    };
    let profile = MountProfile::default();
    let source = HOST
        .replace("col {", "col(line_height:17px) {")
        .replace("row &card(", "text &card(\"sample\",");
    for (expr, dp, rem) in [
        ("110dp", 110., 0.),
        ("7rem", 0., 7.),
        ("calc(4rem + 64dp)", 64., 4.),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut host = mount_host_source(&mut tree, &mut store, profile, &source);
        let card = host.named_node("card").unwrap();
        let overlay = archive(
            &format!("@mod override Main {{part card {{line_height:{expr}}}}}"),
            &profile,
        );
        assert!(
            host.mount_mod(&overlay, &mut tree, &mut store)
                .unwrap()
                .id
                .is_some()
        );
        let mut prior = None;
        for (density, font) in [(1., 1.), (2., 2.), (1., 1.)] {
            let env =
                fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.)
                    .with_hud_scale(density)
                    .with_font_scale(font);
            host.set_surface_environment(env);
            host.flush(&mut tree, &mut store).unwrap();
            let px = dp * density + rem * env.viewport.root_font_size;
            let expected = if px > 192. { 17. } else { px };
            let mut measure = |node, _: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
                if node == card {
                    prior = Some(s.line_height);
                }
                Size {
                    width: 20.,
                    height: 20.,
                }
            };
            tree.layout(LayoutPass::new(env.viewport).with_measure(&mut measure));
            assert_eq!(
                prior,
                Some(LineHeight::Absolute(expected)),
                "{expr} at {density}, {font}"
            );
        }
    }
}

#[test]
fn dynamic_mod_token_line_height() {
    use fret_core::{
        NodeKind,
        layout::{LayoutPass, Size, ViewportMetrics},
        text::{LineHeight, ResolvedTextStyle},
    };
    let mut fs = package(
        r#"import { T } from "host"
export theme active for T {h=110dp}"#,
        ">=1.0, <2.0",
    );
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
export tokens T {h:Length=20dp}
theme active for T {h=22dp}
extern readonly enabled:Bool="enabled"
export component Main(){col(line_height:17px) @theme(apply:active) {
    text &choice("a",line_height:enabled ? $T.h : 250px)
    text &sum("b",line_height:$T.h + 2dp)
    text &large("c",line_height:$T.h + 90dp)
}}"#,
    );
    let bundle =
        FretBundle::compile_package(&fs, "host", None, &CompileOptions::default()).unwrap();
    let output = compile_package(
        &fs,
        "theme",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let archive = ModArchive::from_fretpak(
        &output
            .fretpak
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics)),
        &MountProfile::default(),
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let enabled = store.path("enabled");
    assert!(store.set(enabled, true.into()));
    let mut ui = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|o| o.package = Some("host"))
                .with_schema_names(&["T"])
                .with_extern_paths(&[enabled]),
        )
        .unwrap();
    let ids = ["choice", "sum", "large"].map(|name| ui.named_node(name).unwrap());
    let id = ui
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    let mut seen = [None; 3];
    for (density, active, unload, expected) in [
        (1., true, false, [110., 112., 17.]),
        (2., true, false, [17., 17., 17.]),
        (2., false, false, [250., 17., 17.]),
        (1., true, false, [110., 112., 17.]),
        (2., true, true, [44., 48., 224.]),
    ] {
        if unload {
            ui.unmount_mod(id, &mut tree).unwrap();
        }
        let _ = store.set(enabled, active.into());
        let env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.)
            .with_hud_scale(density);
        ui.set_surface_environment(env);
        ui.flush(&mut tree, &mut store).unwrap();
        let mut measure = |node, _: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if let Some(i) = ids.iter().position(|&id| id == node) {
                seen[i] = Some(s.line_height);
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(env.viewport).with_measure(&mut measure));
        assert_eq!(seen, expected.map(|px| Some(LineHeight::Absolute(px))));
    }
}
