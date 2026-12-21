use fret_core::{Direction, UiTree};
use fret_data::{BlueprintError, DataStore, UiBlueprint, UiValue};
use fret_fluent::{FluentCatalog, FluentLocalizer};

const MANIFEST: &str = r#"
[package]
name = "inventory"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[i18n]
canonical = "locales/en.ftl"
locales = ["ar"]
"#;

const SOURCE: &str = r#"@fret(1)
extern readonly count: Int = "inventory.count"

export component Main() {
    text &caption(t("items", args: { count: count }))
}
"#;

const ENGLISH: &str = "items = Items: { $count }\n";
const ARABIC: &str = "items = العناصر: { $count }\n";

fn package(source: &str) -> Result<UiBlueprint, BlueprintError> {
    UiBlueprint::from_package_files(
        "inventory",
        [
            ("inventory/fret.toml", MANIFEST),
            ("inventory/src/main.fret", source),
            ("inventory/locales/en.ftl", ENGLISH),
            ("inventory/locales/ar.ftl", ARABIC),
        ]
        .map(|(path, text)| (path.to_owned(), text.as_bytes().to_vec())),
    )
}

fn install(store: &mut DataStore, locale: &str, source: &str) {
    let mut catalog = FluentCatalog::new(locale, [source]).unwrap();
    catalog.set_use_isolating(false);
    store.set_localizer(Some(Box::new(FluentLocalizer::new(catalog))));
}

#[test]
fn package_catalog_tracks_extern_values_and_fluent_locale() {
    let module = package(SOURCE).unwrap().compile(&[]).unwrap();
    assert!(module.fretb_bytes().is_some());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let count = store.path("inventory.count");
    assert!(store.set(count, UiValue::I64(1)));
    install(&mut store, "en", ENGLISH);
    store.flush(&mut tree);
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let caption = mount.named_node("caption").unwrap();
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Items: 1");
    assert_eq!(
        (tree.root_locale(), tree.root_direction()),
        (Some("en"), Direction::Ltr)
    );

    assert!(store.set(count, UiValue::I64(9_007_199_254_740_993)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.text_content(caption).unwrap().as_str(),
        "Items: 9007199254740993"
    );

    install(&mut store, "ar-EG", ARABIC);
    store.flush(&mut tree);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        (tree.root_locale(), tree.root_direction()),
        (Some("ar-EG"), Direction::Rtl)
    );
    assert_eq!(
        tree.text_content(caption).unwrap().as_str(),
        "العناصر: 9007199254740993"
    );

    install(&mut store, "de", "items = Anzahl: { $count }");
    store.flush(&mut tree);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        (tree.root_locale(), tree.root_direction()),
        (Some("de"), Direction::Ltr)
    );
    assert_eq!(
        tree.text_content(caption).unwrap().as_str(),
        "Anzahl: 9007199254740993"
    );
}

#[test]
fn package_compiler_rejects_a_missing_catalog_argument() {
    let source = SOURCE.replace(r#"t("items", args: { count: count })"#, r#"t("items")"#);
    let error = package(&source).unwrap_err();
    assert!(error.to_string().contains("E607"), "{error}");
}

#[test]
fn runtime_fluent_overrides_real_registry_and_app_copy_with_partial_fallback_and_inline_order() {
    use fret_core::NodeKind;
    use fret_data::{
        asset::{AssetProvider, AssetStatus, AssetUri, poll_asset},
        i18n::{L10nRequest, LocalizedPart, Localizer},
    };
    use fret_ui_assets::BuiltinAssetProvider;
    use smol_str::SmolStr;
    use std::sync::{Arc, RwLock};

    struct Shared(Arc<RwLock<FluentLocalizer>>);
    impl Localizer for Shared {
        fn input_prompt(
            &self,
            action: &str,
            _: &str,
            _: bool,
        ) -> Option<fret_data::i18n::InputPrompt> {
            Some(fret_data::i18n::InputPrompt {
                width: 18.0,
                height: 12.0,
                alt: if action == "accept" { "A" } else { "B" }.into(),
            })
        }
        fn revision(&self) -> u64 {
            self.0.read().unwrap().revision()
        }
        fn locale(&self) -> &str {
            "zh-CN"
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            assert_eq!(
                req.domain,
                Some(if req.key.starts_with("fret-ui-app-") {
                    "@fret_ui/app"
                } else {
                    "app"
                })
            );
            self.0.read().unwrap().format(req, out)
        }
        fn format_inline(
            &self,
            req: &L10nRequest<'_>,
            names: &[SmolStr],
            out: &mut Vec<LocalizedPart>,
        ) -> bool {
            self.0.read().unwrap().format_inline(req, names, out)
        }
    }
    let mut provider = BuiltinAssetProvider::default();
    let mut files = Vec::new();
    for package in &provider.manifest().packages {
        if !matches!(
            package.package_id.as_str(),
            "@fret_ui/app" | "@fret_ui/icons"
        ) {
            continue;
        }
        let root = provider
            .package_roots()
            .package_directory(&package.package_id)
            .unwrap()
            .to_owned();
        for asset in &package.assets {
            let uri = AssetUri::new(&asset.uri).unwrap();
            let AssetStatus::Ready { bytes, .. } = poll_asset(&mut provider, &uri) else {
                panic!("embedded asset")
            };
            let suffix = asset.uri.strip_prefix(&package.package_id).unwrap();
            files.push((format!("{root}{suffix}"), bytes.as_ref().to_vec()));
        }
    }
    files.push(("app/fret.toml".into(), b"[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n[dependencies]\n'@fret_ui/app' = { path = '../fret-ui-app' }\n".to_vec()));
    files.push(("app/en.ftl".into(), b"app-title = Hello { $name }\napp-fallback = Canonical app\napp-dialog.title = Settings\napp-rich = { $count } Press <span data-l10n-name=\"accept\"/> or <span data-l10n-name=\"cancel\"/>\n".to_vec()));
    files.push((
        "app/src/main.fret".into(),
        br#"@fret(1)
import { Dialog } from "@fret_ui/app/core"
action accept()
action cancel()
export component Main() {
    col {
        text &caption(t("app-title", args: { name: "Ada" }))
        text &fallback(t("app-fallback"))
        text &attribute(t("app-dialog.title"))
        rich_text &prompt(t("app-rich", args: { count: 2 }, inline: { accept: input_prompt(accept), cancel: input_prompt(cancel) }))
        Dialog(open: true, presentation: .Embedded)
    }
}
"#
        .to_vec(),
    ));
    let module = UiBlueprint::from_package_files("app", files)
        .unwrap()
        .compile(&[])
        .unwrap();
    let chinese = "app-title = 你好 { $name }\napp-dialog =\n    .title = 设置\napp-rich = { $count ->\n    [one] <span data-l10n-name=\"accept\"/>\n   *[other] <span data-l10n-name=\"cancel\"/> 或 <span data-l10n-name=\"accept\"/>\n}\nfret-ui-app-close = 关闭\n";
    let mut catalog = FluentCatalog::new("zh-CN", [chinese]).unwrap();
    catalog.set_use_isolating(false);
    let localizer = Arc::new(RwLock::new(FluentLocalizer::new(catalog)));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(Shared(Arc::clone(&localizer)))));
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let caption = mount.named_node("caption").unwrap();
    let fallback = mount.named_node("fallback").unwrap();
    let attribute = mount.named_node("attribute").unwrap();
    let prompt = mount.named_node("prompt").unwrap();
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "你好 Ada");
    assert_eq!(tree.text_content(attribute).unwrap().as_str(), "设置");
    assert_eq!(
        tree.text_content(fallback).unwrap().as_str(),
        "Canonical app"
    );
    let Some(NodeKind::RichText(rich)) = tree.kind(prompt) else {
        panic!("rich text")
    };
    assert_eq!(
        rich.inline_boxes
            .iter()
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [1, 0]
    );
    let mut nodes = vec![mount.root()];
    let mut labels = Vec::new();
    while let Some(node) = nodes.pop() {
        nodes.extend_from_slice(tree.children(node));
        if let Some(text) = tree.text_content(node) {
            labels.push(text.as_str().to_owned());
        }
        if let Some(label) = tree.semantic_node(node).and_then(|node| node.label.clone()) {
            labels.push(label.to_string());
        }
    }
    assert!(labels.iter().any(|label| label == "关闭"), "{labels:?}");
    assert!(
        labels.iter().any(|label| label == "Project settings"),
        "{labels:?}"
    );
    localizer
        .write()
        .unwrap()
        .add_resource_overriding("app-title = 欢迎 { $name }\n")
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "欢迎 Ada");
    localizer
        .write()
        .unwrap()
        .add_resource_overriding("app-rich = <span data-l10n-name=\"unknown\"/>\n")
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let Some(NodeKind::RichText(rich)) = tree.kind(prompt) else {
        panic!("rich text")
    };
    assert_eq!(
        rich.inline_boxes
            .iter()
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    localizer
        .write()
        .unwrap()
        .add_resource_overriding("app-rich = { $cancel } 或 { $accept }\n")
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let Some(NodeKind::RichText(rich)) = tree.kind(prompt) else {
        panic!("rich text")
    };
    assert_eq!(
        rich.inline_boxes
            .iter()
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [1, 0]
    );
    let idle = allocation_counter::measure(|| {
        for _ in 0..32 {
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(idle.count_total, 0);
}
