use std::{collections::BTreeMap, sync::OnceLock, time::Duration};

use fret_core::{NodeId, semantics::SemanticsRole};
use fret_data::{DataStore, UiValue};
use fret_render::Color;
use fret_syntax::ast::{self, AstNode};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::{mount_tracked, only_in_snapshot},
    fixtures::{assert_trigger, keyed, mount_registry_fixture, mounted_path, tags},
    gallery::{gallery_data, register_mono},
    outliner::attach_outliner,
    package_fixtures,
};

pub(super) const DUAL_SIZE: [u32; 2] = [888, 648];

pub(super) fn dual_registry() -> (FretTester, fret_data::PathId, NodeId) {
    let source = package_fixtures::fixture(
        r#"@fret(1)
import { Dialog, Input, NumberField, dark, light } from "@fret_ui/app"
import { StudioTokens, studio_dark, studio_light } from "@fret_ui/studio"
import { Gallery } from "@fret_ui/stories/studio/workspace.fret"

extern readonly dark_scheme: Bool

action open_settings() = "preview.settings.open"
action close_settings() = "preview.settings.close"
action save_settings() = "preview.settings.save"

export component Story() {
    state settings_open: Bool = false
    state project_name: String = "Atlas"
    state sample_count: Number? = 8.0
    col(w: 888px, h: 648px, bg: $StudioTokens.surface.base, pad: $StudioTokens.space.xl,
        gap: $StudioTokens.space.md) @theme(apply: [dark_scheme ? dark : light,
                                                  dark_scheme ? studio_dark : studio_light]) {
        Dialog(open <=> settings_open, title: "Project settings", trigger_label: "Project settings",
            request_open: true, request_dismiss: true, show_cancel: true, show_confirm: true) {
            on open => emit open_settings()
            on close => emit close_settings()
            on dismiss => emit close_settings()
            on confirm => emit save_settings()
            fill body {
                Input(label: "Project name", description: "Used for the project and export folder.",
                    value <=> project_name)
                NumberField(label: "Samples", value: sample_count, min: 1, max: 64)
            }
        }
        Gallery()
    }
}
"#,
    );
    let mut store = gallery_data();
    let scheme = store.path("dark_scheme");
    assert!(store.set(scheme, true.into()));
    let mut tester = mount_tracked(
        source,
        "Story",
        (DUAL_SIZE[0] as f32, DUAL_SIZE[1] as f32),
        &tags(),
        store,
    );
    attach_outliner(&mut tester);
    register_mono(&mut tester);
    tester.pump(Duration::ZERO).unwrap();
    let trigger = keyed(&tester, "dialog_trigger");
    tester.click(&Finder::Key("dialog_trigger"), true).unwrap();
    let output = tester.take_output();
    assert_trigger(&tester, &output.actions, trigger, "preview.settings.open");
    let open = mounted_path(&tester, "settings_open");
    assert!(tester.store.set(open, UiValue::Bool(true)));
    tester.pump(Duration::ZERO).unwrap();
    let dialog = keyed(&tester, "dialog_panel");
    assert_eq!(tester.tree.layer_surface(dialog), Some(tester.root()));
    assert_eq!(
        tester.tree.semantic_node(dialog).unwrap().role,
        SemanticsRole::Dialog
    );
    (tester, scheme, dialog)
}

pub(super) fn registry_palette(registry: &'static str, theme: &str) -> impl Fn(&str) -> Color {
    static PALETTES: [OnceLock<BTreeMap<String, Color>>; 6] = [const { OnceLock::new() }; 6];
    let (index, schema, base, theme_name) = match (registry, theme) {
        ("app", "light") => (0, "AppTokens", "light", "light"),
        ("app", "dark") => (1, "AppTokens", "light", "dark"),
        ("app", "high-contrast") => (2, "AppTokens", "light", "high_contrast"),
        ("studio", "light") => (3, "StudioTokens", "dark", "studio_light"),
        ("studio", "dark") => (4, "StudioTokens", "dark", "studio_dark"),
        ("studio", "high-contrast") => (5, "StudioTokens", "dark", "studio_high_contrast"),
        _ => panic!("unknown palette {registry}/{theme}"),
    };
    let colors =
        PALETTES[index].get_or_init(|| palette_colors(registry, theme, schema, base, theme_name));
    move |name: &str| colors[name.trim_start_matches('$').replace('-', "_").as_str()]
}

fn palette_colors(
    registry: &'static str,
    theme: &str,
    schema: &str,
    base: &str,
    theme_name: &str,
) -> BTreeMap<String, Color> {
    use std::fmt::Write;

    let source = package_fixtures::source(&format!("@fret_ui/{registry}/src/themes/{base}.fret"));
    let module = ast::Module::cast(fret_syntax::parse(source).root()).unwrap();
    let colors: Vec<_> = schema_fields(&module.tokens().next().unwrap())
        .into_iter()
        .filter_map(|(name, field)| {
            (field.type_expr().unwrap().syntax().text() == "Color").then_some(name)
        })
        .collect();
    let mut probes = String::new();
    for name in &colors {
        writeln!(
            probes,
            "frame(key: \"{name}\", w: 1px, h: 1px, bg: ${schema}.{name}) {{}}"
        )
        .unwrap();
    }
    let theme_file = theme.replace('-', "_");
    let imports = if base == theme_file {
        format!(
            "import {{ {schema}, {theme_name} }} from \"@fret_ui/{registry}/themes/{base}.fret\""
        )
    } else {
        format!(
            "import {{ {schema} }} from \"@fret_ui/{registry}/themes/{base}.fret\"\n\
             import {{ {theme_name} }} from \"@fret_ui/{registry}/themes/{theme_file}.fret\""
        )
    };
    let tester = mount_registry_fixture(
        registry,
        "Fixture",
        format!(
            r#"@fret(1)
{imports}
export component Fixture() {{
    stack @theme(apply: {theme_name}) {{
        {probes}
    }}
}}
"#,
        ),
        (16.0, 16.0),
        DataStore::new(),
    );
    let snapshot = tester.snapshot();
    colors
        .into_iter()
        .map(|name| {
            let node = only_in_snapshot(&snapshot, &Finder::Key(&name));
            let paint = tester.tree.style(node).unwrap().background;
            (name, paint)
        })
        .collect()
}

fn token_key(key: ast::TokenKey) -> String {
    let token = key.spelling().unwrap();
    fret_syntax::decode_string_literal(token.text()).unwrap_or_else(|| token.text().to_owned())
}

pub(super) fn schema_fields(tokens: &ast::Tokens) -> BTreeMap<String, ast::TokenField> {
    fn collect(
        group: ast::TokenGroup,
        prefix: &str,
        fields: &mut BTreeMap<String, ast::TokenField>,
    ) {
        let prefix = format!("{prefix}{}.", token_key(group.key().unwrap()));
        for field in group.fields() {
            let name = format!("{prefix}{}", token_key(field.key().unwrap()));
            assert!(fields.insert(name, field).is_none());
        }
        for child in group.groups() {
            collect(child, &prefix, fields);
        }
    }

    let mut fields = BTreeMap::new();
    for field in tokens.fields() {
        assert!(
            fields
                .insert(token_key(field.key().unwrap()), field)
                .is_none()
        );
    }
    for group in tokens.groups() {
        collect(group, "", &mut fields);
    }
    fields
}

cpu_only! { include!("palette_cases.rs"); }
