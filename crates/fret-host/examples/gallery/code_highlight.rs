//! CST-based `@fret(1)` syntax highlighting into retained `RichText` plus
//! headless GPU capture helpers for Plan 88 Playground presets and Flagship Gallery views.

use std::{fs, path::Path, sync::Arc};

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree, UiValue,
    layout::{
        AlignItems, Display, EdgeInsets, FlexDirection, LayoutDirection, Length, ViewportMetrics,
    },
    paint::PaintCache,
    text::{
        Alignment, FontWeight, LineHeight, OverflowWrap, RichText, TextDirection, TextLayoutCache,
        TextSpan, TextStyle, WhiteSpace,
    },
};
use fret_data::{
    ColorScheme, DataStore, SurfaceEnvironment,
    patch::{
        CustomTagSpec, EnvironmentScope, MountOptions, VirtualAdapterError, VirtualAdapters,
        VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle, VirtualRevision,
        VirtualWindowItem, VirtualWindowSnapshot,
    },
    schema::{AdapterDescriptor, AdapterTopology},
};
use fret_render::{Color, DrawList, UiSurface};
use fret_syntax::{ParseLimits, SyntaxElement, SyntaxKind as Kind, SyntaxNode};

use super::{GalleryTheme, Result, package, render_draw_list_png};

#[derive(Clone, Copy)]
enum Scope {
    Gutter,
    Comment,
    Keyword,
    Attribute,
    TagBuiltin,
    Tag,
    TypeBuiltin,
    Type,
    Constant,
    Function,
    Property,
    Handle,
    TokenQuery,
    String,
    Number,
    ColorLit,
    Operator,
    Punctuation,
}

fn scope_color(scope: Scope, theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark
        | GalleryTheme::Zinc
        | GalleryTheme::Blue
        | GalleryTheme::Rose
        | GalleryTheme::Amber => match scope {
            Scope::Gutter => [152, 152, 162],
            Scope::Comment => [168, 168, 178],
            Scope::Keyword => [210, 175, 255],
            Scope::Attribute => [243, 188, 135],
            Scope::TagBuiltin => [244, 173, 186],
            Scope::Tag => [243, 199, 154],
            Scope::TypeBuiltin => [147, 221, 211],
            Scope::Type => [166, 211, 245],
            Scope::Constant => [230, 178, 224],
            Scope::Function => [166, 186, 255],
            Scope::Property => [223, 206, 156],
            Scope::Handle => [239, 169, 212],
            Scope::TokenQuery => [168, 223, 207],
            Scope::String => [169, 214, 162],
            Scope::Number => [243, 188, 150],
            Scope::ColorLit => [241, 173, 162],
            Scope::Operator => [177, 197, 235],
            Scope::Punctuation => [184, 184, 194],
        },
        GalleryTheme::Light | GalleryTheme::Pine => match scope {
            Scope::Gutter => [96, 104, 116],
            Scope::Comment => [90, 106, 128],
            Scope::Keyword => [124, 58, 237],
            Scope::Attribute => [180, 83, 9],
            Scope::TagBuiltin => [190, 24, 93],
            Scope::Tag => [154, 52, 18],
            Scope::TypeBuiltin => [15, 118, 110],
            Scope::Type => [29, 78, 216],
            Scope::Constant => [147, 51, 234],
            Scope::Function => [37, 99, 235],
            Scope::Property => [113, 63, 18],
            Scope::Handle => [162, 28, 175],
            Scope::TokenQuery => [15, 118, 110],
            Scope::String => [21, 128, 61],
            Scope::Number => [194, 65, 12],
            Scope::ColorLit => [185, 28, 28],
            Scope::Operator => [51, 65, 85],
            Scope::Punctuation => [82, 82, 91],
        },
        GalleryTheme::HighContrast => match scope {
            Scope::Gutter => [212, 212, 212],
            Scope::Comment => [212, 212, 212],
            Scope::Keyword | Scope::Attribute => [255, 223, 107],
            Scope::TagBuiltin | Scope::Tag => [125, 211, 252],
            Scope::TypeBuiltin | Scope::Type | Scope::TokenQuery => [126, 245, 196],
            Scope::String | Scope::Number | Scope::ColorLit => [253, 186, 116],
            Scope::Constant | Scope::Function | Scope::Handle => [249, 168, 212],
            Scope::Property | Scope::Operator | Scope::Punctuation => [255, 255, 255],
        },
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

const BUILTIN_TAGS: &[&str] = &[
    "box",
    "row",
    "col",
    "flow",
    "grid",
    "grid_lanes",
    "stack",
    "frame",
    "spacer",
    "text",
    "rich_text",
    "rich",
    "text_input",
    "text_area",
    "button",
    "sprite",
    "nine_slice",
    "icon",
    "image",
    "scroll_view",
    "scroll",
    "viewport",
    "host_slot",
    "render_slot",
    "canvas",
    "custom",
];

const BUILTIN_TYPES: &[&str] = &[
    "Secret",
    "Props",
    "Skin",
    "Bool",
    "Int",
    "u64",
    "Number",
    "Ratio",
    "RatioScale",
    "Length",
    "NonPercentLength",
    "Angle",
    "Duration",
    "Color",
    "Gradient",
    "String",
    "RichSpan",
    "RichText",
    "Size",
    "TrackSize",
    "List",
    "RowKey",
];

const KEYWORDS: &[&str] = &[
    "import",
    "export",
    "package",
    "from",
    "as",
    "enum",
    "struct",
    "type",
    "const",
    "context",
    "fn",
    "extern",
    "readonly",
    "secret",
    "action",
    "state",
    "computed",
    "let",
    "tokens",
    "theme",
    "extends",
    "skin",
    "component",
    "wraps",
    "inout",
    "event",
    "out",
    "slot",
    "fill",
    "part",
    "override",
    "provide",
    "consume",
    "if",
    "else",
    "match",
    "for",
    "in",
    "key",
    "set",
    "emit",
    "write_intent",
    "on",
    "when",
    "using",
    "keyframes",
    "to",
    "choreography",
    "handoff",
    "cue",
    "at",
    "play",
    "transition",
    "keymap",
    "command_context",
    "mask",
];

fn collect_scopes(node: &SyntaxNode, out: &mut Vec<(usize, usize, Scope)>) {
    for element in node.children_with_tokens() {
        match element {
            SyntaxElement::Node(child) => collect_scopes(&child, out),
            SyntaxElement::Token(token) => {
                let range = token.range();
                if range.start == range.end {
                    continue;
                }
                let kind = token.kind();
                let text = token.text();
                let owner = node.kind();
                let parent = node.parent().map(SyntaxNode::kind);
                let scope = match kind {
                    Kind::DocComment | Kind::LineComment | Kind::BlockComment => Scope::Comment,
                    _ if kind.is_trivia() => continue,
                    _ if owner == Kind::FretHeader => Scope::Attribute,
                    Kind::String | Kind::Raw | Kind::FmtOpen | Kind::FmtClose | Kind::FmtText => {
                        Scope::String
                    }
                    Kind::Color => Scope::ColorLit,
                    Kind::NumCandidate | Kind::FmtPrecision => Scope::Number,
                    Kind::At => Scope::Attribute,
                    Kind::Dollar => Scope::TokenQuery,
                    Kind::Amp if owner == Kind::Ref => Scope::Handle,
                    Kind::Ident => match owner {
                        Kind::Name => match parent {
                            Some(Kind::Node | Kind::WrapsClause | Kind::Component) => {
                                if BUILTIN_TAGS.contains(&text) {
                                    Scope::TagBuiltin
                                } else {
                                    Scope::Tag
                                }
                            }
                            Some(
                                Kind::FnDecl
                                | Kind::Action
                                | Kind::Event
                                | Kind::EmitOp
                                | Kind::CallExpr,
                            ) => Scope::Function,
                            Some(Kind::EnumCase | Kind::ConstDecl) => Scope::Constant,
                            Some(Kind::TypeExpr | Kind::TypeArgs | Kind::TypeParams) => {
                                if BUILTIN_TYPES.contains(&text) {
                                    Scope::TypeBuiltin
                                } else {
                                    Scope::Type
                                }
                            }
                            Some(
                                Kind::TypeAlias
                                | Kind::Struct
                                | Kind::Enum
                                | Kind::Skin
                                | Kind::Theme
                                | Kind::Tokens,
                            ) => Scope::Type,
                            _ if text.bytes().next().is_some_and(|b| b.is_ascii_uppercase()) => {
                                Scope::Type
                            }
                            _ => continue,
                        },
                        Kind::Ref => Scope::Handle,
                        Kind::TokenPath => Scope::TokenQuery,
                        Kind::SurfaceKey => match parent {
                            Some(
                                Kind::Directive | Kind::DirectiveAttachment | Kind::DeclSuffix,
                            ) => Scope::Attribute,
                            Some(Kind::TokenPath) => Scope::TokenQuery,
                            Some(Kind::Policy) => Scope::Constant,
                            _ => Scope::Property,
                        },
                        Kind::TokenKey
                        | Kind::TrackField
                        | Kind::PostfixField
                        | Kind::PlaceField => Scope::Property,
                        Kind::EventKey => Scope::Function,
                        Kind::VariantName | Kind::DotEnum | Kind::DotCase | Kind::Policy => {
                            Scope::Constant
                        }
                        _ if matches!(text, "true" | "false" | "null") => Scope::Constant,
                        _ if KEYWORDS.contains(&text) => Scope::Keyword,
                        _ => continue,
                    },
                    Kind::LParen
                    | Kind::RParen
                    | Kind::LBracket
                    | Kind::RBracket
                    | Kind::LBrace
                    | Kind::RBrace
                    | Kind::Comma
                    | Kind::Colon
                    | Kind::Dot
                    | Kind::ColonColon => Scope::Punctuation,
                    Kind::Bind
                    | Kind::BindForward
                    | Kind::Arrow
                    | Kind::ThinArrow
                    | Kind::Eq
                    | Kind::Question
                    | Kind::Coalesce
                    | Kind::Or
                    | Kind::And
                    | Kind::Bang
                    | Kind::EqEq
                    | Kind::NotEq
                    | Kind::Plus
                    | Kind::Minus
                    | Kind::Star
                    | Kind::Slash => Scope::Operator,
                    _ => continue,
                };
                out.push((range.start as usize, range.end as usize, scope));
            }
        }
    }
}

/// Loads the raw `@fret(1)` source text for a story relative path under `registries/stories/src/`.
pub(super) fn load_story_source(rel_path: &str) -> Option<String> {
    let path = package::registries_dir().join("stories/src").join(rel_path);
    fs::read_to_string(path).ok()
}

fn gutter_divider_color(theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark => [56, 56, 62],
        GalleryTheme::Zinc => [48, 54, 61],
        GalleryTheme::Blue => [39, 56, 84],
        GalleryTheme::Rose => [61, 38, 50],
        GalleryTheme::Amber => [61, 49, 33],
        GalleryTheme::Light => [218, 218, 224],
        GalleryTheme::Pine => [198, 210, 202],
        GalleryTheme::HighContrast => [255, 255, 255],
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

pub(super) fn code_base_ink(theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark => [244, 244, 245],
        GalleryTheme::Zinc => [240, 246, 252],
        GalleryTheme::Blue => [248, 250, 252],
        GalleryTheme::Rose => [253, 242, 246],
        GalleryTheme::Amber => [254, 252, 232],
        GalleryTheme::Light => [24, 24, 27],
        GalleryTheme::Pine => [22, 34, 28],
        GalleryTheme::HighContrast => [255, 255, 255],
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

#[cfg(test)]
pub(super) fn all_scope_colors(theme: GalleryTheme) -> Vec<(&'static str, Color)> {
    [
        ("Gutter", Scope::Gutter),
        ("Comment", Scope::Comment),
        ("Keyword", Scope::Keyword),
        ("Attribute", Scope::Attribute),
        ("TagBuiltin", Scope::TagBuiltin),
        ("Tag", Scope::Tag),
        ("TypeBuiltin", Scope::TypeBuiltin),
        ("Type", Scope::Type),
        ("Constant", Scope::Constant),
        ("Function", Scope::Function),
        ("Property", Scope::Property),
        ("Handle", Scope::Handle),
        ("TokenQuery", Scope::TokenQuery),
        ("String", Scope::String),
        ("Number", Scope::Number),
        ("ColorLit", Scope::ColorLit),
        ("Operator", Scope::Operator),
        ("Punctuation", Scope::Punctuation),
    ]
    .into_iter()
    .map(|(name, scope)| (name, scope_color(scope, theme)))
    .collect()
}

/// Populates `container` (`story_code_lines`) with one two-column flex row per logical line:
/// a fixed-width right-aligned tabular line-number gutter with an unbroken trailing divider
/// stretched to the full wrapped row height, paired with a wrapping CST-highlighted `RichText`
/// code cell so soft-wrapped continuations never cross the gutter divider.
pub(super) fn sync_story_code_lines(
    tree: &mut UiTree,
    container: NodeId,
    source: &str,
    theme: GalleryTheme,
) {
    // Cap displayed length for very large stories to keep shaping instantaneous on 1 MiB stacks.
    const MAX_LINES: usize = 160;
    let _ = tree.remove_children(container);

    let lines: Vec<&str> = source.lines().collect();
    let truncated = lines.len() > MAX_LINES;
    let shown = if truncated {
        &lines[..MAX_LINES]
    } else {
        &lines[..]
    };
    let slice_source = shown.join("\n");
    let parsed = fret_syntax::parse_with_limits(
        &slice_source,
        ParseLimits {
            max_bytes: 256 * 1024,
            max_depth: 64,
            max_errors: 32,
        },
    );
    let mut raw_tokens = Vec::new();
    collect_scopes(&parsed.root(), &mut raw_tokens);

    let mut line_starts = Vec::with_capacity(shown.len());
    let mut cursor = 0usize;
    for line in shown {
        line_starts.push(cursor);
        cursor += line.len() + 1;
    }

    let max_digits = lines.len().max(1).to_string().len();
    let gutter_w = (26.0 + max_digits as f32 * 9.0).max(48.0);
    let gutter_color = scope_color(Scope::Gutter, theme);
    let divider_color = gutter_divider_color(theme);
    let code_ink = code_base_ink(theme);

    let mut row_style = NodeStyle::default();
    row_style.display = Display::Flex;
    row_style.flex_direction = FlexDirection::Row;
    row_style.align_items = AlignItems::STRETCH;
    row_style.width = Length::Percent(100.0);
    row_style.direction = LayoutDirection::Ltr;

    let mut gutter_style = NodeStyle::default();
    gutter_style.width = Length::Px(gutter_w);
    gutter_style.min_width = Length::Px(gutter_w);
    gutter_style.flex_shrink = 0.0;
    gutter_style.padding = EdgeInsets {
        start: Length::Px(8.0),
        end: Length::Px(10.0),
        top: Length::Px(0.0),
        bottom: Length::Px(0.0),
        left: None,
        right: None,
    };
    gutter_style.text_color = gutter_color;
    gutter_style.direction = LayoutDirection::Ltr;

    let mut divider_style = NodeStyle::default();
    divider_style.width = Length::Px(1.0);
    divider_style.min_width = Length::Px(1.0);
    divider_style.flex_shrink = 0.0;
    divider_style.background = divider_color;

    let gutter_text_style = TextStyle::default().with(|ts| {
        ts.font_family = "JetBrains Mono, ui-monospace, monospace".into();
        ts.font_size = Length::Rem(0.8125);
        ts.line_height = LineHeight::FontSizeRelative(1.55);
        ts.alignment = Alignment::End;
        ts.tabular_nums = true;
        ts.wrap = false;
        ts.direction = TextDirection::Ltr;
    });

    let mut code_style = NodeStyle::default();
    code_style.flex_grow = 1.0;
    code_style.flex_shrink = 1.0;
    code_style.flex_basis = Length::Px(0.0);
    code_style.min_width = Length::Px(0.0);
    code_style.padding = EdgeInsets {
        start: Length::Px(12.0),
        end: Length::Px(14.0),
        top: Length::Px(0.0),
        bottom: Length::Px(0.0),
        left: None,
        right: None,
    };
    code_style.text_color = code_ink;
    code_style.direction = LayoutDirection::Ltr;

    let code_text_style = TextStyle::default().with(|ts| {
        ts.font_family = "JetBrains Mono, ui-monospace, monospace".into();
        ts.font_size = Length::Rem(0.8125);
        ts.line_height = LineHeight::FontSizeRelative(1.55);
        ts.alignment = Alignment::Start;
        ts.wrap = true;
        ts.overflow_wrap = OverflowWrap::Anywhere;
        ts.white_space = WhiteSpace::PreWrap;
        ts.direction = TextDirection::Ltr;
    });

    let mut tok_idx = 0usize;
    for (line_no, line) in shown.iter().enumerate() {
        let Ok(row) = tree.spawn_child(container, NodeKind::Box, row_style.clone()) else {
            continue;
        };
        if let Ok(mut row_mut) = tree.node_mut(row) {
            let _ = row_mut.set_key("code_line_row");
        }
        if let Ok(gutter) = tree.spawn_child(
            row,
            NodeKind::Text(format!("{}", line_no + 1).into()),
            gutter_style.clone(),
        ) {
            if let Ok(mut gutter_mut) = tree.node_mut(gutter) {
                let _ = gutter_mut.set_key("code_gutter_cell");
                let _ = gutter_mut.set_text_style(Some(gutter_text_style.clone()));
            }
            tree.set_text_selectable(gutter, false);
        }
        if let Ok(divider) = tree.spawn_child(row, NodeKind::Box, divider_style.clone())
            && let Ok(mut divider_mut) = tree.node_mut(divider)
        {
            let _ = divider_mut.set_key("code_gutter_divider");
        }

        let orig_start = line_starts[line_no];
        let orig_end = orig_start + line.len();
        while tok_idx < raw_tokens.len() && raw_tokens[tok_idx].1 <= orig_start {
            tok_idx += 1;
        }
        let mut spans = Vec::new();
        let mut scan = tok_idx;
        while scan < raw_tokens.len() && raw_tokens[scan].0 < orig_end {
            let (ts, te, scope) = raw_tokens[scan];
            let cs = ts.max(orig_start) - orig_start;
            let ce = te.min(orig_end) - orig_start;
            if ce > cs {
                let bold = matches!(scope, Scope::Keyword | Scope::Attribute);
                spans.push(TextSpan {
                    range: cs..ce,
                    color: Some(scope_color(scope, theme)),
                    weight: bold.then_some(FontWeight::SEMI_BOLD),
                    ..Default::default()
                });
            }
            if te <= orig_end {
                tok_idx = scan + 1;
            }
            scan += 1;
        }
        let line_text = if line.is_empty() { "\u{200B}" } else { line };
        let rich = Arc::new(RichText {
            text: line_text.into(),
            spans,
            inline_boxes: Vec::new(),
        });
        if let Ok(code_cell) = tree.spawn_child(row, NodeKind::RichText(rich), code_style.clone()) {
            if let Ok(mut code_mut) = tree.node_mut(code_cell) {
                let _ = code_mut.set_key("code_text_cell");
                let _ = code_mut.set_text_style(Some(code_text_style.clone()));
            }
            tree.set_text_selectable(code_cell, true);
        }
    }

    if truncated && let Ok(row) = tree.spawn_child(container, NodeKind::Box, row_style) {
        if let Ok(mut row_mut) = tree.node_mut(row) {
            let _ = row_mut.set_key("code_line_row");
        }
        if let Ok(gutter) = tree.spawn_child(row, NodeKind::Text("…".into()), gutter_style) {
            if let Ok(mut gutter_mut) = tree.node_mut(gutter) {
                let _ = gutter_mut.set_key("code_gutter_cell");
                let _ = gutter_mut.set_text_style(Some(gutter_text_style));
            }
            tree.set_text_selectable(gutter, false);
        }
        if let Ok(divider) = tree.spawn_child(row, NodeKind::Box, divider_style)
            && let Ok(mut divider_mut) = tree.node_mut(divider)
        {
            let _ = divider_mut.set_key("code_gutter_divider");
        }
        let note = format!(
            "({} more lines — click Copy source for full file)",
            lines.len() - MAX_LINES
        );
        let rich = Arc::new(RichText {
            spans: vec![TextSpan {
                range: 0..note.len(),
                color: Some(gutter_color),
                ..Default::default()
            }],
            text: note.into(),
            inline_boxes: Vec::new(),
        });
        if let Ok(code_cell) = tree.spawn_child(row, NodeKind::RichText(rich), code_style) {
            if let Ok(mut code_mut) = tree.node_mut(code_cell) {
                let _ = code_mut.set_key("code_text_cell");
                let _ = code_mut.set_text_style(Some(code_text_style));
            }
            tree.set_text_selectable(code_cell, false);
        }
    }
}

#[derive(Debug)]
struct TraceOracle;

impl VirtualKeyOracle for TraceOracle {
    fn revision(&self) -> VirtualRevision {
        VirtualRevision {
            generation: 1,
            revision: 1,
        }
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> std::result::Result<Option<fret_data::ValueKey>, VirtualAdapterError> {
        if revision != self.revision() {
            return Err(VirtualAdapterError::StaleRevision);
        }
        Ok((axis == VirtualAxis::Row && index < 10_000)
            .then_some(fret_data::ValueKey::U64(index as u64)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &fret_data::ValueKey,
    ) -> std::result::Result<Option<usize>, VirtualAdapterError> {
        if revision != self.revision() {
            return Err(VirtualAdapterError::StaleRevision);
        }
        match (axis, key) {
            (VirtualAxis::Row, fret_data::ValueKey::U64(index)) if (*index as usize) < 10_000 => {
                Ok(Some(*index as usize))
            }
            _ => Ok(None),
        }
    }
}

fn preset_tags() -> Vec<CustomTagSpec> {
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(
        CustomTagSpec::new("trace_viewport", &[])
            .with_sandbox_tag(fret_data::SandboxTags::BOX)
            .with_authoring_descriptor(|| {
                let mut descriptor = CustomTagSpec::new("unused", &[])
                    .try_descriptor("playground", 1, "playground.virtual")
                    .unwrap();
                descriptor.key = "trace_viewport".into();
                descriptor.adapters.push(AdapterDescriptor {
                    id: "trace_rows".into(),
                    viewport: "root".into(),
                    topology: AdapterTopology::Fixed,
                    capacity: 32,
                    dimensions: 1,
                    row_type: Some("String".into()),
                    cell_type: None,
                    writable_fields: Default::default(),
                    reset: "playground.reset".into(),
                    lease: "playground.lease".into(),
                });
                descriptor
            }),
    );
    tags
}

fn preset_virtual_adapters() -> VirtualAdapters {
    let mut adapters = VirtualAdapters::default();
    let revision = VirtualRevision {
        generation: 1,
        revision: 1,
    };
    let rows = VirtualAxisWindow {
        count: 10_000,
        visible: 0..20,
        sticky: Vec::new(),
        pinned: Vec::new(),
        sizes: VirtualAxisSize::Fixed(26.0),
    };
    let items = (0..22).map(|i| VirtualWindowItem {
        row: i,
        column: None,
        value: UiValue::from(format!("{:05}  ·  Signal recorded", i + 1)),
        fields: Vec::new(),
    });
    let snapshot =
        VirtualWindowSnapshot::new(revision, Arc::new(TraceOracle), rows, None, items).unwrap();
    adapters.insert("trace_rows", snapshot).unwrap();
    adapters
}

/// Renders all 5 redesigned Playground presets in Dark and Light modes on the hardware GPU.
pub(super) fn capture_playground_presets(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    text_cache: &mut TextLayoutCache,
    out_dir: &Path,
) -> Result<()> {
    let presets_dir = package::repository().join("site/demos/playground/presets");
    let tags = preset_tags();
    let screen = UiSurface::Offscreen {
        width: 640.0,
        height: 520.0,
        scale_factor: 2.0,
    };
    let viewport = ViewportMetrics::new([640.0, 520.0]);
    for name in [
        "game-hud",
        "focus-draft",
        "backdrop-blur",
        "dual-skin",
        "virtual-list",
    ] {
        let source = fs::read_to_string(presets_dir.join(format!("{name}.fret")))?;
        for (scheme_name, scheme) in [("dark", ColorScheme::Dark), ("light", ColorScheme::Light)] {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let shield = store.path("demo.shield_max");
            let _ = store.set(shield, UiValue::I64(100));
            let mut controls = BaseRuntime::default();
            let mut env = SurfaceEnvironment::new(viewport, 2.0, 2.0);
            env.color_scheme = Some(scheme);
            let blueprint = fret_data::blueprint::parse_blueprint_with_tags(&source, &tags)
                .map_err(|err| format!("preset `{name}`: {err}"))?;
            let compiled = blueprint.compile(&tags)?;
            let mut mount = compiled.mount(
                &mut tree,
                &mut store,
                "Demo",
                MountOptions {
                    track_changes: true,
                    environment: EnvironmentScope::Initial(env),
                    virtual_adapters: Some(preset_virtual_adapters()),
                    ..Default::default()
                },
            )?;
            controls.attach(&mut tree, &mut store, &mount)?;
            let root = mount.root();
            let mut paint_cache = PaintCache::new();
            let mut draw_list = DrawList::new();
            let input = fret_data::frame::SurfaceFrameInput::new(root, viewport, 2.0, 0.0)
                .for_surface(screen);
            let mut runtime = fret_base::UiSurfaceRuntime::new(
                fret_data::frame::SurfaceFrame {
                    tree: &mut tree,
                    store: &mut store,
                    text: text_cache,
                    paint_cache: &mut paint_cache,
                    draw_list: &mut draw_list,
                },
                &mut controls,
            );
            runtime.set_frame_metrics(input);
            let _ = runtime.publish([&mut mount], |_, _, _, _| {})?;
            let _ = runtime.finish(input, |input, tree, text| {
                input.layout(tree, text);
                None
            })?;
            let path = out_dir.join(format!("preset-{name}-{scheme_name}.png"));
            let (stats, missing) = render_draw_list_png(
                device, queue, renderer, &draw_list, text_cache, screen, &path,
            )?;
            println!(
                "captured {} (draws={}, missing_glyphs={missing})",
                path.display(),
                stats.draw_calls
            );
        }
    }
    Ok(())
}
