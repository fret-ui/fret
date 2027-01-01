use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::layout::ContainerTopology;
use fret_loader::{
    DOMAIN_CONTENT, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, MountProfile, blake3_128_domain,
};
use fret_render::Color;

use super::*;

#[test]
fn constant_length_unit_edits_relink_surviving_display_rows() {
    use crate::{SurfaceEnvironment, UiValue};
    use fret_core::layout::ViewportMetrics;

    let compile = |length| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() {{
    col &list {{ for item in items key item {{ frame(radius: {length}) }} }}
}}"#
        ))
        .unwrap()
    };
    let base = SurfaceEnvironment::new(ViewportMetrics::new([800., 600.]), 1., 1.);
    let scene = |bundle: &FretBundle, env, count| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        let values = (1..=count).map(UiValue::I64).collect::<Vec<_>>();
        assert!(store.set(items, UiValue::from(values)));
        let options = BundleMountOptions::default().with_environment(env);
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                options.with_extern_paths(&[items]),
            )
            .unwrap();
        let ids = tree.children(mount.named_node("list").unwrap()).to_vec();
        assert_eq!(ids.len(), count as usize);
        (mount, tree, store, ids)
    };
    for (from, to, relink) in [
        ("8px", "8dp", true),
        ("8dp", "8rem", true),
        ("8rem", "8dp", true),
        ("8dp", "8px", true),
        ("8dp", "9dp", false),
    ] {
        let (old, next) = (compile(from), compile(to));
        for count in [1, 2] {
            let (mut mount, mut tree, mut store, ids) = scene(&old, base, count);
            let paths = [store.path("items")];
            let options = BundleMountOptions::default()
                .with_environment(base)
                .with_extern_paths(&paths);
            let plan = mount
                .prepare_presentation_reload(&next, "Main", &tree, &store, options)
                .unwrap();
            assert_eq!(plan.relink, relink, "{from} -> {to}");
            mount
                .publish_presentation_reload(plan, &mut tree, &mut store)
                .unwrap();
            assert_eq!(tree.children(mount.named_node("list").unwrap()), ids);
            assert_matches_rebuild(&mount, &next);
            for env in [
                base,
                base.with_hud_scale(2.),
                base,
                base.with(|env| env.viewport = env.viewport.with_root_font_size(24.)),
            ] {
                mount.set_surface_environment(env);
                mount.flush(&mut tree, &mut store).unwrap();
                assert_eq!(tree.children(mount.named_node("list").unwrap()), ids);
                let (_, cold, _, fresh) = scene(&next, env, count);
                for (&id, fresh) in ids.iter().zip(fresh) {
                    assert_eq!(
                        tree.style(id),
                        cold.style(fresh),
                        "{from} -> {to} at {env:?} for {id:?}"
                    );
                }
            }
        }
    }
}

// Group IDs and swap-remove order depend on history. Compare by ROM site and
// live membership, ignoring cached groups whose last reader has retired.
fn template_members(
    mount: &MountedBundle,
    readers: &TemplateReaders,
) -> FxHashMap<(u16, u32), FxHashSet<u32>> {
    let mut sites = FxHashMap::default();
    let mut groups = FxHashSet::default();
    let mut seen = FxHashSet::default();
    assert_eq!(readers.sites.len(), readers.groups.len());
    for (&site, &group) in &readers.sites {
        assert!(groups.insert(group));
        let members = &readers.groups[group as usize];
        for (position, &index) in members.iter().enumerate() {
            assert!(seen.insert(index), "multiple tickets for node {index}");
            let node = mount
                .bundle
                .nodes
                .get(index as usize)
                .expect("vacant member");
            assert_eq!(
                (mount.bundle.instances[node.instance].owner, node.record),
                site
            );
            assert_eq!(readers.positions[index as usize], (group, position as u32));
        }
        if !members.is_empty() {
            sites.insert(site, members.iter().copied().collect());
        }
    }
    for (index, &(group, position)) in readers.positions.iter().enumerate() {
        if group == UNUSED {
            assert_eq!(position, 0);
            assert!(!seen.contains(&(index as u32)));
        } else {
            assert!(
                mount.bundle.nodes.get(index).is_some(),
                "ticket for vacant slot {index}"
            );
            assert_eq!(
                readers.groups[group as usize][position as usize],
                index as u32
            );
        }
    }
    sites
}

pub(in crate::runtime::mount) fn assert_matches_rebuild(
    mount: &MountedBundle,
    bundle: &FretBundle,
) {
    assert_eq!(
        mount.bundle.rom.as_ref(),
        &rom::Templates::read(bundle).unwrap()
    );
    let actual = &mount.bundle.lifecycle.presentation_sites;
    let fresh = Sites::build(mount);
    assert_eq!(
        template_members(mount, &actual.templates),
        template_members(mount, &fresh.templates)
    );
    assert_eq!(actual.slots, fresh.slots);
    assert_eq!(actual.shared, fresh.shared);
    assert_eq!(actual.tokens, fresh.tokens);
    assert_eq!(actual.metrics, fresh.metrics);
    assert_eq!(actual.skins, fresh.skins);
    assert_eq!(actual.motion, fresh.motion);
    assert_eq!(actual.template_inks, fresh.template_inks);
}

fn swap_two_ink_slots(source: &str) -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source);
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let mut bytes = output
        .fretb
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
    let profile = MountProfile::default();
    let original = FretBundle::from_fretb(&bytes, &profile).unwrap();
    let inks = original.section_entry(SectionKind::InkAndGradient).unwrap();
    let ink_start = inks.byte_offset as usize;
    assert_eq!(SafeBytes::new(&bytes[ink_start..]).u32_le(0), Some(2));
    let (first, second) = bytes[ink_start + 16..ink_start + 48].split_at_mut(16);
    first.swap_with_slice(second);

    let rom = rom::Templates::read(&original).unwrap();
    let section = original.section_entry(SectionKind::TemplateRom).unwrap();
    let raw = &mut bytes[section.byte_offset as usize..][..section.byte_len as usize];
    let header = SafeBytes::new(raw);
    let components = header.count(0).unwrap();
    let globals = header.count(12).unwrap();
    let tables = header.count(4).unwrap() + header.count(8).unwrap();
    let mut cursor = 16;
    for (count, trailing_tables) in [(components, tables), (globals, 0)] {
        for _ in 0..count {
            let header = SafeBytes::new(&raw[cursor..cursor + 16]);
            let owner = &rom.owners[&header.short(0).unwrap()];
            let start = cursor + 16 + owner.record_bytes;
            cursor = start + 20 * owner.bindings.len();
            for row in raw[start..cursor].as_chunks_mut::<20>().0 {
                let handle = SafeBytes::new(row).word(16).unwrap();
                if row[13] == 3 && InkSlotId(handle).is_static() {
                    row[16..].copy_from_slice(&(handle ^ 1).to_le_bytes());
                }
            }
        }
        cursor += trailing_tables * 24;
    }
    assert_eq!(cursor, raw.len());
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        &bytes[..FRETB_DIGEST_OFFSET],
        &bytes[FRETB_HEADER_LEN..],
    );
    bytes[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
    FretBundle::from_fretb(&bytes, &profile).unwrap()
}

#[test]
fn ink_patches_match_a_rebuild_across_owners_and_palette_permutations() {
    let uniform = r##"@fret(1)
component Swatch() { frame(bg: #23324b, border_color: #23324b) }
component Backdrop() { frame(bg: #23324b) }
computed theme_ink: Color = #23324b
export component Main() {
    col {
        Swatch()
        Backdrop()
        frame(bg: theme_ink)
    }
}
"##;
    let grown = uniform.replacen("#23324b", "#e77c95", 2);
    let more_accent = grown.replace(
        "Backdrop() { frame(bg: #23324b)",
        "Backdrop() { frame(bg: #e77c95)",
    );
    let [original, grown, more_accent_bundle] = [uniform, grown.as_str(), more_accent.as_str()]
        .map(|source| FretBundle::compile_single_module(source).unwrap());
    let swapped = swap_two_ink_slots(&more_accent);
    assert_eq!(more_accent_bundle.constant_rows(), swapped.constant_rows());
    let swapped_rom = rom::Templates::read(&swapped).unwrap();
    let global = swapped_rom.globals[0];
    assert_ne!(
        rom::Templates::read(&more_accent_bundle).unwrap().owners[&global].bindings,
        swapped_rom.owners[&global].bindings
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = original
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let rom_address = Arc::as_ptr(&mount.bundle.rom);
    for (bundle, affected) in [
        (&grown, 1),
        (&more_accent_bundle, 1),
        (&swapped, 0),
        (&more_accent_bundle, 0),
        (&original, 2),
    ] {
        mount
            .reload(bundle, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(Arc::as_ptr(&mount.bundle.rom), rom_address);
        assert_eq!(mount.last_flush_node_count(), affected);
        assert_matches_rebuild(&mount, bundle);
    }
}

#[test]
fn pool_edits_reach_the_skin_and_keyframe_readers_of_unchanged_handles() {
    let source = r##"@fret(1)
component Primer() {
    col {
        frame(bg: #23324b)
        frame(bg: #e77c95)
    }
}
skin Readout { bg: #23324b }
keyframes pulse { from { bg: #23324b } to { bg: #23324b } }
export component Main() {
    col {
        Primer()
        frame &sample(skin: Readout)
        frame &signal @animation(track: "pulse", frames: pulse, duration: 1s, curve: .linear, fill: .both)
    }
}
"##;
    let resized = source
        .replace("#23324b", "#3a6b8c")
        .replace("#e77c95", "#3a6b8c");
    let skin_edit = source.replace(
        "skin Readout { bg: #23324b }",
        "skin Readout { bg: #e77c95 }",
    );
    let [original, resized, skin_edit] = [source, resized.as_str(), skin_edit.as_str()]
        .map(|source| FretBundle::compile_single_module(source).unwrap());
    assert_ne!(
        original.section(SectionKind::TemplateRom),
        resized.section(SectionKind::TemplateRom)
    );
    assert_eq!(
        original.section(SectionKind::SkinAndKeyframe),
        resized.section(SectionKind::SkinAndKeyframe)
    );
    assert_ne!(
        original.section(SectionKind::SkinAndKeyframe),
        skin_edit.section(SectionKind::SkinAndKeyframe)
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = original
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let sample = mount.named_node("sample").unwrap();
    let signal = mount.named_node("signal").unwrap();
    let rom_address = Arc::as_ptr(&mount.bundle.rom);
    assert!(tree.tick_animations(0.25));
    mount
        .reload(&resized, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(Arc::as_ptr(&mount.bundle.rom), rom_address);
    assert_eq!(mount.last_flush_node_count(), 4);
    assert_matches_rebuild(&mount, &resized);
    let blue = Color::from_srgb8(0x3a, 0x6b, 0x8c, 0xff);
    assert_eq!(tree.style(sample).unwrap().background, blue);
    assert!(tree.tick_animations(0.25));
    assert_eq!(tree.style(signal).unwrap().background, blue);

    assert!(
        mount
            .prepare_presentation_reload(&skin_edit, "Main", &tree, &store, options)
            .is_none()
    );
    mount
        .reload(&skin_edit, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_matches_rebuild(&mount, &skin_edit);
    assert_eq!(
        tree.style(sample).unwrap().background,
        Color::from_srgb8(0xe7, 0x7c, 0x95, 0xff)
    );
}

#[test]
fn palette_patching_rejects_non_ink_rom_and_gradient_edits() {
    let source = r##"@fret(1)
export component Main() {
    col {
        frame &accent(bg: #23324b)
        row { frame(bg: #23324b) }
        row &body { frame(bg: linear_gradient(90deg, [(#ff0000, 0%), (#0000ff, 100%)])) }
    }
}
"##;
    let gradient = source
        .replace("#ff0000", "#00ff00")
        .replacen("#23324b", "#e77c95", 1);
    let non_ink = source.replace("row &body", "col &body");
    let [original, gradient, non_ink] = [source, gradient.as_str(), non_ink.as_str()]
        .map(|source| FretBundle::compile_single_module(source).unwrap());
    let options = BundleMountOptions::default();
    for (next, topology, color) in [
        (
            &gradient,
            ContainerTopology::Row,
            Color::from_srgb8(0xe7, 0x7c, 0x95, 0xff),
        ),
        (
            &non_ink,
            ContainerTopology::Col,
            Color::from_srgb8(0x23, 0x32, 0x4b, 0xff),
        ),
    ] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = original
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert!(mount.same_linkage(next));
        assert_ne!(
            mount.bundle.program.section(SectionKind::TemplateRom),
            next.section(SectionKind::TemplateRom)
        );
        assert!(
            mount
                .prepare_presentation_reload(next, "Main", &tree, &store, options)
                .is_none()
        );
        mount
            .reload(next, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_matches_rebuild(&mount, next);
        assert_eq!(
            tree.style(mount.named_node("accent").unwrap())
                .unwrap()
                .background,
            color
        );
        let body = mount.named_node("body").unwrap();
        assert_eq!(tree.style(body).unwrap().topology, Some(topology));
    }
}

#[test]
fn solid_ink_patching_preserves_a_shared_rom_snapshot() {
    let source = r##"@fret(1)
export component Main() {
    col {
        frame(bg: #23324b)
        frame(bg: #23324b)
    }
}
"##;
    let edited = source.replacen("#23324b", "#e77c95", 1);
    let [original, edited] =
        [source, edited.as_str()].map(|source| FretBundle::compile_single_module(source).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = original
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let snapshot = Arc::clone(&mount.bundle.rom);
    assert!(
        mount
            .prepare_presentation_reload(&edited, "Main", &tree, &store, options)
            .is_some()
    );
    mount
        .reload(&edited, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.last_flush_node_count(), 1);
    assert!(!Arc::ptr_eq(&mount.bundle.rom, &snapshot));
    assert_eq!(snapshot.as_ref(), &rom::Templates::read(&original).unwrap());
    assert_matches_rebuild(&mount, &edited);

    drop(snapshot);
    mount
        .reload(&original, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(
        mount
            .bundle
            .lifecycle
            .presentation_sites
            .reverse_ink_edit
            .as_ref()
            .is_some_and(|reverse| reverse.previous.matches(&edited))
    );
    let snapshot = Arc::clone(&mount.bundle.rom);
    assert!(
        mount
            .prepare_presentation_reload(&edited, "Main", &tree, &store, options)
            .is_some()
    );
    mount
        .reload(&edited, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.last_flush_node_count(), 1);
    assert!(!Arc::ptr_eq(&mount.bundle.rom, &snapshot));
    assert_eq!(snapshot.as_ref(), &rom::Templates::read(&original).unwrap());
    assert_matches_rebuild(&mount, &edited);
}

#[test]
fn equal_prefix_pool_shrink_rejects_dangling_tail_handle() {
    let two_inks = r##"@fret(1)
export component Main() {
    col {
        frame &first(bg: #23324b)
        frame &second(bg: #e77c95)
        frame &third(bg: #e77c95)
    }
}
"##;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", two_inks);
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let mut bytes = output
        .fretb
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
    let profile = MountProfile::default();
    let original = FretBundle::from_fretb(&bytes, &profile).unwrap();

    // Shrink InkAndGradient from 2 solid inks to 1 while updating only ONE of the two slot-1 bindings.
    let inks = original.section_entry(SectionKind::InkAndGradient).unwrap();
    let ink_start = inks.byte_offset as usize;
    let ink_len = inks.byte_len as usize;
    assert_eq!(SafeBytes::new(&bytes[ink_start..]).u32_le(0), Some(2));
    // Rewrite one binding in TemplateRom from handle 1 -> 0, leaving the second binding dangling on slot 1.
    let rom = rom::Templates::read(&original).unwrap();
    let rom_entry = original.section_entry(SectionKind::TemplateRom).unwrap();
    let rom_start = rom_entry.byte_offset as usize;
    let rom_len = rom_entry.byte_len as usize;
    let mut patched_one = false;
    {
        let raw = &mut bytes[rom_start..rom_start + rom_len];
        let header = SafeBytes::new(raw);
        let components = header.count(0).unwrap();
        let mut cursor = 16;
        for _ in 0..components {
            let header = SafeBytes::new(&raw[cursor..cursor + 16]);
            let owner = &rom.owners[&header.short(0).unwrap()];
            let start = cursor + 16 + owner.record_bytes;
            cursor = start + 20 * owner.bindings.len();
            for row in raw[start..cursor].as_chunks_mut::<20>().0 {
                let handle = SafeBytes::new(row).word(16).unwrap();
                if row[13] == 3 && handle == 1 && !patched_one {
                    row[16..].copy_from_slice(&0u32.to_le_bytes());
                    patched_one = true;
                }
            }
        }
    }
    assert!(patched_one);
    // Truncate InkAndGradient section by removing the 2nd 16-byte RGBA entry and updating count + section directory.
    let mut shrunk = Vec::with_capacity(bytes.len() - 16);
    shrunk.extend_from_slice(&bytes[..ink_start + ink_len - 16]);
    shrunk.extend_from_slice(&bytes[ink_start + ink_len..]);
    shrunk[ink_start..ink_start + 4].copy_from_slice(&1u32.to_le_bytes());
    let total_len = SafeBytes::new(&shrunk).u32_le(12).unwrap() - 16;
    shrunk[12..16].copy_from_slice(&total_len.to_le_bytes());
    let section_count = SafeBytes::new(&shrunk).u16_le(10).unwrap() as usize;
    for index in 0..section_count {
        let off = FRETB_HEADER_LEN + index * fret_loader::SECTION_ENTRY_LEN;
        let kind = SafeBytes::new(&shrunk).u16_le(off).unwrap();
        let byte_offset = SafeBytes::new(&shrunk).u32_le(off + 8).unwrap() as usize;
        let byte_len = SafeBytes::new(&shrunk).u32_le(off + 12).unwrap();
        if kind == SectionKind::InkAndGradient as u16 {
            shrunk[off + 4..off + 8].copy_from_slice(&1u32.to_le_bytes());
            shrunk[off + 12..off + 16].copy_from_slice(&(byte_len - 16).to_le_bytes());
        } else if byte_offset > ink_start {
            shrunk[off + 8..off + 12].copy_from_slice(&((byte_offset - 16) as u32).to_le_bytes());
        }
    }
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        &shrunk[..FRETB_DIGEST_OFFSET],
        &shrunk[FRETB_HEADER_LEN..],
    );
    shrunk[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
    let malformed = FretBundle::from_fretb(&shrunk, &profile).unwrap();

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = original
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(
        mount
            .prepare_presentation_reload(&malformed, "Main", &tree, &store, options)
            .is_none()
    );
    assert!(
        mount
            .reload(&malformed, "Main", &mut tree, &mut store, options)
            .is_err()
    );
    assert_eq!(mount.pool_watermark().static_ink_base, 2);
    assert_matches_rebuild(&mount, &original);
}

#[test]
fn publish_presentation_reload_is_atomic_when_a_node_disappears() {
    let source = r##"@fret(1)
export component Main() {
    col {
        frame &accent(bg: #23324b)
        frame &peer(bg: #23324b)
    }
}
"##;
    let edited = source.replacen("#23324b", "#e77c95", 1);
    let [original, edited] =
        [source, edited.as_str()].map(|source| FretBundle::compile_single_module(source).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = original
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let accent = mount.named_node("accent").unwrap();
    let prepared = mount
        .prepare_presentation_reload(&edited, "Main", &tree, &store, options)
        .unwrap();
    let rom_before = Arc::as_ptr(&mount.bundle.rom);
    let base_before = mount.pool_watermark().static_ink_base;
    assert!(tree.remove_subtree(accent));
    assert!(
        mount
            .publish_presentation_reload(prepared, &mut tree, &mut store)
            .is_err()
    );
    assert_eq!(Arc::as_ptr(&mount.bundle.rom), rom_before);
    assert_eq!(mount.pool_watermark().static_ink_base, base_before);
    assert!(mount.bundle.program.same_image(&original));
    assert_eq!(
        mount.bundle.rom.as_ref(),
        &rom::Templates::read(&original).unwrap()
    );
}

#[test]
fn duplicate_texture_keys_cannot_hide_a_removed_binding() {
    let bundle =
        FretBundle::compile_single_module("@fret(1)\nexport component Main(){frame()}").unwrap();
    let a = ([1; 16], fret_render::TextureId(1));
    let b = ([2; 16], fret_render::TextureId(2));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_textures(&[a, b]),
        )
        .unwrap();
    let duplicate = [a, a];
    let options = BundleMountOptions::default().with_textures(&duplicate);
    assert!(
        mount
            .prepare_presentation_reload(&bundle, "Main", &tree, &store, options)
            .is_none()
    );
    mount
        .reload(&bundle, "Main", &mut tree, &mut store, options)
        .unwrap();
    let cold = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(cold.host.inputs.textures, mount.host.inputs.textures);
    assert!(!mount.host.inputs.textures.contains_key(&b.0));
}

fn global_image(module: Option<&str>, source: String) -> FretBundle {
    let path = format!("src/{}.fret", module.unwrap_or("a"));
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        format!("[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = '{path}'\n"),
    );
    fs.insert_text(&path, source);
    let bundle = FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap();
    if module.is_some() {
        bundle
    } else {
        FretBundle::from_fretb(bundle.as_fretb().unwrap(), &MountProfile::default()).unwrap()
    }
}

#[test]
fn global_values_and_edit_routes_require_matching_provenance() {
    let image = |module: Option<&str>, initial| {
        global_image(
            module,
            format!(
                "@fret(1)\nstate count: Int = {initial}\nexport component Main() {{ row(value <=> count) }}"
            ),
        )
    };
    for (a, b, retain) in [
        (Some("a"), Some("a"), true),
        (Some("a"), Some("b"), false),
        (None, None, false),
        (Some("a"), None, false),
    ] {
        let (old, new) = (image(a, 1), image(b, 2));
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let options = BundleMountOptions::default();
        let mut mount = old.mount("Main", &mut tree, &mut store, options).unwrap();
        let path = mount.public_global_path("count").unwrap();
        assert!(store.set(path, crate::UiValue::I64(77)));
        let next = new.mount("Main", &mut tree, &mut store, options).unwrap();
        let target = |m: &MountedBundle| super::super::WriteTarget::State {
            instance: usize::MAX,
            slot: *m.bundle.rom.global_owners.keys().next().unwrap(),
        };
        assert_eq!(
            super::super::reload::PriorOwnershipSnapshot::new(&mount).same_write_target(
                target(&mount),
                &next,
                target(&next)
            ),
            retain
        );
        mount
            .reload(&new, "Main", &mut tree, &mut store, options)
            .unwrap();
        let after = mount.public_global_path("count").unwrap();
        assert_eq!(after == path, retain);
        assert_eq!(
            store.get(after),
            Some(&crate::UiValue::I64(if retain { 77 } else { 2 }))
        );
    }
}

#[test]
fn global_editor_keeps_preedit_only_with_proven_module_identity() {
    let source = r#"@fret(1)
state draft: String = "initial"
export component Main() { text_input &editor(value <=> draft using .enter) }
"#;
    for (a, b, retain) in [
        (Some("a"), Some("a"), true),
        (Some("a"), Some("b"), false),
        (None, None, false),
        (Some("a"), None, false),
    ] {
        let old = global_image(a, source.into());
        let new = global_image(b, source.into());
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default();
        let mut mount = old.mount("Main", &mut tree, &mut store, options).unwrap();
        let editor = mount.named_node("editor").unwrap();
        tree.set_focus(Some(editor));
        let _ = tree.dispatch(
            mount.root(),
            fret_core::InputEvent::ImePreedit {
                text: "pending".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        assert!(tree.marked_range_utf16(editor).is_some());
        mount
            .reload(&new, "Main", &mut tree, &mut store, options)
            .unwrap();
        let after = mount.named_node("editor").unwrap();
        assert_eq!(
            tree.marked_range_utf16(after).is_some(),
            retain,
            "{a:?} -> {b:?}"
        );
        if !retain {
            assert_eq!(tree.text_edit(after).unwrap().draft(), "initial");
        }
    }
}

#[test]
fn skin_when_cascade_flag_edit_stays_on_presentation_reload_and_updates_disabled_gating() {
    let source = r##"@fret(1)
skin Readout {
    opacity: 0.25
    when .hover { opacity: 0.75 }
}
export component Main() {
    col {
        frame &sample(skin: Readout)
        frame &idle(opacity: 0.5)
    }
}
"##;
    let revised = source.replace(".hover", ".checked");
    let [old, next] =
        [source, revised.as_str()].map(|s| FretBundle::compile_single_module(s).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = old.mount("Main", &mut tree, &mut store, options).unwrap();
    let sample = mount.named_node("sample").unwrap();
    tree.set_pseudo_state(
        sample,
        fret_core::PseudoState::DISABLED
            | fret_core::PseudoState::HOVERED
            | fret_core::PseudoState::CHECKED,
        true,
    );
    mount.flush(&mut tree, &mut store).unwrap();
    // Transient `.hover` is auto-gated while `.disabled`.
    assert_eq!(tree.style(sample).unwrap().opacity, 0.25);

    assert!(
        mount
            .prepare_presentation_reload(&next, "Main", &tree, &store, options)
            .is_some()
    );
    mount
        .reload(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.last_flush_node_count(), 1);
    // Persistent `.checked` is not auto-gated by `.disabled` after swapping ROM.
    assert_eq!(tree.style(sample).unwrap().opacity, 0.75);
}

#[test]
fn token_and_skin_edits_reach_nodes_across_the_u16_boundary() {
    assert!(Sites::default().affected(&[], true, false).is_none());
    let source = r#"@fret(1)
extern readonly items: List<Int>
tokens Palette { alpha: Number = 0.25 }
skin Badge { opacity: 0.5
    when .hover { opacity: 0.75 }
}
export component Main() {
    col {
        for item in items key item { row }
        frame &before(opacity: $Palette.alpha)
        frame &edge(skin: Badge)
        row; row; row
        frame &after(opacity: $Palette.alpha)
        frame &wide(skin: Badge)
    }
}"#;
    let changed = source.replace("0.25", "0.125");
    let [bundle, token, skin] = [
        source.to_owned(),
        changed.clone(),
        changed.replace(".hover", ".checked"),
    ]
    .map(|s| FretBundle::compile_single_module(&s).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("items")];
    assert!(
        store.set(
            paths[0],
            (0..65_529)
                .map(crate::UiValue::I64)
                .collect::<Vec<_>>()
                .into()
        )
    );
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let [before, edge, after, wide] =
        ["before", "edge", "after", "wide"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(
        [before, edge, after, wide].map(|id| mount.node_index(id).unwrap()),
        [65_530, 65_531, 65_535, 65_536]
    );
    for id in [edge, wide] {
        tree.set_pseudo_state(id, fret_core::PseudoState::CHECKED, true);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    for (next, ids, expected) in [
        (&token, [before, after], 0.125),
        (&skin, [edge, wide], 0.75),
    ] {
        let plan = mount
            .prepare_presentation_reload(next, "Main", &tree, &store, options)
            .unwrap();
        assert_eq!(plan.nodes.len(), 2);
        mount
            .publish_presentation_reload(plan, &mut tree, &mut store)
            .unwrap();
        for id in ids {
            assert_eq!(tree.style(id).unwrap().opacity, expected);
        }
    }
}

#[test]
fn template_readers_match_individual_sites_after_retirement_and_slot_reuse() {
    use crate::UiValue;
    let source = r#"@fret(1)
extern readonly items: List<Int>
tokens Palette as ui { ink: Color = #123456 }
skin Cell { bg: #778899
    when .hover { bg: #abcdef } }
component Item(n: Int) {
    row(skin: Cell, w: 70px, h: 20dp, hit: .opaque, opacity: n == 1 ? 0.5 : 1.0) {
        text(f"ID {n}", font_size: 12px, color: #111111, selectable: false)
        text("Fixed", color: $ui.ink, font_size: 1rem)
    }
}
export component Main() { col &list { for n in items key n { Item(n: n) } } }
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    let values =
        |ids: &[i64]| UiValue::from(ids.iter().copied().map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(items, values(&[1, 2, 3, 4])));
    let paths = [items];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    assert_matches_rebuild(&mount, &bundle);
    let edited = FretBundle::compile_single_module(&source.replace("70px", "75px")).unwrap();
    for (ids, next) in [(&[4, 2][..], &edited), (&[4, 2, 5, 6, 7], &bundle)] {
        assert!(store.set(items, values(ids)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_matches_rebuild(&mount, &mount.bundle.program);
        let plan = mount
            .prepare_presentation_reload(next, "Main", &tree, &store, options)
            .unwrap();
        mount
            .publish_presentation_reload(plan, &mut tree, &mut store)
            .unwrap();
        assert_matches_rebuild(&mount, next);
    }
    let sites = &mount.bundle.lifecycle.presentation_sites;
    assert_eq!(sites.templates.groups.len(), 2);
    assert!(sites.templates.groups.iter().all(|g| g.len() == 5));
    // Force the ungrouped reference index without changing the authored DAGs.
    for node in mount.bundle.nodes.iter_mut() {
        node.detach_properties();
    }
    let reference = Sites::build(&mount);
    for dag in 0..bundle.dag_count() as u32 {
        assert_eq!(
            sites.affected(&[dag], false, false),
            reference.affected(&[dag], false, false),
            "dag {dag}"
        );
    }
    assert_eq!(
        sites.affected(&[], true, false),
        reference.affected(&[], true, false)
    );
    assert!(sites.shared.len() < reference.shared.len());
}
