use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use allocation_counter::measure;
use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_core::{Direction, NodeKind, UiTree};
use fret_data::{
    DataStore, UiValue,
    i18n::{InputPrompt, L10nRequest, LocalizedPart, Localizer, PseudoLocalizer},
    runtime::{BundleMountOptions, FretBundle},
};
use smol_str::SmolStr;

#[derive(Clone)]
struct Catalog {
    revision: Arc<AtomicU64>,
    text: HashMap<(&'static str, &'static str), &'static str>,
}

impl Catalog {
    fn new() -> Self {
        Self {
            revision: Arc::new(AtomicU64::new(0)),
            text: HashMap::from([(("zh-CN", "title"), "标题"), (("ar", "title"), "العنوان")]),
        }
    }
}

impl Localizer for Catalog {
    fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
        Some(InputPrompt {
            width: 18.0,
            height: 12.0,
            alt: if action == "accept" { "A" } else { "B" }.into(),
        })
    }
    fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }
    fn locale(&self) -> &str {
        match self.revision() {
            1 | 4 | 5 => "zh-CN",
            2 => "ar",
            6 => "fr-CA",
            7 => "de-DE",
            _ => "en",
        }
    }
    fn direction(&self) -> Direction {
        if self.locale() == "ar" {
            Direction::Rtl
        } else {
            Direction::Ltr
        }
    }
    fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
        assert_eq!(req.context, None);
        assert!(req.plural.is_none());
        if req.key == "dialog" {
            assert_eq!(req.domain, Some("app"));
            assert_eq!(req.attr, Some("title"));
            assert_eq!(req.args().len(), 0);
            if let Some(text) = self.text.get(&(self.locale(), "title")) {
                out.push_str(text);
                if self.revision() == 5 {
                    out.push('!');
                }
                return true;
            }
        }
        if req.key == "arguments" {
            assert_eq!(req.domain, Some("app"));
            assert_eq!(req.attr, None);
            let args: HashMap<_, _> = req.args().collect();
            assert_eq!(args["signed"], &UiValue::I64(-7));
            assert_eq!(args["unsigned"], &UiValue::U64(u64::MAX));
            assert_eq!(args["number"], &UiValue::F64(1.5));
            assert_eq!(args["ratio"], &UiValue::F64(0.5));
            assert_eq!(args["active"], &UiValue::Bool(true));
            assert_eq!(
                args["name"],
                &UiValue::from("a long public string beyond small inline storage")
            );
        }
        if req.key == "library" {
            assert!(matches!(
                req.domain,
                Some("@fret_ui/app" | "@fret_ui/studio" | "@fret_ui/game")
            ));
            if matches!(self.locale(), "zh-CN" | "ar") {
                out.push_str(if self.locale() == "ar" {
                    "مكتبة"
                } else {
                    "组件"
                });
                return true;
            }
        }
        out.push_str("discard failed output");
        false
    }
    fn format_inline(
        &self,
        req: &L10nRequest<'_>,
        names: &[SmolStr],
        out: &mut Vec<LocalizedPart>,
    ) -> bool {
        assert_eq!(req.key, "prompt");
        assert_eq!(req.domain, Some("app"));
        assert_eq!(names, &[SmolStr::new("accept"), SmolStr::new("cancel")]);
        if !matches!(self.locale(), "zh-CN" | "ar") {
            out.push(LocalizedPart::Text("discard".into()));
            return false;
        }
        out.push(LocalizedPart::Text(
            if self.locale() == "ar" {
                "اضغط"
            } else {
                "按下"
            }
            .into(),
        ));
        out.push(LocalizedPart::Inline(
            if self.revision() == 4 {
                "unknown"
            } else {
                "cancel"
            }
            .into(),
        ));
        out.push(LocalizedPart::Inline("accept".into()));
        true
    }
}

fn bundle() -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("app/fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\nlocales = ['fr', 'de']\n[dependencies]\n'@fret_ui/app' = { path = '../ui-app' }\n'@fret_ui/studio' = { path = '../ui-studio' }\n'@fret_ui/game' = { path = '../ui-game' }\n");
    let english = "dialog.title = English\nfallback = Fallback\nprompt = Press <span data-l10n-name=\"accept\"/> or <span data-l10n-name=\"cancel\"/>\narguments = { $active } { $name } { $number } { $ratio } { $signed } { $unsigned }\n";
    for locale in ["en", "fr", "de"] {
        fs.insert_text(
            format!("app/locales/{locale}.ftl"),
            english.replace(
                "Fallback",
                if locale == "fr" {
                    "Repli"
                } else if locale == "de" {
                    "Ersatz"
                } else {
                    "Fallback"
                },
            ),
        );
    }
    fs.insert_text("app/src/main.fret", r#"@fret(1)
import { AppLabel } from "@fret_ui/app"
import { StudioLabel } from "@fret_ui/studio"
import { GameLabel } from "@fret_ui/game"
action accept()
action cancel()
extern readonly name: String = "name"
extern readonly unsigned: u64 = "unsigned"
extern readonly ratio: Ratio = "ratio"
export component Main() {
    col {
        text &title(t("dialog.title"))
        text &fallback(t("fallback"))
        text &arguments(t("arguments", args: { active: true, name: name, number: 1.5, ratio: ratio, signed: -7, unsigned: unsigned }))
        rich_text &prompt(t("prompt", inline: { accept: input_prompt(accept), cancel: input_prompt(cancel) }))
        AppLabel()
        StudioLabel()
        GameLabel()
    }
}
"#);
    for (suffix, name) in [
        ("app", "AppLabel"),
        ("studio", "StudioLabel"),
        ("game", "GameLabel"),
    ] {
        fs.insert_text(format!("ui-{suffix}/fret.toml"), format!("[package]\nname = '@fret_ui/{suffix}'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/lib.fret'\n[i18n]\ncanonical = 'en.ftl'\n"));
        fs.insert_text(format!("ui-{suffix}/en.ftl"), "library = Library\n");
        fs.insert_text(
            format!("ui-{suffix}/src/lib.fret"),
            format!("@fret(1)\nexport component {name}() {{ text(t(\"library\")) }}\n"),
        );
    }
    FretBundle::compile_package(&fs, "app", None, &CompileOptions::default()).unwrap()
}

fn store() -> DataStore {
    let mut store = DataStore::new();
    for (name, value) in [
        (
            "name",
            UiValue::from("a long public string beyond small inline storage"),
        ),
        ("unsigned", UiValue::U64(u64::MAX)),
        ("ratio", UiValue::F64(0.5)),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    store
}

#[test]
fn borrowed_runtime_requests_override_domains_attributes_scalars_and_inline_order_live() {
    let bundle = bundle();
    let mut tree = UiTree::new();
    let mut store = store();
    let catalog = Catalog::new();
    let revision = Arc::clone(&catalog.revision);
    store.set_localizer(Some(Box::new(catalog)));
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let title = mount.named_node("title").unwrap();
    let prompt = mount.named_node("prompt").unwrap();
    let fallback = mount.named_node("fallback").unwrap();
    for (next, expected, expected_fallback, slots) in [
        (0, "English", "Fallback", [0, 1]),
        (1, "标题", "Fallback", [1, 0]),
        (2, "العنوان", "Fallback", [1, 0]),
        (3, "English", "Fallback", [0, 1]),
        (4, "标题", "Fallback", [0, 1]),
        (5, "标题!", "Fallback", [1, 0]),
        (6, "English", "Repli", [0, 1]),
        (7, "English", "Ersatz", [0, 1]),
    ] {
        revision.store(next, Ordering::Relaxed);
        store.flush(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.text_content(title).unwrap().as_str(), expected);
        assert_eq!(
            tree.root_direction(),
            if next == 2 {
                Direction::Rtl
            } else {
                Direction::Ltr
            }
        );
        assert_eq!(
            tree.text_content(fallback).unwrap().as_str(),
            expected_fallback
        );
        let Some(NodeKind::RichText(rich)) = tree.kind(prompt) else {
            panic!("rich text")
        };
        assert_eq!(
            rich.inline_boxes()
                .iter()
                .map(|slot| slot.id)
                .collect::<Vec<_>>(),
            slots
        );
        assert!(!rich.text().contains("discard"));
        let expected_library = match next {
            1 | 4 | 5 => "组件",
            2 => "مكتبة",
            _ => "Library",
        };
        let mut nodes = vec![mount.root()];
        let mut library_count = 0;
        while let Some(node) = nodes.pop() {
            nodes.extend_from_slice(tree.children(node));
            library_count += usize::from(
                tree.text_content(node)
                    .is_some_and(|text| text.as_str() == expected_library),
            );
        }
        assert_eq!(library_count, 3);
    }
    for _ in 0..8 {
        store.flush(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
    }
    let idle = measure(|| {
        for _ in 0..128 {
            store.flush(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(idle.count_total, 0, "{idle:?}");
}

#[test]
fn pseudo_localizer_intercepts_binary_text_and_preserves_rich_inline_slots() {
    let bundle = bundle();
    let mut tree = UiTree::new();
    let mut store = store();
    let mut catalog = Catalog::new();
    catalog.text.insert(("zh-CN", "title"), "Hello");
    catalog.revision.store(1, Ordering::Relaxed);
    store.set_localizer(Some(Box::new(PseudoLocalizer::new(
        catalog,
        Direction::Rtl,
    ))));
    let mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    assert_eq!(
        tree.text_content(mount.named_node("title").unwrap())
            .unwrap()
            .as_str(),
        PseudoLocalizer::transform("Hello", Direction::Rtl)
    );
    let Some(NodeKind::RichText(rich)) = tree.kind(mount.named_node("prompt").unwrap()) else {
        panic!("rich text")
    };
    assert_eq!(
        rich.inline_boxes()
            .iter()
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [1, 0]
    );
}

#[test]
fn warmed_repeated_host_formatting_reuses_long_argument_names_values_and_output() {
    struct Repeated(Arc<AtomicU64>);
    impl Localizer for Repeated {
        fn revision(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
        fn locale(&self) -> &str {
            "en"
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            let (name, value) = req.args().next().unwrap();
            assert_eq!(name, "long_localization_argument_name");
            out.push_str(value.as_str().unwrap());
            true
        }
    }
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname = 'repeat'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'en.ftl'\n");
    fs.insert_text("en.ftl", "hello = { $long_localization_argument_name }\n");
    fs.insert_text("main.fret", "@fret(1)\nexport component Main() { text(t(\"hello\", args: { long_localization_argument_name: \"long scalar string that needs shared storage\" })) }\n");
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let revision = Arc::new(AtomicU64::new(0));
    store.set_localizer(Some(Box::new(Repeated(Arc::clone(&revision)))));
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    for next in 1..8 {
        revision.store(next, Ordering::Relaxed);
        mount.flush(&mut tree, &mut store).unwrap();
    }
    let repeated = measure(|| {
        for next in 8..136 {
            revision.store(next, Ordering::Relaxed);
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(repeated.count_total, 0, "{repeated:?}");
}

#[test]
fn warmed_localized_bindings_reuse_distinct_literal_arguments_without_allocating() {
    struct Recipients;

    impl Localizer for Recipients {
        fn revision(&self) -> u64 {
            0
        }

        fn locale(&self) -> &str {
            "en"
        }

        fn direction(&self) -> Direction {
            Direction::Ltr
        }

        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            use std::fmt::Write;

            let (arg_name, recipient) = match req.key {
                "first" => (
                    "first_recipient_localization_name",
                    "Alice from the product team",
                ),
                "second" => (
                    "second_recipient_localization_name",
                    "Bob from the engineering team",
                ),
                key => panic!("unexpected message key {key}"),
            };
            assert_eq!(req.args().len(), 2);
            let (_, value) = req.args().find(|(name, _)| *name == arg_name).unwrap();
            assert_eq!(value.as_str(), Some(recipient));
            let (_, UiValue::I64(count)) = req.args().find(|(name, _)| *name == "count").unwrap()
            else {
                panic!("expected an Int count");
            };
            write!(out, "{} {count:03}", req.key).unwrap();
            true
        }
    }

    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'recipients'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'en.ftl'\n",
    );
    fs.insert_text(
        "en.ftl",
        "first = { $first_recipient_localization_name }: { $count }\nsecond = { $second_recipient_localization_name }: { $count }\n",
    );
    fs.insert_text(
        "main.fret",
        r#"@fret(1)
extern readonly count: Int = "count"
export component Main() {
    col {
        text &first(t("first", args: { count: count, first_recipient_localization_name: "Alice from the product team" }))
        text &second(t("second", args: { count: count, second_recipient_localization_name: "Bob from the engineering team" }))
    }
}
"#,
    );
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let count = store.path("count");
    assert!(store.set(count, UiValue::I64(0)));
    store.set_localizer(Some(Box::new(Recipients)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[count]),
        )
        .unwrap();
    let first = mount.named_node("first").unwrap();
    let second = mount.named_node("second").unwrap();
    for next in 1..8 {
        assert!(store.set(count, UiValue::I64(next)));
        mount.flush(&mut tree, &mut store).unwrap();
    }
    for next in 8..136 {
        assert!(store.set(count, UiValue::I64(next)));
        let frame = measure(|| mount.flush(&mut tree, &mut store).unwrap());
        assert_eq!(frame.count_total, 0, "frame {next}: {frame:?}");
        for (node, prefix) in [(first, "first "), (second, "second ")] {
            let text = tree.text_content(node).unwrap();
            let count = text.as_str().strip_prefix(prefix).unwrap();
            assert_eq!(count.parse::<i64>(), Ok(next));
        }
    }
}

#[test]
fn custom_catalog_live_overrides_real_app_studio_and_game_registry_copy() {
    use fret_compiler::PackageFs;
    use std::{collections::BTreeSet, fs, path::Path};

    struct RegistryFs(MemoryPackageFs);
    impl PackageFs for RegistryFs {
        fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
            let mut names: BTreeSet<_> = self.0.list_dir(dir).into_iter().flatten().collect();
            if let Ok(entries) = fs::read_dir(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(dir),
            ) {
                names
                    .extend(entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()));
            }
            (!names.is_empty()).then(|| names.into_iter().collect())
        }
        fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
            self.0.read_bytes(path).or_else(|| {
                fs::read(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../..")
                        .join(path),
                )
                .ok()
            })
        }
    }
    struct RegistryCatalog {
        revision: Arc<AtomicU64>,
        messages: HashMap<(&'static str, &'static str, &'static str), &'static str>,
    }
    impl Localizer for RegistryCatalog {
        fn revision(&self) -> u64 {
            self.revision.load(Ordering::Relaxed)
        }
        fn locale(&self) -> &str {
            match self.revision() {
                1 => "zh-CN",
                2 => "ar",
                _ => "en",
            }
        }
        fn direction(&self) -> Direction {
            if self.locale() == "ar" {
                Direction::Rtl
            } else {
                Direction::Ltr
            }
        }
        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            let Some(domain) = req.domain else {
                panic!("registry request needs package domain")
            };
            if let Some(text) = self.messages.get(&(self.locale(), domain, req.key)) {
                out.push_str(text);
                true
            } else {
                out.push_str("discard failed registry output");
                false
            }
        }
    }
    let mut memory = MemoryPackageFs::new();
    memory.insert_text("localization-app/fret.toml", "[package]\nname = 'localized-app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n[dependencies]\n'@fret_ui/app' = { path = '../registries/fret-ui-app' }\n'@fret_ui/studio' = { path = '../registries/fret-ui-studio' }\n'@fret_ui/game' = { path = '../registries/fret-ui-game' }\n");
    memory.insert_text("localization-app/en.ftl", "app-title = Application\n");
    memory.insert_text(
        "localization-app/src/main.fret",
        r#"@fret(1)
import { Dialog } from "@fret_ui/app/core"
import { TreeOutlinerRow } from "@fret_ui/studio"
import { WorldMarkerPin } from "@fret_ui/game"
export component Main() {
    col {
        text(t("app-title"))
        Dialog(open: true, presentation: .Embedded)
        TreeOutlinerRow()
        WorldMarkerPin()
    }
}
"#,
    );
    let bundle = FretBundle::compile_package(
        &RegistryFs(memory),
        "localization-app",
        None,
        &CompileOptions::default(),
    )
    .unwrap();
    let mut messages = HashMap::new();
    for (locale, text) in [
        ("zh-CN", ["应用", "关闭", "对象", "目标"]),
        ("ar", ["التطبيق", "إغلاق", "كائن", "الهدف"]),
    ] {
        for ((domain, key), text) in [
            ("localized-app", "app-title"),
            ("@fret_ui/app", "fret-ui-app-close"),
            ("@fret_ui/studio", "fret-ui-studio-object"),
            ("@fret_ui/game", "fret-ui-game-objective"),
        ]
        .into_iter()
        .zip(text)
        {
            messages.insert((locale, domain, key), text);
        }
    }
    let revision = Arc::new(AtomicU64::new(0));
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(RegistryCatalog {
        revision: Arc::clone(&revision),
        messages,
    })));
    let mut tree = UiTree::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    for (next, expected) in [
        (0, ["Application", "Close", "Object", "Objective"]),
        (1, ["应用", "关闭", "对象", "目标"]),
        (2, ["التطبيق", "إغلاق", "كائن", "الهدف"]),
        (3, ["Application", "Close", "Object", "Objective"]),
    ] {
        revision.store(next, Ordering::Relaxed);
        store.flush(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
        let mut nodes = vec![mount.root()];
        let mut labels = BTreeSet::new();
        while let Some(node) = nodes.pop() {
            nodes.extend_from_slice(tree.children(node));
            if let Some(text) = tree.text_content(node) {
                labels.insert(text.as_str().to_owned());
            }
            if let Some(label) = tree.semantic_node(node).and_then(|node| node.label.clone()) {
                labels.insert(label.to_string());
            }
        }
        for expected in expected {
            assert!(
                labels.contains(expected),
                "missing {expected:?}: {labels:?}"
            );
        }
        assert!(labels.contains("Project settings"));
        assert!(!labels.iter().any(|text| text.contains("discard")));
    }
    for _ in 0..4 {
        store.flush(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
    }
    let idle = measure(|| {
        for _ in 0..32 {
            store.flush(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(idle.count_total, 0, "{idle:?}");
}
