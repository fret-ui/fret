use fret_core::text::RichInlineBinding;
use fret_data::{DataStore, runtime::FretBundle};
use std::sync::Arc;

use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_core::{
    DirtyFlags, NodeKind, UiTree,
    layout::Direction,
    text::{RichTokenVisual, VerticalAlign},
};
use fret_render::Color;

use fret_data::{
    i18n::{InputPrompt, L10nRequest, Localizer},
    runtime::BundleMountOptions,
};

struct Prompts(RichInlineBinding);

impl Localizer for Prompts {
    fn revision(&self) -> u64 {
        0
    }
    fn locale(&self) -> &str {
        "en"
    }
    fn direction(&self) -> Direction {
        Direction::Ltr
    }
    fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
        false
    }
    fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
        (action == "accept").then(|| InputPrompt::from_inline_binding(&self.0))
    }
}

fn binding(width: f32, alt: &str) -> RichInlineBinding {
    RichInlineBinding::new(
        [width, 12.0],
        alt,
        RichTokenVisual::Keycap {
            caption: alt.into(),
            fill: Color::BLACK,
            ink: Color::WHITE,
        },
    )
    .unwrap()
    .with_baseline(7.0)
    .unwrap()
    .with_vertical_align(VerticalAlign::MIDDLE)
}

#[test]
fn localized_prompt_reuses_bound_placement_until_dimensions_change() {
    let mut files = MemoryPackageFs::new();
    files.insert_text("fret.toml", "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\n");
    files.insert_text(
        "locales/en.ftl",
        "prompt = Press <span data-l10n-name=\"accept\"/> to open\n",
    );
    files.insert_text(
        "main.fret",
        r#"@fret(1)
action accept()
export component Main() {
    rich_text &label(t("prompt", inline: { accept: input_prompt(accept) }))
}
"#,
    );
    let bundle = FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let first = binding(18.0, "A");
    store.set_localizer(Some(Box::new(Prompts(first.clone()))));
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let node = mount.named_node("label").unwrap();
    assert!(tree.bind_rich_inline_slot(node, 0, &first).unwrap());
    let Some(NodeKind::RichText(initial)) = tree.kind(node) else {
        panic!("rich prompt")
    };
    let initial = Arc::clone(initial);
    assert_eq!(initial.inline_boxes()[0].baseline, Some(7.0));
    assert_eq!(
        initial.inline_boxes()[0].vertical_align,
        VerticalAlign::MIDDLE
    );
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("Press A to open")
    );

    tree.clear_dirty();
    let second = binding(18.0, "Cross");
    store.set_localizer(Some(Box::new(Prompts(second.clone()))));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(
        matches!(tree.kind(node), Some(NodeKind::RichText(current)) if Arc::ptr_eq(current, &initial))
    );
    assert!(!tree.dirty_flags(node).contains(DirtyFlags::LAYOUT));
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("Press Cross to open")
    );
    tree.clear_dirty();
    assert!(tree.bind_rich_inline_slot(node, 0, &second).unwrap());
    assert_eq!(tree.dirty_flags(node), DirtyFlags::PAINT);

    tree.clear_dirty();
    let third = binding(24.0, "Enter");
    store.set_localizer(Some(Box::new(Prompts(third.clone()))));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.dirty_flags(node).contains(DirtyFlags::LAYOUT));
    assert!(tree.bind_rich_inline_slot(node, 0, &third).unwrap());
    let Some(NodeKind::RichText(resized)) = tree.kind(node) else {
        panic!("rich prompt")
    };
    assert!(!initial.same_shape(resized));
    assert_eq!(resized.inline_boxes()[0].width, 24.0);
    assert_eq!(resized.inline_boxes()[0].baseline, Some(7.0));
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("Press Enter to open")
    );
}

#[test]
fn reordered_translation_preserves_named_inline_slot_identity_and_placement() {
    use fret_render::{TextureId, UvRect};

    struct PairPrompts {
        locale: &'static str,
        accept: RichInlineBinding,
        cancel: RichInlineBinding,
    }

    impl Localizer for PairPrompts {
        fn revision(&self) -> u64 {
            0
        }
        fn locale(&self) -> &str {
            self.locale
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
            false
        }
        fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
            match action {
                "accept" => Some(InputPrompt::from_inline_binding(&self.accept)),
                "cancel" => Some(InputPrompt::from_inline_binding(&self.cancel)),
                _ => None,
            }
        }
    }

    let sprite_binding = |texture: u32, alt: &str, baseline: f32, align: VerticalAlign| {
        RichInlineBinding::new(
            [18.0, 12.0],
            alt,
            RichTokenVisual::Sprite {
                texture: TextureId(texture),
                uv: UvRect::FULL,
                tint: Color::WHITE,
                mirror: fret_core::text::MirrorPolicy::None,
                hold: None,
            },
        )
        .unwrap()
        .with_baseline(baseline)
        .unwrap()
        .with_vertical_align(align)
    };

    let mut files = MemoryPackageFs::new();
    files.insert_text(
            "fret.toml",
            "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\nlocales = ['ja']\n",
        );
    files.insert_text(
        "locales/en.ftl",
        "prompt = Press <span data-l10n-name=\"accept\"/> or <span data-l10n-name=\"cancel\"/>\n",
    );
    files.insert_text(
        "locales/ja.ftl",
        "prompt = <span data-l10n-name=\"cancel\"/> か <span data-l10n-name=\"accept\"/> を押す\n",
    );
    files.insert_text(
            "main.fret",
            r#"@fret(1)
action accept()
action cancel()
export component Main() {
    rich_text &label(t("prompt", inline: { accept: input_prompt(accept), cancel: input_prompt(cancel) }))
}
"#,
        );
    let bundle = FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
    let accept = sprite_binding(1, "Confirm", 6.0, VerticalAlign::TOP);
    let cancel = sprite_binding(2, "Back", 9.5, VerticalAlign::MIDDLE);

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(PairPrompts {
        locale: "en",
        accept: accept.clone(),
        cancel: cancel.clone(),
    })));
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let node = mount.named_node("label").unwrap();
    let Some(NodeKind::RichText(english)) = tree.kind(node) else {
        panic!("rich prompt")
    };
    assert_eq!(english.inline_boxes().len(), 2);
    let accept_slot = english.inline_boxes()[0].id;
    let cancel_slot = english.inline_boxes()[1].id;
    assert_eq!((accept_slot, cancel_slot), (0, 1));
    assert!(
        tree.bind_rich_inline_slot(node, accept_slot, &accept)
            .unwrap()
    );
    assert!(
        tree.bind_rich_inline_slot(node, cancel_slot, &cancel)
            .unwrap()
    );
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("Press Confirm or Back")
    );

    store.set_localizer(Some(Box::new(PairPrompts {
        locale: "ja",
        accept: accept.clone(),
        cancel: cancel.clone(),
    })));
    mount.flush(&mut tree, &mut store).unwrap();

    let Some(NodeKind::RichText(japanese)) = tree.kind(node) else {
        panic!("rich prompt")
    };
    assert_eq!(japanese.inline_boxes().len(), 2);
    assert_eq!(japanese.inline_boxes()[0].id, cancel_slot);
    assert_eq!(japanese.inline_boxes()[0].baseline, Some(9.5));
    assert_eq!(
        japanese.inline_boxes()[0].vertical_align,
        VerticalAlign::MIDDLE
    );
    assert_eq!(japanese.inline_boxes()[1].id, accept_slot);
    assert_eq!(japanese.inline_boxes()[1].baseline, Some(6.0));
    assert_eq!(
        japanese.inline_boxes()[1].vertical_align,
        VerticalAlign::TOP
    );
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("Back か Confirm を押す")
    );
    let localized = sprite_binding(1, "決定", 6.0, VerticalAlign::TOP);
    assert!(
        tree.bind_rich_inline_slot(node, accept_slot, &localized)
            .unwrap()
    );
    let back = sprite_binding(2, "戻る", 9.5, VerticalAlign::MIDDLE);
    assert!(
        tree.bind_rich_inline_slot(node, cancel_slot, &back)
            .unwrap()
    );
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("戻る か 決定 を押す")
    );
    let paints = tree
        .text_style(node)
        .and_then(|style| style.inline_token_paints.as_deref())
        .unwrap();
    assert_eq!(
        paints
            .iter()
            .find(|paint| paint.slot() == accept_slot)
            .map(|paint| paint.visual()),
        Some(accept.visual())
    );
    assert_eq!(
        paints
            .iter()
            .find(|paint| paint.slot() == cancel_slot)
            .map(|paint| paint.visual()),
        Some(cancel.visual())
    );
}

#[test]
fn nested_inline_prompt_rebinds_its_full_hash_in_mounted_semantics() {
    let mut files = MemoryPackageFs::new();
    files.insert_text("fret.toml", "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\n");
    files.insert_text("locales/en.ftl", "outer = Press <span data-l10n-name=\"key\"/> now\ninner = [<span data-l10n-name=\"accept\"/>]\n");
    files.insert_text("main.fret", r#"@fret(1)
action accept()
export component Main() {
    rich_text &label(t("outer", inline: { key: t("inner", inline: { accept: input_prompt(accept) }) }))
}
"#);
    let bundle = FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(Prompts(binding(18., "A")))));
    let mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let id = mount.named_node("label").unwrap();
    let Some(NodeKind::RichText(rich)) = tree.kind(id) else {
        panic!()
    };
    let slot = rich.inline_boxes()[0].id;
    assert_ne!(slot & (1 << 63), 0);
    assert!(
        tree.bind_rich_inline_slot(id, slot, &binding(18., "Enter"))
            .unwrap()
    );
    assert_eq!(
        tree.semantic_node(id).unwrap().label.as_deref(),
        Some("Press [Enter] now")
    );
}
