//! Check each translation at the same semantic endpoint as its English fallback.
use std::{fmt::Write as _, sync::Arc};

use super::AccessFrame;
use fret_a11y::accesskit::Role;
use fret_data::DataStore;
use fret_test::FretTester;

#[derive(Clone, Copy)]
struct Target {
    part: Option<&'static str>,
    role: Option<Role>,
}

const fn part(name: &'static str, role: Role) -> Target {
    Target {
        part: Some(name),
        role: Some(role),
    }
}
const fn role(role: Role) -> Target {
    Target {
        part: None,
        role: Some(role),
    }
}
const fn hidden(name: &'static str) -> Target {
    Target {
        part: Some(name),
        role: None,
    }
}

#[track_caller]
fn assert_label(ui: &FretTester, frame: &AccessFrame, target: Target, label: &str) {
    let mount = ui.mounted().unwrap();
    let mut matching = ui.tree.node_ids().filter(|&id| {
        let name = match target.part {
            Some("thumb" | "input" | "handle") => mount.controller_part(id),
            _ => mount.part(id),
        };
        if name != target.part {
            return false;
        }
        if let Some(role) = target.role {
            if frame.bridge.published_id(id).is_none() {
                return false;
            }
            let node = frame.node(id);
            node.role() == role
                && (if role == Role::Label {
                    node.value()
                } else {
                    node.label()
                }) == Some(label)
        } else {
            frame.bridge.published_id(id).is_none()
                && ui
                    .tree
                    .authored_semantics(id)
                    .is_some_and(|s| s.label.as_deref() == Some(label))
        }
    });
    assert!(
        matching.next().is_some(),
        "missing {:?} {:?} {label}",
        target.part,
        target.role
    );
    assert!(
        matching.next().is_none(),
        "duplicate {:?} {:?} {label}",
        target.part,
        target.role
    );
}

#[test]
fn localized_labels_matrix_preserves_english_and_publishes_host_overrides() {
    use Role::*;
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static [Target],
    );
    const CASES: &[Case] = &[
        (
            r#"app::Carousel(page <=> page, slides:[{id:1u64,label:"A"}],show_autoplay_toggle:true,PROPS)"#,
            r#"unavailable_label:"无法轮播""#,
            "Slide rotation unavailable",
            "无法轮播",
            &[part("autoplay_toggle", Button)],
        ),
        (
            r#"studio::PropertyRow(label:"Scale",mixed:true,PROPS)"#,
            r#"mixed_label:"多个值""#,
            "Scale: Mixed values",
            "Scale: 多个值",
            &[role(Status)],
        ),
        (
            r#"studio::DockTabBar(tabs:[{id:1u64,label:"A",dirty:true}],PROPS)"#,
            r#"unsaved_label:"未保存""#,
            "A, unsaved changes",
            "A, 未保存",
            &[part("tab", Tab)],
        ),
        (
            r#"studio::TimelineEditor(mode <=> timeline_mode,rows:[{id:"one",label:"Track",top:0dp,height:36dp,muted:true,locked:true,collapsed:true}],PROPS)"#,
            r#"muted_label:"静音",locked_label:"锁定",collapsed_label:"折叠""#,
            "Track, muted, locked, collapsed",
            "Track, 静音, 锁定, 折叠",
            &[role(Label)],
        ),
        (
            r#"studio::ColorPickerPopover(open <=> opened,picker_view <=> projected,PROPS)"#,
            r#"opacity_label:"不透明度""#,
            "Opacity|Opacity",
            "不透明度|不透明度",
            &[
                part("alpha_track", GenericContainer),
                part("input", SpinButton),
            ],
        ),
        (
            r#"app::Tabs(items:[{id:1u64,label:"A",closable:true}],PROPS)"#,
            r#"close_prefix:"Schließen""#,
            "Close A",
            "Schließen A",
            &[part("close", Button)],
        ),
        (
            r#"app::TagInput(items:[{id:1u64,label:"A"}],value <=> tags,PROPS)"#,
            r#"remove_prefix:"Entfernen""#,
            "Remove A",
            "Entfernen A",
            &[part("chip_remove", Button)],
        ),
        (
            "app::Dialog(open <=> opened,PROPS)",
            r#"close_label:"关闭""#,
            "Close",
            "关闭",
            &[part("close", Button)],
        ),
        (
            "app::Pagination(page <=> page,page_count:3,PROPS)",
            r#"page_prefix:"Seite""#,
            "Page 1",
            "Seite 1",
            &[role(Button)],
        ),
        (
            r#"app::Carousel(page <=> page,slides:[{id:1u64,label:"A"},{id:2u64,label:"B"}],autoplay:4,show_autoplay_toggle:true,PROPS)"#,
            r#"page_prefix:"Seite",pause_label:"暂停轮播",start_label:"开始轮播""#,
            "Page 1|Pause slide rotation",
            "Seite 1|暂停轮播",
            &[part("dot", Button), part("autoplay_toggle", Button)],
        ),
        (
            "studio::CommandPalette(open <=> opened, PROPS)",
            r#"palette_label:"命令面板",search_label:"搜索命令""#,
            "Command palette|Command palette|Search commands",
            "命令面板|命令面板|搜索命令",
            &[
                hidden("trigger"),
                part("content", Dialog),
                part("input", EditableComboBox),
            ],
        ),
        (
            "studio::AssetPickerPopover(open <=> opened, PROPS)",
            r#"matches_label:"匹配资源",choose_label:"选择资源",search_label:"搜索资源""#,
            "Matching assets|Choose Asset|Choose Asset|Search assets",
            "匹配资源|选择资源|选择资源|搜索资源",
            &[
                role(Tree),
                part("trigger", Button),
                part("content", Dialog),
                part("search", TextInput),
            ],
        ),
        (
            "studio::AssetPickerPopover(open <=> opened,items:[],empty:false, PROPS)",
            r#"matches_label:"匹配资源""#,
            "Matching assets",
            "匹配资源",
            &[role(ListBox)],
        ),
        (
            "studio::ColorPickerPopover(open <=> opened, hdr:true,PROPS)",
            r#"hue_label:"色相",opacity_label:"不透明度",plane_label:"饱和度和亮度",exposure_label:"曝光",hex_label:"十六进制颜色",close_label:"关闭拾色器""#,
            "Hue|Hue|Opacity|Saturation and value|Exposure|Hex color|Close color picker|Opacity",
            "色相|色相|不透明度|饱和度和亮度|曝光|十六进制颜色|关闭拾色器|不透明度",
            &[
                hidden("hue_track"),
                part("thumb", Slider),
                part("thumb", Slider),
                part("plane", GenericContainer),
                part("exposure_track", GenericContainer),
                part("hex", TextInput),
                part("close", Button),
                part("input", SpinButton),
            ],
        ),
        (
            r#"studio::DevTools(view <=> store_view,store_selected:{id:1u64,label:"A",can_edit:true},PROPS)"#,
            r#"paths_label:"搜索路径",value_label:"建议值""#,
            "Find store paths|Proposed value",
            "搜索路径|建议值",
            &[role(TextInput), role(TextInput)],
        ),
        (
            "studio::DevTools(PROPS)",
            r#"tools_label:"开发工具",nodes_label:"搜索节点",overlays_label:"检查叠层",states_label:"预览状态""#,
            "DevTools|Find nodes|Inspection overlays|Preview states",
            "开发工具|搜索节点|检查叠层|预览状态",
            &[
                part("devtools", GenericContainer),
                role(TextInput),
                role(GenericContainer),
                role(GenericContainer),
            ],
        ),
        (
            "studio::LogConsole(PROPS)",
            r#"show_prefix:"显示",search_label:"搜索日志",info_label:"信息",warnings_label:"警告",errors_label:"错误",success_label:"成功""#,
            "Show Info|Show Warnings|Show Errors|Show Success|Search log messages",
            "显示 信息|显示 警告|显示 错误|显示 成功|搜索日志",
            &[
                role(CheckBox),
                role(CheckBox),
                role(CheckBox),
                role(CheckBox),
                part("search", TextInput),
            ],
        ),
        (
            "studio::PropertyRow(read_only:true,PROPS)",
            r#"read_only_label:"只读""#,
            "Read only",
            "只读",
            &[part("root", Image)],
        ),
        (
            "studio::TimelineEditor(mode <=> timeline_mode,range_bar:{domain_start:0,domain_end:10,start:1,end:2,start_fraction:0.1,end_fraction:0.2},PROPS)",
            r#"tracks_label:"关键帧轨道",curves_label:"数值曲线",view_label:"时间线视图",resize_label:"调整面板",range_label:"可见时间 1 至 2""#,
            "Keyframe tracks|Value curves|Timeline view|Resize timeline panes|Visible time 1 to 2",
            "关键帧轨道|数值曲线|时间线视图|调整面板|可见时间 1 至 2",
            &[
                part("canvas", Pane),
                part("canvas", Pane),
                role(RadioGroup),
                part("handle", Splitter),
                part("range_bar", Button),
            ],
        ),
        (
            "studio::WorkbenchInspector(PROPS)",
            r#"inspector_label:"属性面板",filter_label:"筛选属性""#,
            "Property inspector|Filter properties",
            "属性面板|筛选属性",
            &[
                part("inspector", GenericContainer),
                part("filter", TextInput),
            ],
        ),
        (
            "studio::WorkbenchOutliner(PROPS)",
            r#"search_label:"搜索对象""#,
            "Search objects",
            "搜索对象",
            &[part("search", TextInput)],
        ),
    ];
    let mut source = String::from(
        r#"@fret(1)
import "@fret_ui/app" as app
import "@fret_ui/studio" as studio
import { StudioTokens } from "@fret_ui/studio/themes"
import { studio_high_contrast } from "@fret_ui/studio/themes"
"#,
    );
    for (index, &(component, props, ..)) in CASES.iter().enumerate() {
        for (suffix, args) in [("En", ""), ("Tr", props)] {
            let body = component.replace("PROPS", args);
            writeln!(
                source,
                r#"
export component Case{index:02}{suffix}() {{
    state store_view: RowKey? = 3u64
    state opened: Bool = true
    state projected: studio::ColorPickerView = {{open:true,linear:#336699}}
    state timeline_mode: String = "Split"
    state page: Int = 1
    state tags: List<RowKey> = [1u64]
    col(w: 100vw, h: 100vh, pad: 12px, gap: 10px)
        @theme(apply: $env.prefers_high_contrast ? studio_high_contrast : StudioTokens) {{
        {body}
    }}
}}"#,
            )
            .unwrap();
        }
    }
    let tags = fret_tooling::standard_tags();
    let module = crate::package_fixtures::fixture(&source)
        .compile(&tags)
        .unwrap();
    for (index, &(component, props, english, translated, targets)) in CASES.iter().enumerate() {
        for (suffix, args, names) in [("En", "", english), ("Tr", props, translated)] {
            let entry = format!("Case{index:02}{suffix}");
            let mut ui = FretTester::mount_compiled(
                Arc::clone(&module),
                &entry,
                super::SIZE,
                DataStore::new(),
                Default::default(),
            )
            .unwrap();
            super::tick(&mut ui);
            let native = AccessFrame::read(&ui);
            let body = component.replace("PROPS", args);
            assert_eq!(names.split('|').count(), targets.len(), "{body}");
            for (name, target) in names.split('|').zip(targets) {
                assert_label(&ui, &native, *target, name);
            }
            if component.contains("autoplay:4") {
                let toggle = super::control_part(&ui, "carousel", "autoplay_toggle");
                super::click(&mut ui, toggle);
                assert_eq!(
                    AccessFrame::read(&ui).node(toggle).label(),
                    Some(if args.is_empty() {
                        "Start slide rotation"
                    } else {
                        "开始轮播"
                    })
                );
            }
        }
    }
}
