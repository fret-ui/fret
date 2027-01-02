use super::*;

fn authored_value(prop: BuiltinProp) -> String {
    use BuiltinProp::*;

    if let Some((_, cases)) = BUILTIN_PROPERTY_KEYWORDS
        .iter()
        .find(|(name, _)| *name == prop.as_str())
    {
        let case = match prop {
            Align | AlignX | AlignY | Distribute | SelfAlign | SelfAlignX | SelfAlignY
            | SelfCrossAlign | Anchor => "center",
            A11y => "decorative",
            A11yRole | Role => "button",
            A11yLive | AriaLive => "polite",
            Display => "contents",
            _ => cases[0],
        };
        return format!(".{case}");
    }

    match prop {
        W | H | Size | OffsetX | OffsetY | Pad | PadX | PadY | PadStart | PadEnd
        | PadTop | PadBottom | Margin | MarginX | MarginY | MarginStart | MarginEnd | MarginTop
        | MarginBottom | InsetStart | InsetEnd | InsetTop | InsetBottom | Gap | GapX | GapY
        | RowGap | ColumnGap | BorderWidth | BorderXWidth | BorderYWidth | BorderStartWidth
        | BorderEndWidth | BorderLeftWidth | BorderRightWidth | BorderTopWidth
        | BorderBottomWidth | Radius | RadiusTopStart | RadiusTopEnd | RadiusBottomStart
        | RadiusBottomEnd | BackdropBlur | FilterBlur | X | Y | FontSize | LetterSpacing
        | TextDecorationThickness | TextUnderlineOffset | HitSlop | Len | StrokeWidth
        | FitTolerance => "8px",
        Perspective => "600px",
        Bg | Tint | BorderColor | BorderStartColor | BorderEndColor | BorderLeftColor
        | BorderRightColor | BorderTopColor | BorderBottomColor | Color | FallbackColor | Fill
        | CaretColor | SelectionColor | PlaceholderColor | TextDecorationColor => "#369",
        AspectRatio | HudScale | Scale | ScaleX | ScaleY => "1.25",
        Opacity | BackdropSaturation | OriginX | OriginY | VisibleRatio | RadialFill
        | CornerSmoothing => "0.75",
        BorderGradient | TextGradient => "linear_gradient(35deg, [(#369, 0%), (#fed, 100%)])",
        AriaValuemin => "1",
        AriaValuemax => "10",
        GridCol | GridRow | ColSpan | RowSpan | ZIndex | AriaValuenow | TabIndex | HeadingLevel
        | MaxLines | VisibleChars | DragHandle | DragKind | MinLines | Min | Max
        | StretchShrink => "2",
        Id => "7",
        Wrap
        | Dense
        | CrossStretch
        | Visible
        | MirrorRtl
        | A11yInvalid
        | AriaHidden
        | AriaInvalid
        | AriaBusy
        | AriaPressed
        | AriaExpanded
        | AriaRequired
        | Autofocus
        | StopPropagation
        | Disabled
        | ReadOnly
        | Readonly
        | Open
        | Selected
        | Checked
        | Closable
        | Dirty
        | Expanded
        | DismissOnEscape
        | DismissOnBackdrop
        | DismissOnBlur
        | DismissOnWheel
        | SafeCorridor
        | Draggable
        | DropAllowUiDescendant
        | Reverse
        | Selectable
        | OmitCenter
        | RadialClockwise
        | Interactive
        => "true",
        SplitScope => "{ ratio: ratio(0.5), min_split: 8px, max_split: 32px }",
        ScrollBounce => "{ enabled: true, resistance: ratio(0.4), max_overscroll: 48px, response: 12.0, damping: 1.0 }",
        Inset | NineSlice => "{ top: 2px, end: 3px, bottom: 4px, start: 5px }",
        Border | BorderStart | BorderEnd | BorderTop | BorderBottom | Outline | TextOutline => {
            "{ width: 2px, color: #369 }"
        }
        BgImage => r#"{ src: asset("assets/photo.png") }"#,
        DropShadow => "{ x: 2px, blur: 3px, color: #369 }",
        TextShadow => "{ x: 2px, y: 3px, color: #369 }",
        BoxShadow => "{ color: #000, offset_y: 2px, blur: 1px }",
        ClipPath => "[(0px, 0px), (8px, 0px), (0px, 8px)]",
        ColorMatrix | Filter => r#""saturate(0.5)""#,
        Transform => "{ x: 8px }",
        Rotate | SkewX | SkewY | RotateX | RotateY | RadialStartAngle => "35deg",
        Pivot => "(0.25, 0.75)",
        FontFamily => r#""Inter""#,
        FontWeight => "600",
        LineHeight => "1.5x",
        Lang => r#""en""#,
        TextStyle => "{ font_size: 16px }",
        TextEffect => r#""wave(0.8, 0.5, 5)""#,
        A11yLabel | A11yDescription | Description | AriaLabel | AriaValuetext
        | AriaRoledescription | Key | ItemKey | TestId | Label | Placeholder | InspectorRow
        | EnsureVisibleKey | Text | Value | Content => r#""Sample""#,
        A11yKeyshortcuts | AriaKeyshortcuts => r#""Enter""#,
        LabelledBy | DescribedBy | AriaLabelledBy | AriaDescribedBy | AriaLabelledby
        | AriaDescribedby | AriaErrormessage | ForwardFocus | ClearText | DragPreview => "&target",
        DropKinds => "[2]",
        Cols | Rows => "[12px, 24px]",
        RichText | Rich => r#"rich([span("sample", color: #369)])"#,
        Src | Image | Texture | FallbackTexture => r#"asset("assets/photo.png")"#,
        Icon => r#"asset("assets/sample.svg")"#,
        Path => r#""M0 0 L8 0 L8 8 Z""#,
        ViewBox => "(0.0, 0.0, 8.0, 8.0)",
        Uv => "(0.25, 0.25, 0.75, 0.75)",
        InsetScale => "1.25",
        Skin => "Probe",
        Display | BgClip | BorderStyle | Direction | Overflow | OverflowX | OverflowY
        | Overscroll | Dir | Axis | Align | AlignX | AlignY | Distribute | SelfAlign
        | SelfAlignX | SelfAlignY | SelfCrossAlign | Anchor | BlendMode | Isolation | Mask
        | TextAlign | FontStyle | FontNumeric | OverflowWrap | TypographyBoundary
        | TextDecoration | TextDecorationStyle | TextRenderMode | TextBoxTrim | WritingMode
        | TextOrientation
        | VisibleCharsMode | Hit | FocusMode | Focusable | Fit | PixelSnap | Sampling
        | NineSliceX | NineSliceY | A11y | Role | A11yRole | A11yLive | AriaLive
        | AriaOrientation | AriaSort | AriaCurrent | Cursor | DragEffect | DropZones
        | TouchAction | Layer | SafeArea | FillRule | StrokeLinecap | StrokeLinejoin | Truncate => {
            unreachable!("missing compiler keywords for {prop:?}")
        }
    }
    .into()
}

#[test]
fn every_builtin_property_reaches_the_verified_cascade() {
    let mut source = String::from("@fret(1)\nskin Probe { opacity: 0.375 }\n");
    for (index, name) in BuiltinProp::STYLE_EXTRA_NAMES.iter().enumerate() {
        writeln!(source, "skin Style{index} {{ {name}: #369 }}").unwrap();
    }
    source.push_str("export component Main() { col { text_input &target\n");
    for &prop in BuiltinProp::ALL {
        use BuiltinProp::*;
        let name = prop.as_str();
        let tag = match prop {
            Placeholder | Value | Readonly | ReadOnly | CaretColor | SelectionColor
            | PlaceholderColor => "text_input",
            Text | Content => "text",
            Min | Max => "meter",
            _ => ELEMENT_PROPERTIES
                .iter()
                .find_map(|(tag, props)| props.contains(&name).then_some(*tag))
                .unwrap_or("frame"),
        };
        let value = authored_value(prop);
        let declaration = if let Some(index) = BuiltinProp::STYLE_EXTRA_NAMES
            .iter()
            .position(|property| *property == name)
        {
            format!("skin: Style{index}")
        } else {
            format!("{name}: {value}")
        };
        let defaults = match tag {
            "image" if !matches!(prop, Src | Image | Texture) => r#"asset("assets/photo.png"), "#,
            "icon" if !matches!(prop, Path | Icon) => r#"path: "M0 0 L8 0 L8 8 Z", "#,
            "sprite" | "nine_slice" if !matches!(prop, Src | Texture) => {
                r#"texture: asset("assets/photo.png"), "#
            }
            _ => "",
        };
        writeln!(source, "{tag} &test_{name}({defaults}{declaration})").unwrap();
    }
    source.push_str("} }\n");
    let mut fs = package(
        &source,
        "[assets]\ninclude = ['assets/*']\n[fonts.families]\nInter = { files = ['Inter.ttf'] }\n",
    );
    fs.insert_bytes(IMAGE, image_header());
    fs.insert_bytes("Inter.ttf", FONT.to_vec());
    fs.insert_text("assets/sample.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path d="M0 0 L8 0 L8 8 Z"/></svg>"#);
    let compiled = compile(&fs);
    let errors: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|issue| issue.severity == Severity::Error)
        .map(|issue| {
            let line = issue.span.and_then(|(start, _)| {
                let start = start as usize;
                let line_start = source.get(..start)?.rfind('\n').map_or(0, |i| i + 1);
                source.get(line_start..)?.lines().next()
            });
            (line, issue)
        })
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let bundle = load(compiled);
    let mut scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default().with(|options| options.capture_properties = true),
    );
    scene.flush();
    let mut missing = Vec::new();
    for &prop in BuiltinProp::ALL {
        let name = prop.as_str();
        let node = scene.node(&format!("test_{name}"));
        match prop {
            BuiltinProp::Skin => assert_eq!(scene.tree.style(node).unwrap().opacity, 0.375),
            // The compiler lowers the transform record to individual declarations.
            BuiltinProp::Transform => assert_eq!(
                scene.mount.active_property(&scene.store, node, "x"),
                Some(&UiValue::Length(Length::Px(8.0)))
            ),
            _ if !scene.mount.has_active_property(node, name) => missing.push(name),
            _ => {}
        }
    }
    assert!(
        missing.is_empty(),
        "omitted from the active cascade: {missing:?}"
    );
}

#[test]
fn conditional_builtin_properties_publish_and_revoke_their_effects() {
    use fret_core::{
        behaviors::{LayerKind, MotionProperty},
        semantics::SemanticsFlags,
    };

    let (bundle, textures) = image_app(
        r##"@fret(1)
extern readonly enabled: Bool
export component Main() {
    stack &host(size: 160px) @portal_host(space: .local, clip: .panel, modal: .local) {
        col(w: 100px) {
            row(gap: 0px) {
                frame &card(w: 24px, h: 16px, bg: #124) {
                    when enabled {
                        w: 48px
                        bg: #369
                        opacity: 0.5
                        transform: { x: 6px }
                        role: .button
                        a11y_label: "Active card"
                        aria_busy: true
                    }
                }
                frame &after(size: 8px)
            }
            image &photo(asset("assets/photo.png"), size: 32px) {
                when enabled { sampling: .nearest; tint: #fed }
            }
            text_input &editor(value: "draft", w: 96px, h: 24px) {
                when enabled { read_only: true; placeholder: "Locked" }
            }
        }
        frame &overlay(size: 16px, layer: .popover, open: enabled, dismiss_on_escape: false)
            @portal(to: &host)
    }
}
"##,
    );
    let mut store = DataStore::new();
    let enabled = store.path("enabled");
    assert!(store.set(enabled, true.into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default()
            .with_extern_paths(&[enabled])
            .with_textures(&textures),
    );
    let [card, after, photo, editor, overlay] =
        ["card", "after", "photo", "editor", "overlay"].map(|name| scene.node(name));
    let mut first_opening = None;
    for active in [true, false, true] {
        let _ = scene.store.set(enabled, active.into());
        scene.flush();
        scene.layout(160.0, 160.0);
        assert_eq!(scene.node("card"), card);
        let card_bounds = scene.tree.bounds(card).unwrap();
        let width = if active { 48.0 } else { 24.0 };
        assert_eq!(card_bounds.width, width);
        assert_eq!(scene.tree.bounds(after).unwrap().x - card_bounds.x, width);
        assert_eq!(
            scene.style("card").background,
            color(if active { "#369" } else { "#124" })
        );
        assert_eq!(scene.style("card").opacity, if active { 0.5 } else { 1.0 });
        assert_eq!(
            scene
                .tree
                .motion_sample(card, MotionProperty::TranslateX)
                .unwrap()[0],
            if active { 6.0 } else { 0.0 }
        );

        let semantics = scene.tree.semantic_node(card).unwrap_or_default();
        assert_eq!(semantics.label.as_deref(), active.then_some("Active card"));
        assert_eq!(semantics.role == SemanticsRole::Button, active);
        assert_eq!(
            semantics.properties.as_ref().and_then(|props| props.busy),
            active.then_some(true)
        );

        assert!(matches!(
            scene.tree.kind(photo),
            Some(NodeKind::Sprite {
                texture: TextureId(7),
                ..
            })
        ));
        assert_eq!(
            scene.style("photo").texture_sampling,
            if active {
                TextureSampling::Nearest
            } else {
                NodeStyle::default().texture_sampling
            }
        );
        assert!(
            scene
                .draw()
                .commands()
                .iter()
                .any(|command| matches!(command,
                    DrawCmd::Sprite { texture: TextureId(7), tint, .. }
                        if *tint == if active { color("#fed") } else { Color::WHITE }
                ))
        );

        assert_eq!(
            scene
                .tree
                .semantic_flags(editor)
                .contains(SemanticsFlags::READ_ONLY),
            active
        );
        assert_eq!(
            scene
                .tree
                .semantic_node(editor)
                .unwrap()
                .placeholder
                .as_deref(),
            active.then_some("Locked")
        );
        scene.tree.set_text_editing(editor, true);
        assert_eq!(scene.tree.is_text_editing(editor), !active);
        scene.tree.set_text_editing(editor, false);

        if active {
            let opening = scene.tree.opening_id(overlay).unwrap();
            assert_ne!(first_opening.replace(opening), Some(opening));
            let layer = scene
                .tree
                .surface_layers(scene.mount.root())
                .find(|layer| layer.root == overlay)
                .unwrap();
            assert_eq!(layer.kind, LayerKind::Popover);
            assert!(!layer.dismiss_on_escape);
        } else {
            assert_eq!(scene.tree.opening_id(overlay), None);
        }
    }
}
