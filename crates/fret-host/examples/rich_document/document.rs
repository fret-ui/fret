//! The native and web workbenches and editor benchmark use the same field notebook.
use fret_rich_doc::{BlockKind::*, *};

fn summary() -> Block {
    use MarkKind::*;
    let text = "Field team  \u{fffc}   From draft to verified in 24 hours. Compare the live transect with baseline.csv and review the survey protocol.";
    let spans = [
        ("Field team", Bold),
        ("draft", Strike),
        // Pair explicit ink with matching soft fills so marks stay >= 4.5:1 across all themes.
        ("verified", TextColor(0x0c6b5eff)),
        ("verified", Highlight(0xe6f4f1ff)),
        ("24 hours", TextColor(0x37352fff)),
        ("24 hours", Highlight(0xfbf3dbff)),
        ("live", Italic),
        ("transect", Underline),
        ("baseline.csv", Code),
        ("survey protocol", Link("https://www.noaa.gov/".into())),
    ]
    .map(|(word, mark)| {
        let start = text.find(word).unwrap();
        MarkSpan::new(start..start + word.len(), mark)
    });
    let mut block = Block::default();
    let mut chip = InlineObject::default();
    chip.kind = "team".into();
    chip.payload = b"Coastal surveys".to_vec();
    block.content =
        InlineContent::from_parts(text, vec![(text.find(OBJECT).unwrap(), chip)], spans.into())
            .unwrap();
    block
}
fn callout(tone: &str, message: &str) -> Block {
    Block::new(
        Callout {
            tone: tone.into(),
            icon: String::new(),
        },
        message,
    )
}
pub fn observations(chapter: usize) -> Vec<Block> {
    let sites = [
        "North inlet",
        "Salt flats",
        "Outer reef",
        "Sheltered bay",
        "Sand spit",
    ];
    let site = sites[chapter % sites.len()];
    let (language, code) = if chapter.is_multiple_of(2) {
        (
            "rust",
            "fn coverage(verified: u32, total: u32) -> f64 {\n    100.0 * f64::from(verified) / f64::from(total.max(1))\n}",
        )
    } else {
        (
            "fret",
            "@fret(1)\nexport component Station() {\n    text(\"Tide recorder\", font_weight: 600)\n}",
        )
    };
    vec![
        Block::new(
            Heading {
                level: if chapter == 0 { 1 } else { 2 },
            },
            &if chapter == 0 {
                "Coastal survey notebook".to_owned()
            } else {
                format!("Station {chapter:02}   /   {site}")
            },
        ),
        summary(),
        Block::new(
            Paragraph,
            &format!("תחנת מחקר {chapter:02}   ·   מדידת גובה המים בעומק 120 מטר"),
        ),
        callout(
            "info",
            "Field note    ·    The inlet is accessible for two hours on either side of low tide.",
        ),
        Block::new(
            CustomHostBlock {
                kind: "metric-card".into(),
                payload: vec![chapter as u8],
            },
            "",
        ),
        Block::table(vec![
            vec!["Survey zone", "Samples", "Water clarity"],
            vec![site, "40 / 48", &format!("4.{} m", (chapter + 2) % 10)],
            vec!["Lagoon", "32 / 32", "6.8 m"],
        ]),
        Block::new(
            CodeBlock {
                language: language.into(),
            },
            code,
        ),
        callout(
            "warning",
            "Safety    ·    Retrieve the buoy before the afternoon swell reaches the outer reef.",
        ),
        Block::new(
            Quote,
            "Repeat the same route at dawn to separate tidal drift from seasonal change.",
        ),
        Block::new(Toggle { collapsed: false }, "Departure checklist").with_children(vec![
            Block::new(TaskListItem { checked: true }, "Calibrate the depth sensor"),
            Block::new(TaskListItem { checked: false }, "Upload GPS tracks"),
            Block::new(Toggle { collapsed: true }, "Equipment manifest").with_children(vec![
                Block::new(BulletListItem, "Spare batteries and waterproof sleeves"),
                Block::new(BulletListItem, "Two reference plates"),
            ]),
        ]),
        Block::new(
            BulletListItem,
            "Use the same station identifiers on every visit.",
        ),
        Block::new(
            OrderedListItem { start: 1 },
            "Record the waterline before sampling.",
        ),
        Block::new(
            OrderedListItem { start: 2 },
            "Match each photograph with its location.",
        ),
        Block::new(Divider, ""),
    ]
}

fn count(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| 1 + count(&b.children)).sum()
}

pub fn build_mega_document() -> RichDocument {
    let mut blocks = Vec::with_capacity(10_000);
    for chapter in 0..50 {
        let mut section = observations(chapter);
        let remaining = 200 - count(&section);
        for i in 0..remaining {
            let station = chapter * 20 + i / 10 + 1;
            let depth = 120 + (37 * chapter + i) % 230;
            let line = match i % 10 {
                0 => Block::new(
                    Heading { level: 3 },
                    &format!("Transect {station:03}   /   Morning log"),
                ),
                1 => Block::new(
                    Paragraph,
                    &format!(
                        "Depth at the first marker was {depth} cm. The surface was calm enough to see the eelgrass bed beyond the sandbar."
                    ),
                ),
                2 => Block::new(
                    BulletListItem,
                    "Wind from the southwest, short waves along the channel",
                ),
                3 => Block::new(
                    BulletListItem,
                    "Fine sediment on the landward side of the rocks",
                ),
                4 => Block::new(
                    Quote,
                    "At high water the birds move inland, leaving only their tracks on the bank.",
                ),
                5 => Block::new(
                    Paragraph,
                    &format!(
                        "Sample {chapter:02}-{i:03} was collected in the lee of the breakwater. Compare salinity with the previous reading before archiving."
                    ),
                ),
                6 => Block::new(
                    TaskListItem {
                        checked: station.is_multiple_of(3),
                    },
                    "Check timestamps against the tide gauge",
                ),
                7 => Block::new(
                    TaskListItem {
                        checked: station.is_multiple_of(2),
                    },
                    "Attach the annotated shoreline map",
                ),
                8 => Block::new(
                    Paragraph,
                    "Next visit   ·   Repeat the transect at dusk with the same observer.",
                ),
                _ => Block::new(Divider, ""),
            };
            section.push(line);
        }
        blocks.extend(section);
    }
    RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        blocks,
    )
    .unwrap()
}

/// Collect stable jump targets for the current revision, including all sources in structural order.
pub fn outline(doc: &DocState) -> (Vec<RichBlockId>, Vec<RichBlockId>) {
    let mut sections = Vec::new();
    let mut sources = Vec::new();
    for i in 0..doc.total_blocks() {
        let id = doc.block_at_rank(i).unwrap();
        match doc.block_by_id(id).unwrap().kind() {
            Heading { level: 1 | 2 } => sections.push(id),
            CodeBlock { .. } => sources.push(id),
            _ => (),
        }
    }
    (sections, sources)
}

pub const BULLETIN: &str = "## Evening bulletin\n\nRead the [station report][report].\n\n- Tide falling\n- Moorings checked\n\n| Site | Samples |\n| --- | --- |\n| Reef | 18 |\n| Inlet | 24 |\n\n```rust\nfn sample_count(samples: &[u32]) -> u32 {\n    samples.iter().copied().sum()\n}\n```\n\n[report]: https://www.noaa.gov/\n";

/// Compare only the appended region with an independent one-shot parse.
pub fn converged(doc: &DocState, start: usize) -> bool {
    let root = ParentId::Root;
    let expected = import_markdown(BULLETIN, Default::default()).unwrap();
    let ids: Vec<_> = (start..doc.child_count(root).unwrap())
        .map(|i| doc.child(root, i).unwrap())
        .collect();
    ids.len() == expected.len()
        && StreamRegion::reconcile_steps(doc, root, start, &ids, &expected).is_empty()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn register_fonts(text: &mut fret_core::text::TextLayoutCache) {
    use fret_core::text::{Blob, GenericFamily};
    use std::sync::Arc;
    let fonts = text.font_collection_mut();
    for (family, bytes) in [
        (
            GenericFamily::SansSerif,
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        ),
        (
            GenericFamily::Monospace,
            include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
                .as_slice(),
        ),
    ] {
        let faces = fonts.register_fonts(Blob::new(Arc::new(bytes)), None);
        fonts.set_generic_families(family, faces.into_iter().map(|(id, _)| id));
    }
    text.register_font_bytes(include_bytes!("../../../../examples/NotoSansHebrew.ttf"));
}
