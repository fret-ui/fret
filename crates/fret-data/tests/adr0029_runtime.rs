#![cfg(feature = "source")]
//! Attach Wave 4B records to a compiler-produced image and pass it back through
//! the real envelope, section, VM and mount validators.
use fret_compiler::{MemoryPackageFs, compile_package};
use fret_core::{
    CornerRadiusMode, PseudoState as P, TextColorSpec, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_loader::{self as abi, RomRecordTag as T, SectionKind as K};

fn short(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
fn word(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}
fn put(bytes: &mut [u8], at: usize, value: usize) {
    bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
}
fn leaf(tag: T, handle: u32, flags: u16) -> Vec<u8> {
    let mut row = vec![0; 20];
    row[..2].copy_from_slice(&tag.to_le_bytes());
    put(&mut row, 4, 1);
    put(&mut row, 12, handle as usize);
    row[16..18].copy_from_slice(&flags.to_le_bytes());
    row
}
fn image(negated: bool, portal: bool, role: u8, mode: abi::RomCornerRadiusSpec) -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
    );
    fs.insert_text(
        "src/main.fret",
        r#"@fret(1)
tokens Palette { accent: Color = #ff0000 }
export component Main() {
    col &group(color: #ffffff, radius: 12px) {
        frame &first(bg: $Palette.accent, radius: 4px) {
            when .hover { opacity: 0.25 }
        }
        text &last("caption", color: #123456) { when .hover { color: #654321 } }
    }
}
"#,
    );
    let out = compile_package(&fs, "", None, &Default::default());
    let bytes = out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics));
    let bundle = FretBundle::from_fretb(&bytes, &Default::default()).unwrap();
    let record = |name: &str| {
        out.node_sources
            .iter()
            .find(|n| n.handle.as_deref() == Some(name))
            .unwrap()
            .record as usize
    };
    let group = record("group");
    let first = record("first");
    let last = record("last");
    let mut sections = Vec::new();
    for n in 1..=14 {
        let k = K::from_u16(n).unwrap();
        let Some(entry) = bundle.section_entry(k) else {
            continue;
        };
        sections.push((k, entry.elem_count, bundle.section(k).unwrap().to_vec()));
    }
    let rom = &mut sections
        .iter_mut()
        .find(|s| s.0 == K::TemplateRom)
        .unwrap()
        .2;
    let owner = short(rom, 16);
    let count = word(rom, 28);
    let mut cursor = 32;
    let mut records = Vec::new();
    for _ in 0..count {
        let len =
            20 + 4 * (usize::from(short(rom, cursor + 2)) + usize::from(short(rom, cursor + 18)));
        records.push(rom[cursor..cursor + len].to_vec());
        cursor += len;
    }
    let mut tail = rom.split_off(cursor);
    rom.truncate(32);
    let mut ink = 0;
    let mut radius = false;
    let mut watch_dag = None;
    for (i, r) in records.iter_mut().enumerate() {
        if (first + 1..last).contains(&i) && short(r, 0) == T::WhenBlock as u16 {
            assert!(
                watch_dag
                    .replace(word(r, 20 + 4 * usize::from(short(r, 2))))
                    .is_none()
            );
        }
        for j in 0..usize::from(short(r, 2)) {
            let offset = word(r, 20 + j * 4) * 20;
            let name = bundle.string(word(&tail, offset) as u32).unwrap();
            if name == "color" && i >= last {
                tail[offset + 13] = 3;
                let handle = if ink == 0 {
                    abi::INK_SENTINEL_INHERIT
                } else {
                    abi::INK_SENTINEL_TRANSPARENT
                };
                put(&mut tail, offset + 16, handle as usize);
                ink += 1;
            }
            if name == "radius" && i > first && i < last {
                assert_eq!(short(r, 18), 0);
                r[18..20].copy_from_slice(&5u16.to_le_bytes());
                r.extend(mode.encode().unwrap());
                radius = true;
            }
        }
    }
    let dag = watch_dag.unwrap();
    assert_eq!(ink, 2);
    assert!(radius);
    let wire = abi::WireAttachment::from_present(26, role).unwrap();
    let additions = [
        (group, leaf(T::ThemePatch, 1, 0)),
        (group, leaf(T::StateScope, 0, abi::ROM_STATE_SCOPE_PROVIDER)),
        (first, leaf(T::WireAttach, 0, wire.to_u16())),
        (first, leaf(T::StateScope, 0, abi::ROM_STATE_SCOPE_CONSUMER)),
    ];
    put(rom, 28, count + additions.len());
    for (i, mut r) in records.into_iter().enumerate() {
        if i == group {
            let flags = short(&r, 16) | abi::ROM_NODE_ITEM_GROUP;
            r[16..18].copy_from_slice(&flags.to_le_bytes());
        }
        let span = word(&r, 4);
        let extra = additions
            .iter()
            .filter(|(p, _)| (i..i + span).contains(p))
            .count();
        put(&mut r, 4, span + extra);
        rom.extend(r);
        for (_, row) in additions.iter().filter(|(p, _)| *p == i) {
            rom.extend(row);
        }
    }
    rom.extend(tail);
    let dags = &mut sections
        .iter_mut()
        .find(|s| s.0 == K::FlatExprDag)
        .unwrap()
        .2;
    let descriptor = 16 + dag * 16;
    let ops = 16 + word(dags, 0) * 16 + word(dags, descriptor) * 8;
    assert_eq!(short(dags, descriptor + 4), 1);
    assert_eq!(dags[ops], abi::OP_LOAD_PSEUDO_STATE);
    assert_eq!(short(dags, ops + 2), abi::PseudoStateMask::HOVERED as u16);
    assert_eq!(short(dags, ops + 6), 0);
    dags[ops + 6..ops + 8].copy_from_slice(&1u16.to_le_bytes());
    let mut wires = vec![0; 24];
    wires[0] = 1;
    wires[16..18].copy_from_slice(&owner.to_le_bytes());
    wires[18..20].copy_from_slice(&wire.to_u16().to_le_bytes());
    put(&mut wires, 20, first + 2);
    sections.push((K::ControllerWireTable, 1, wires));
    let mut scopes = vec![0; 48];
    scopes[0] = 1;
    scopes[4] = 1;
    for i in [18, 34] {
        scopes[i..i + 2].copy_from_slice(&owner.to_le_bytes());
    }
    put(&mut scopes, 24, group);
    put(&mut scopes, 36, first + 2);
    put(&mut scopes, 40, P::HOVERED.bits() as usize);
    if negated {
        scopes[44] = abi::STATE_SCOPE_BINDING_NEGATED;
    }
    sections.push((K::StateScopeTable, 1, scopes));
    let mut patch = vec![0; 64];
    patch[0] = 1;
    patch[4] = 1;
    patch[16] = 7;
    patch[28] = 1;
    patch[30] = 2;
    patch[32] = 1;
    patch[34] = 1;
    for i in [56, 60] {
        put(&mut patch, i, 1f32.to_bits() as usize);
    }
    sections.push((K::ThemePatchTable, 1, patch));
    if portal {
        let rom = &mut sections
            .iter_mut()
            .find(|s| s.0 == K::TemplateRom)
            .unwrap()
            .2;
        // The loader sees no crossing flag in the table. The real mount cursor
        // still has to reject an edge into a portal subtree.
        let n = word(rom, 28);
        let mut p = 32;
        for i in 0..n {
            let span = word(rom, p + 4);
            if (i..i + span).contains(&(first + 2)) {
                put(rom, p + 4, span + 1);
            }
            p += 20 + 4 * (usize::from(short(rom, p + 2)) + usize::from(short(rom, p + 18)));
            if i == first + 2 {
                break;
            }
        }
        put(rom, 28, n + 1);
        rom.splice(p..p, leaf(T::Directive, 0, abi::ROM_DIRECTIVE_PORTAL));
        // Remove the inline consumer so the crossing is only visible after linking.
        let at = p + 40;
        rom[at..at + 2].copy_from_slice(&T::Actuals.to_le_bytes());
    }
    let mut result = bytes[..abi::FRETB_HEADER_LEN].to_vec();
    result[10..12].copy_from_slice(&(sections.len() as u16).to_le_bytes());
    result.resize(
        abi::FRETB_HEADER_LEN + abi::SECTION_ENTRY_LEN * sections.len(),
        0,
    );
    for (i, (kind, count, section)) in sections.into_iter().enumerate() {
        let start = result.len();
        let d = abi::FRETB_HEADER_LEN + abi::SECTION_ENTRY_LEN * i;
        result[d] = kind as u8;
        result[d + 2] = 1;
        put(&mut result, d + 4, count as usize);
        put(&mut result, d + 8, start);
        put(&mut result, d + 12, section.len());
        result.extend(section);
        result.resize(result.len().next_multiple_of(16), 0);
    }
    let len = result.len();
    put(&mut result, 12, len);
    let digest = abi::blake3_128_domain(
        abi::DOMAIN_CONTENT,
        &result[..abi::FRETB_DIGEST_OFFSET],
        &result[abi::FRETB_HEADER_LEN..],
    );
    result[abi::FRETB_DIGEST_OFFSET..abi::FRETB_HEADER_LEN].copy_from_slice(&digest);
    FretBundle::from_fretb(&result, &Default::default()).unwrap()
}

#[test]
fn mounted_scope_group_ink_and_reload() {
    use abi::RomCornerRadiusSpec::*;
    let bundle = image(false, false, 2, Concentric);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let [group, first, last] = ["group", "first", "last"].map(|n| mount.named_node(n).unwrap());
    assert_eq!(mount.state_scope_anchor(first, 0), Some(group));
    assert_eq!(tree.item_group_bounds(group), Some((first, last)));
    assert!(tree.pseudo_state(first).contains(P::FIRST_ITEM));
    assert!(tree.pseudo_state(last).contains(P::LAST_ITEM));
    assert_eq!(
        tree.style(first).unwrap().corner_radius_mode,
        CornerRadiusMode::Concentric
    );
    assert_eq!(tree.node_theme_context(first).unwrap().0, 1);
    assert_eq!(tree.style(first).unwrap().background.b, 1.0);
    assert_eq!(tree.node_text_color_spec(last), TextColorSpec::Inherit);
    assert_eq!(
        tree.node_typography_ink(group),
        tree.node_typography_ink(last)
    );
    let pass = || LayoutPass::new(ViewportMetrics::new([400., 300.]));
    tree.layout(pass());
    tree.set_pseudo_state(last, P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.node_text_color_spec(last), TextColorSpec::Transparent);
    assert!(!tree.needs_layout(&pass()));
    let mut tick = |on| {
        tree.set_pseudo_state(group, P::HOVERED, on);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(first).unwrap().opacity,
            if on { 0.25 } else { 1.0 }
        );
    };
    tick(true);
    tick(false);
    let alloc = allocation_counter::measure(|| {
        for i in 0..32 {
            tick(i % 2 == 0);
        }
    });
    assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
    for (negated, role, keep) in [(false, 2, true), (true, 2, false), (true, 3, false)] {
        let old = mount.named_node("first").unwrap();
        mount
            .reload(
                &image(negated, false, role, ParentRadius),
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default(),
            )
            .unwrap();
        let new = mount.named_node("first").unwrap();
        assert_eq!(new == old, keep);
        assert_eq!(
            tree.style(new).unwrap().corner_radius_mode,
            CornerRadiusMode::ParentRadius
        );
        assert_eq!(mount.wire_attachment(new).unwrap().sub_role_id(), role);
        assert_eq!(tree.item_group_bounds(group), Some((new, last)));
        assert_eq!(
            tree.style(new).unwrap().opacity,
            if negated { 0.25 } else { 1. }
        );
    }
}
#[test]
fn scope_table_cannot_bypass_a_portal() {
    let bundle = image(false, true, 2, abi::RomCornerRadiusSpec::Concentric);
    assert!(
        bundle
            .mount(
                "Main",
                &mut UiTree::new(),
                &mut DataStore::new(),
                Default::default()
            )
            .is_err()
    );
}

#[test]
fn wired_pseudo_state_bits_do_not_alias_freeze_a_ordinals() {
    let bundle = image(false, false, 2, abi::RomCornerRadiusSpec::Concentric);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let first = mount.named_node("first").unwrap();
    let wire = mount.wire_attachment(first).unwrap();
    assert_eq!(wire.controller_id(), 26);
    assert_eq!(wire.sub_role_id(), 2);

    for state in [P::OPEN, P::CHECKED, P::INVALID] {
        tree.set_pseudo_state(first, state, true);
        assert!(tree.pseudo_state(first).contains(state));
        assert_eq!(mount.wire_attachment(first), Some(wire));
    }
}

#[test]
fn continuous_scope_flush_remains_allocation_free() {
    let bundle = image(false, false, 2, abi::RomCornerRadiusSpec::Concentric);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let group = mount.named_node("group").unwrap();
    let first = mount.named_node("first").unwrap();
    let alloc = allocation_counter::measure(|| {
        for i in 0..64 {
            tree.set_pseudo_state(group, P::HOVERED, i % 2 == 0);
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(
                tree.style(first).unwrap().opacity,
                if i % 2 == 0 { 0.25 } else { 1.0 }
            );
        }
    });
    assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
}

#[test]
fn state_scope_provider_and_consumer_survive_reload() {
    let bundle = image(false, false, 2, abi::RomCornerRadiusSpec::Concentric);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let group = mount.named_node("group").unwrap();
    let first = mount.named_node("first").unwrap();
    assert_eq!(mount.state_scope_anchor(first, 0), Some(group));
    tree.set_pseudo_state(group, P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(first).unwrap().opacity, 0.25);
    mount
        .reload(
            &image(false, false, 2, abi::RomCornerRadiusSpec::ParentRadius),
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let reloaded = mount.named_node("first").unwrap();
    assert_eq!(mount.state_scope_anchor(reloaded, 0), Some(group));
    assert_eq!(tree.style(reloaded).unwrap().opacity, 0.25);
}

#[test]
fn inherited_and_transparent_ink_remain_distinct() {
    let bundle = image(false, false, 2, abi::RomCornerRadiusSpec::Concentric);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let last = mount.named_node("last").unwrap();
    assert_eq!(tree.node_text_color_spec(last), TextColorSpec::Inherit);
    tree.set_pseudo_state(last, P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.node_text_color_spec(last), TextColorSpec::Transparent);
    assert_ne!(tree.node_text_color_spec(last), TextColorSpec::Inherit);
}
