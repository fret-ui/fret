use std::sync::Arc;

use fret_core::UiValue;
use fret_table::{ColumnDef, ColumnGroup, ColumnGroupChild, ColumnPin, Row};

#[derive(Debug, Clone, Copy)]
pub(super) struct ColumnSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub width: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub numeric: bool,
    pub default_pin: ColumnPin,
}

pub(super) const COLUMNS: [ColumnSpec; 9] = [
    ColumnSpec {
        key: "asset",
        label: "Asset",
        width: 256.0,
        min_width: 150.0,
        max_width: 440.0,
        numeric: false,
        default_pin: ColumnPin::Left,
    },
    ColumnSpec {
        key: "category",
        label: "Category",
        width: 132.0,
        min_width: 84.0,
        max_width: 220.0,
        numeric: false,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "owner",
        label: "Owner",
        width: 120.0,
        min_width: 80.0,
        max_width: 200.0,
        numeric: false,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "size_kb",
        label: "Size (KB)",
        width: 120.0,
        min_width: 80.0,
        max_width: 190.0,
        numeric: true,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "triangles",
        label: "Triangles",
        width: 128.0,
        min_width: 84.0,
        max_width: 200.0,
        numeric: true,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "draw_calls",
        label: "Draws",
        width: 100.0,
        min_width: 72.0,
        max_width: 160.0,
        numeric: true,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "lod",
        label: "LOD",
        width: 96.0,
        min_width: 68.0,
        max_width: 150.0,
        numeric: false,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "shader",
        label: "Shader / Pipeline",
        width: 168.0,
        min_width: 110.0,
        max_width: 260.0,
        numeric: false,
        default_pin: ColumnPin::None,
    },
    ColumnSpec {
        key: "status",
        label: "Status",
        width: 118.0,
        min_width: 88.0,
        max_width: 180.0,
        numeric: false,
        default_pin: ColumnPin::Right,
    },
];

pub(super) const STATUS_VALUES: [&str; 4] = ["Ready", "Review", "Draft", "Blocked"];

pub(super) fn column_defs(pin_left: bool, pin_right: bool) -> Vec<ColumnDef> {
    COLUMNS
        .iter()
        .map(|spec| {
            let mut def = ColumnDef::new(spec.key, spec.width);
            def.min_size = spec.min_width;
            def.max_size = spec.max_width;
            def.pin = match spec.default_pin {
                ColumnPin::Left if pin_left => ColumnPin::Left,
                ColumnPin::Right if pin_right => ColumnPin::Right,
                _ => ColumnPin::None,
            };
            def
        })
        .collect()
}

pub(super) fn column_groups() -> Vec<ColumnGroup> {
    vec![
        ColumnGroup {
            key: "metadata".into(),
            label: "Metadata".into(),
            children: vec![
                ColumnGroupChild::Leaf("category".into()),
                ColumnGroupChild::Leaf("owner".into()),
            ],
        },
        ColumnGroup {
            key: "geometry_memory".into(),
            label: "Geometry & Memory".into(),
            children: vec![
                ColumnGroupChild::Leaf("size_kb".into()),
                ColumnGroupChild::Leaf("triangles".into()),
                ColumnGroupChild::Leaf("draw_calls".into()),
            ],
        },
        ColumnGroup {
            key: "pipeline".into(),
            label: "Pipeline".into(),
            children: vec![
                ColumnGroupChild::Leaf("lod".into()),
                ColumnGroupChild::Leaf("shader".into()),
            ],
        },
    ]
}

fn text(value: &str) -> UiValue {
    UiValue::Str(Arc::from(value))
}

struct AssetRow<'a> {
    key: &'a str,
    parent: Option<&'a str>,
    asset: &'a str,
    category: &'a str,
    owner: &'a str,
    size_kb: i64,
    triangles: i64,
    draw_calls: i64,
    lod: &'a str,
    status: &'a str,
}

fn default_shader(category: &str, lod: &str) -> &'static str {
    if lod == "PACK" {
        return "Asset Bundle";
    }
    match category {
        "Environment" => "PBR Triplanar",
        "Character" => "PBR Skin + Cloth",
        "VFX" => "Additive Ribbon",
        "Audio" => "Spatial DSP",
        "UI" => "SDF Atlas",
        _ => "PBR Standard",
    }
}

fn make_row(spec: AssetRow<'_>) -> Row {
    let mut row = Row::new(spec.key);
    row.parent = spec.parent.map(Into::into);
    row.cells.insert("asset".into(), text(spec.asset));
    row.cells.insert("category".into(), text(spec.category));
    row.cells.insert("owner".into(), text(spec.owner));
    row.cells
        .insert("size_kb".into(), UiValue::I64(spec.size_kb));
    row.cells
        .insert("triangles".into(), UiValue::I64(spec.triangles));
    row.cells
        .insert("draw_calls".into(), UiValue::I64(spec.draw_calls));
    row.cells.insert("lod".into(), text(spec.lod));
    row.cells.insert(
        "shader".into(),
        text(default_shader(spec.category, spec.lod)),
    );
    row.cells.insert("status".into(), text(spec.status));
    row
}

struct PackTemplate {
    key: &'static str,
    title: &'static str,
    category: &'static str,
    owner: &'static str,
    status: &'static str,
    children: &'static [(
        &'static str,
        &'static str,
        i64,
        i64,
        i64,
        &'static str,
        &'static str,
    )],
}

const TREE_PACKS: &[PackTemplate] = &[
    PackTemplate {
        key: "pack_citadel",
        title: "Citadel Environment Pack",
        category: "Environment",
        owner: "Art",
        status: "Ready",
        children: &[
            (
                "citadel_cliff",
                "Cliff Mesh, LOD0",
                420,
                18_400,
                6,
                "LOD0",
                "Ready",
            ),
            (
                "citadel_arch",
                "Stone Archway",
                295,
                11_200,
                4,
                "LOD0",
                "Ready",
            ),
            (
                "citadel_foliage",
                "Ivy Foliage Atlas",
                180,
                3_600,
                3,
                "LOD1",
                "Review",
            ),
            (
                "citadel_sky",
                "Dusk Sky Dome",
                512,
                1_280,
                1,
                "LOD0",
                "Ready",
            ),
            (
                "citadel_debris",
                "Rubble Scatter",
                96,
                2_900,
                2,
                "LOD2",
                "Draft",
            ),
        ],
    },
    PackTemplate {
        key: "pack_hero",
        title: "Vanguard Hero Rig",
        category: "Character",
        owner: "TechArt",
        status: "Review",
        children: &[
            (
                "hero_armor",
                "Plate Armor, Trim",
                640,
                28_500,
                8,
                "LOD0",
                "Ready",
            ),
            (
                "hero_cape",
                "Cloth Cape Sim",
                215,
                9_400,
                3,
                "LOD0",
                "Draft",
            ),
            (
                "hero_blade",
                "Runic Longsword",
                148,
                5_120,
                2,
                "LOD0",
                "Ready",
            ),
            (
                "hero_hair",
                "Hair Cards Strand",
                310,
                14_200,
                5,
                "LOD1",
                "Blocked",
            ),
            ("hero_rig_skel", "IK Control Rig", 84, 0, 0, "LOD0", "Ready"),
        ],
    },
    PackTemplate {
        key: "pack_sentinel",
        title: "Boss Sentinel Mech",
        category: "Character",
        owner: "Art",
        status: "Ready",
        children: &[
            (
                "sent_chassis",
                "Reactor Chassis",
                790,
                34_800,
                11,
                "LOD0",
                "Ready",
            ),
            (
                "sent_turret",
                "Shoulder Railgun",
                340,
                14_600,
                5,
                "LOD0",
                "Review",
            ),
            (
                "sent_thruster",
                "Plasma Thruster",
                210,
                8_200,
                4,
                "LOD1",
                "Ready",
            ),
            (
                "sent_damage",
                "Fracture Shell, VFX",
                415,
                19_100,
                7,
                "LOD1",
                "Draft",
            ),
        ],
    },
    PackTemplate {
        key: "pack_vfx",
        title: "Combat VFX Bundle",
        category: "VFX",
        owner: "TechArt",
        status: "Ready",
        children: &[
            (
                "vfx_sparks",
                "Spark Flipbook 8x8",
                256,
                400,
                2,
                "LOD0",
                "Ready",
            ),
            (
                "vfx_shockwave",
                "Shockwave Ring",
                128,
                1_600,
                3,
                "LOD0",
                "Ready",
            ),
            (
                "vfx_vol_fog",
                "Volumetric Mist",
                384,
                640,
                4,
                "LOD1",
                "Review",
            ),
            ("vfx_slash", "Blade Arc Ribbon", 92, 920, 1, "LOD0", "Ready"),
        ],
    },
    PackTemplate {
        key: "pack_forest",
        title: "Highland Forest Biome",
        category: "Environment",
        owner: "Art",
        status: "Review",
        children: &[
            (
                "forest_pine",
                "Alpine Pine, Wind",
                460,
                16_800,
                5,
                "LOD0",
                "Ready",
            ),
            (
                "forest_boulder",
                "Mossy Boulder Set",
                310,
                9_800,
                3,
                "LOD1",
                "Ready",
            ),
            (
                "forest_stream",
                "River Spline Shader",
                145,
                4_100,
                2,
                "LOD0",
                "Blocked",
            ),
            (
                "forest_fern",
                "Undergrowth Fern",
                118,
                2_400,
                2,
                "LOD2",
                "Ready",
            ),
            (
                "forest_cabin",
                "Ranger Outpost",
                580,
                22_300,
                9,
                "LOD0",
                "Review",
            ),
        ],
    },
    PackTemplate {
        key: "pack_audio",
        title: "Spatial Audio Banks",
        category: "Audio",
        owner: "Audio",
        status: "Ready",
        children: &[
            (
                "aud_ambience",
                "Citadel Wind Bed",
                920,
                0,
                0,
                "LOD0",
                "Ready",
            ),
            (
                "aud_combat",
                "Steel Impact Foley",
                480,
                0,
                0,
                "LOD0",
                "Ready",
            ),
            (
                "aud_boss_vo",
                "Sentinel Boss VO",
                740,
                0,
                0,
                "LOD0",
                "Review",
            ),
            (
                "aud_ui_click",
                "HUD Feedback Stems",
                120,
                0,
                0,
                "LOD0",
                "Ready",
            ),
        ],
    },
    PackTemplate {
        key: "pack_hud",
        title: "Tactical HUD Atlas",
        category: "UI",
        owner: "Engine",
        status: "Ready",
        children: &[
            ("ui_icons", "Vector Icon Sheet", 164, 0, 1, "LOD0", "Ready"),
            (
                "ui_minimap",
                "Minimap Tile Cache",
                520,
                128,
                2,
                "LOD0",
                "Review",
            ),
            (
                "ui_portraits",
                "Squad Portraits",
                390,
                0,
                1,
                "LOD0",
                "Ready",
            ),
            (
                "ui_fonts",
                "CJK Fallback Subset",
                860,
                0,
                1,
                "LOD0",
                "Draft",
            ),
        ],
    },
    PackTemplate {
        key: "pack_lighting",
        title: "Lighting & GI Probes",
        category: "Environment",
        owner: "Engine",
        status: "Blocked",
        children: &[
            (
                "gi_citadel",
                "Citadel Irradiance",
                690,
                0,
                2,
                "LOD0",
                "Blocked",
            ),
            (
                "gi_forest",
                "Forest Probe Grid",
                540,
                0,
                2,
                "LOD1",
                "Review",
            ),
            ("gi_lut", "Filmic ACES LUT", 64, 0, 1, "LOD0", "Ready"),
            (
                "gi_reflections",
                "Cubemap Bake Array",
                1_024,
                0,
                3,
                "LOD0",
                "Draft",
            ),
        ],
    },
];

pub(super) fn build_tree_rows() -> (Vec<Row>, Vec<String>) {
    let mut rows = Vec::with_capacity(64);
    let mut parent_keys = Vec::with_capacity(TREE_PACKS.len());
    for pack in TREE_PACKS {
        let total_kb: i64 = pack.children.iter().map(|c| c.2).sum();
        let total_tris: i64 = pack.children.iter().map(|c| c.3).sum();
        let total_draws: i64 = pack.children.iter().map(|c| c.4).sum();
        parent_keys.push(pack.key.to_owned());
        rows.push(make_row(AssetRow {
            key: pack.key,
            parent: None,
            asset: pack.title,
            category: pack.category,
            owner: pack.owner,
            size_kb: total_kb,
            triangles: total_tris,
            draw_calls: total_draws,
            lod: "PACK",
            status: pack.status,
        }));
        for &(key, label, kb, tris, draws, lod, status) in pack.children {
            rows.push(make_row(AssetRow {
                key,
                parent: Some(pack.key),
                asset: label,
                category: pack.category,
                owner: pack.owner,
                size_kb: kb,
                triangles: tris,
                draw_calls: draws,
                lod,
                status,
            }));
        }
    }
    (rows, parent_keys)
}

pub(super) fn build_large_flat_rows(count: usize) -> Vec<Row> {
    const CATEGORIES: [&str; 5] = ["Environment", "Character", "VFX", "Audio", "UI"];
    const OWNERS: [&str; 4] = ["Art", "TechArt", "Audio", "Engine"];
    const LODS: [&str; 4] = ["LOD0", "LOD1", "LOD2", "LOD3"];
    const NOUNS: [&str; 8] = [
        "Terrain Tile",
        "Character Mesh",
        "Particle Sheet",
        "Sound Cue",
        "Material Graph",
        "Light Probe",
        "Prop Variant",
        "Shader Perm",
    ];
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let cat = CATEGORIES[i % CATEGORIES.len()];
        let owner = OWNERS[(i / 3) % OWNERS.len()];
        let lod = LODS[(i / 5) % LODS.len()];
        let status = match i % 10 {
            0..=5 => "Ready",
            6..=7 => "Review",
            8 => "Draft",
            _ => "Blocked",
        };
        let noun = NOUNS[(i / 7) % NOUNS.len()];
        let size_kb = 32 + ((i * 73 + 19) % 1_450) as i64;
        let triangles = if cat == "Audio" || cat == "UI" {
            0
        } else {
            ((i * 389 + 120) % 42_000) as i64
        };
        let draws = if cat == "Audio" {
            0
        } else {
            1 + ((i * 11) % 14) as i64
        };
        let key = format!("asset_{i:05}");
        let label = format!("{noun} #{i:05}");
        rows.push(make_row(AssetRow {
            key: &key,
            parent: None,
            asset: &label,
            category: cat,
            owner,
            size_kb,
            triangles,
            draw_calls: draws,
            lod,
            status,
        }));
    }
    rows
}

pub(super) fn format_int(value: i64) -> String {
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(negative));
    if negative {
        out.push('-');
    }
    for (idx, &byte) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(char::from(byte));
    }
    out
}
