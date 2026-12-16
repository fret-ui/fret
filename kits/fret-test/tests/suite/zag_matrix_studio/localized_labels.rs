//! Resolve labels on the authored nodes, including hidden variants and popup parts.
use super::mount;

#[test]
fn localized_labels_matrix_preserves_english_and_publishes_host_overrides() {
    let cases = [
        (
            r#"app::Tabs(items:[{id:1u64,label:"A",closable:true}],PROPS)"#,
            r#"close_prefix:"Schließen""#,
            "Close A",
            "Schließen A",
        ),
        (
            r#"app::TagInput(items:[{id:1u64,label:"A"}],value <=> tags,PROPS)"#,
            r#"remove_prefix:"Entfernen""#,
            "Remove A",
            "Entfernen A",
        ),
        (
            "app::Dialog(open <=> opened,PROPS)",
            r#"close_label:"关闭""#,
            "Close",
            "关闭",
        ),
        (
            "app::Pagination(page <=> page,page_count:3,PROPS)",
            r#"page_prefix:"Seite""#,
            "Page 1",
            "Seite 1",
        ),
        (
            r#"app::Carousel(page <=> page,slides:[{id:1u64,label:"A"},{id:2u64,label:"B"}],autoplay:4,show_autoplay_toggle:true,PROPS)"#,
            r#"page_prefix:"Seite",pause_label:"暂停轮播",start_label:"开始轮播""#,
            "Page 1|Pause slide rotation",
            "Seite 1|暂停轮播",
        ),
        (
            "studio::CommandPalette(open <=> opened, PROPS)",
            r#"palette_label:"命令面板",search_label:"搜索命令""#,
            "Command palette|Command palette|Search commands",
            "命令面板|命令面板|搜索命令",
        ),
        (
            "studio::AssetPickerPopover(open <=> opened, PROPS)",
            r#"matches_label:"匹配资源",choose_label:"选择资源",search_label:"搜索资源""#,
            "Matching assets|Choose Asset|Choose Asset|Search assets",
            "匹配资源|选择资源|选择资源|搜索资源",
        ),
        (
            "studio::AssetPickerPopover(open <=> opened,items:[], PROPS)",
            r#"matches_label:"匹配资源""#,
            "Matching assets",
            "匹配资源",
        ),
        (
            "studio::ColorPickerPopover(open <=> opened, hdr:true,PROPS)",
            r#"hue_label:"色相",opacity_label:"不透明度",plane_label:"饱和度和亮度",exposure_label:"曝光",hex_label:"十六进制颜色",close_label:"关闭拾色器""#,
            "Hue|Hue|Opacity|Saturation and value|Exposure|Hex color|Close color picker",
            "色相|色相|不透明度|饱和度和亮度|曝光|十六进制颜色|关闭拾色器",
        ),
        (
            r#"studio::DevTools(view <=> store_view,store_selected:{id:1u64,label:"A",can_edit:true},PROPS)"#,
            r#"paths_label:"搜索路径",value_label:"建议值""#,
            "Find store paths|Proposed value",
            "搜索路径|建议值",
        ),
        (
            "studio::DevTools(PROPS)",
            r#"tools_label:"开发工具",nodes_label:"搜索节点",overlays_label:"检查叠层",states_label:"预览状态""#,
            "DevTools|Find nodes|Inspection overlays|Preview states",
            "开发工具|搜索节点|检查叠层|预览状态",
        ),
        (
            "studio::LogConsole(PROPS)",
            r#"show_prefix:"显示",search_label:"搜索日志""#,
            "Show Info|Search log messages",
            "显示 Info|搜索日志",
        ),
        (
            "studio::PropertyRow(read_only:true,PROPS)",
            r#"read_only_label:"只读""#,
            "Read only",
            "只读",
        ),
        (
            "studio::TimelineEditor(mode <=> timeline_mode,range_bar:{domain_start:0,domain_end:10,start:1,end:2,start_fraction:0.1,end_fraction:0.2},PROPS)",
            r#"tracks_label:"关键帧轨道",curves_label:"数值曲线",view_label:"时间线视图",resize_label:"调整面板",range_label:"可见时间 1 至 2""#,
            "Keyframe tracks|Value curves|Timeline view|Resize timeline panes|Visible time 1 to 2",
            "关键帧轨道|数值曲线|时间线视图|调整面板|可见时间 1 至 2",
        ),
        (
            "studio::WorkbenchInspector(PROPS)",
            r#"inspector_label:"属性面板",filter_label:"筛选属性""#,
            "Property inspector|Filter properties",
            "属性面板|筛选属性",
        ),
        (
            "studio::WorkbenchOutliner(PROPS)",
            r#"search_label:"搜索对象""#,
            "Search objects",
            "搜索对象",
        ),
    ];
    for (component, props, english, translated) in cases {
        for (args, names) in [("", english), (props, translated)] {
            let body = component.replace("PROPS", args);
            let mut ui = mount(
                r#"import "@fret_ui/app" as app
import "@fret_ui/studio" as studio
state store_view: RowKey? = 3u64
state opened: Bool = true
state timeline_mode: String = "Split"
state page: Int = 1
state tags: List<RowKey> = [1u64]"#,
                &body,
                &[],
            );
            let mut labels: Vec<_> = ui
                .tree
                .node_ids()
                .filter_map(|node| ui.tree.authored_semantics(node)?.label.clone())
                .collect();
            for name in names.split('|') {
                let index = labels
                    .iter()
                    .position(|label| label.as_str() == name)
                    .unwrap_or_else(|| panic!("{body} missing {name} in {labels:?}"));
                labels.swap_remove(index);
            }
            if component.contains("Carousel") {
                let toggle = super::control_part(&ui, "carousel", "autoplay_toggle");
                super::click(&mut ui, toggle);
                assert_eq!(
                    ui.tree.authored_semantics(toggle).unwrap().label.as_deref(),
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
