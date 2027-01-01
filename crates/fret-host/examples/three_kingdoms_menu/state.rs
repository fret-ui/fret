//! Deterministic state machine, spring choreography, and Three Kingdoms party roster
//! for the P5R-style `three_kingdoms_menu` showcase.

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../support/ux_smoke.rs"]
mod ux_smoke;

use std::{sync::Arc, time::Duration};

use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::{
    InputEvent, InputResponse, KeyCode, NavDirection, NodeId, PathId, SeatId, UiAction, UiTree,
    WakeDemand,
    input::DispatchOptions,
    layout::{Length, ViewportMetrics},
    paint::PaintCache,
    text::{Blob, TextLayoutCache},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    runtime::{BundleMountOptions, MountedBundle},
};
use fret_render::{DrawList, TextureId, UiSurface};

use super::art::{self, SpriteArt};
use super::sprite_bundle::SpriteBundle;

pub const SIZE: [u32; 2] = [1200, 675];
pub const STAGE_SLOT: u32 = 12;
const SOURCE: &str = include_str!("../../../../examples/three_kingdoms_menu.fret");
const MENU_TITLES: [(&str, &str); 4] = [
    ("兵装", "EQUIPMENT"),
    ("战法", "SKILLS"),
    ("军备", "ITEMS"),
    ("武将", "STATUS"),
];
const ACTIONS: &[&str] = &[
    "tk.open_menu",
    "tk.close_menu",
    "tk.replay_opening",
    "tk.toggle_slowmo",
    "tk.back_to_main",
    "tk.menu.0",
    "tk.menu.1",
    "tk.menu.2",
    "tk.menu.3",
    "tk.hero.0",
    "tk.hero.1",
    "tk.hero.2",
    "tk.hero.3",
    "tk.sub.0",
    "tk.sub.1",
    "tk.sub.2",
    "tk.sub.3",
    "tk.sub.confirm",
];

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Overworld,
    Opening,
    MainMenu,
    SubMenu(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct StageUniforms {
    pub resolution_time: [f32; 4],
    pub transition: [f32; 4],
    pub impact: [f32; 4],
    pub accent: [f32; 4],
}

#[derive(Clone, Copy)]
struct EquipEntry {
    name: &'static str,
    desc: &'static str,
    icon: TextureId,
    // Strength, leadership, intelligence, speed and charisma in panel order.
    bonuses: [i32; 5],
    sp_discount: i32,
}

impl EquipEntry {
    fn description(self) -> String {
        let mut parts: Vec<_> = ["武力", "统帅", "智力", "速度", "魅力"]
            .into_iter()
            .zip(self.bonuses)
            .filter(|(_, value)| *value != 0)
            .map(|(stat, value)| format!("{stat} {value:+}"))
            .collect();
        if self.sp_discount != 0 {
            parts.push(format!("SP 消耗 -{}%", self.sp_discount));
        }
        parts.join(" · ")
    }

    fn cost(self, skill: SkillEntry) -> i32 {
        // Round the discounted cost to the nearest whole point.
        (skill.sp_cost * (100 - self.sp_discount) + 50) / 100
    }

    fn skill_label(self, skill: SkillEntry) -> String {
        format!("SP {} · {}", self.cost(skill), skill.meta)
    }
}

#[derive(Clone, Copy)]
struct SkillEntry {
    name: &'static str,
    meta: &'static str,
    desc: &'static str,
    icon: TextureId,
    sp_cost: i32,
}

#[derive(Clone, Copy)]
struct ItemEntry {
    name: &'static str,
    desc: &'static str,
    icon: TextureId,
    hp_heal: i32,
    sp_heal: i32,
}

struct HeroProfile {
    en_name: &'static str,
    cn_name: &'static str,
    cn_title: &'static str,
    role: &'static str,
    bio: &'static str,
    callout_quote: &'static str,
    menu_quotes: [&'static str; 4],
    action_tex: TextureId,
    inspect_tex: TextureId,
    crest_tex: TextureId,
    accent_rgb: [f32; 3],
    /// Action portrait layout in 1200x675 design coordinates: (left, top, width, height)
    action_rect: [f32; 4],
    base_stats: [i32; 5], // 武力, 统帅, 智力, 速度, 魅力
    max_hp: i32,
    max_sp: i32,
    hp: i32,
    sp: i32,
    equipped_idx: usize,
    equips: [EquipEntry; 4],
    skills: [SkillEntry; 4],
}

const MAX_STAT: i32 = 130;

fn effective_stats(hero: &HeroProfile, equipment: &EquipEntry) -> [i32; 5] {
    std::array::from_fn(|i| (hero.base_stats[i] + equipment.bonuses[i]).min(MAX_STAT))
}

fn default_roster() -> [HeroProfile; 4] {
    [
        HeroProfile {
            en_name: "ZHAO YUN",
            cn_name: "赵云",
            cn_title: "常山赵子龙  ·  龙胆亮银枪",
            role: "银龙先锋 / 陷阵枪将",
            bio: "字子龙，常山真定人。长坂坡七进七出，怀抱幼主独破曹军铁骑。枪出如银龙破阵，攻守兼备，临危不乱。",
            callout_quote: "一枪破阵，常山赵子龙。",
            menu_quotes: [
                "整备兵刃甲胄，以待长坂破阵。",
                "连击绝技编排，演武推演破敌。",
                "调配军粮丹药，即时整补全军。",
                "审阅五维将略，洞察全队战力。",
            ],
            action_tex: art::TEX_ZY_F4,
            inspect_tex: art::TEX_ZY_INSPECT,
            crest_tex: art::TEX_CREST_ZY,
            accent_rgb: [0.86, 0.07, 0.22],
            action_rect: [86.0, -34.0, 1188.0, 792.0],
            base_stats: [97, 92, 78, 96, 89],
            max_hp: 920,
            max_sp: 260,
            hp: 860,
            sp: 220,
            equipped_idx: 0,
            equips: [
                EquipEntry {
                    name: "龙胆亮银枪",
                    desc: "百炼玄银枪锋，贯甲破阵如电光掣影。",
                    icon: art::TEX_FX_PIERCE,
                    bonuses: [26, 0, 0, 8, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "涯角青釭枪",
                    desc: "削铁如泥的破阵利器，无视重甲格挡。",
                    icon: art::TEX_FX_THUNDER,
                    bonuses: [22, 0, 0, 12, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "百鸟朝凤枪",
                    desc: "童渊所传枪道宗师兵刃，出手快绝无影。",
                    icon: art::TEX_FX_SWIFT,
                    bonuses: [20, 0, 0, 16, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "常山银龙甲",
                    desc: "山文龙鳞银甲，枪阵突击中稳若磐石。",
                    icon: art::TEX_FX_GUARD,
                    bonuses: [0, 14, 0, 0, 0],
                    sp_discount: 0,
                },
            ],
            skills: [
                SkillEntry {
                    name: "七探盘蛇枪",
                    meta: "极破甲",
                    desc: "七连疾刺直取敌阵中枢，造成巨额贯通伤害。",
                    icon: art::TEX_FX_PIERCE,
                    sp_cost: 32,
                },
                SkillEntry {
                    name: "银龙破长坂",
                    meta: "全体突击",
                    desc: "枪意化作银龙冲锋，击碎防线并提升自身速度。",
                    icon: art::TEX_FX_SWIFT,
                    sp_cost: 48,
                },
                SkillEntry {
                    name: "浑身是胆",
                    meta: "刚体反击",
                    desc: "三回合内大幅提升闪避与格挡反击率。",
                    icon: art::TEX_FX_GUARD,
                    sp_cost: 24,
                },
                SkillEntry {
                    name: "雷霆回马枪",
                    meta: "雷属性",
                    desc: "引动苍穹惊雷随枪锋倾泻，概率触发麻痹。",
                    icon: art::TEX_FX_THUNDER,
                    sp_cost: 36,
                },
            ],
        },
        HeroProfile {
            en_name: "LU BU",
            cn_name: "吕布",
            cn_title: "无双飞将  ·  方天画戟",
            role: "鬼神无双 / 决阵猛将",
            bio: "字奉先，五原九原人。头戴三叉束发紫金冠，手持方天画戟，跨下赤兔追风。虎牢关前独战群雄，威震天下。",
            callout_quote: "人中吕布，何人敢挡！",
            menu_quotes: [
                "方天画戟在手，天下谁能敌我一合？",
                "无双乱舞演练，以力破万法。",
                "烈酒丹药尽可备齐，战后再饮。",
                "武勇绝伦之极，尽显鬼神威势。",
            ],
            action_tex: art::TEX_LU_BU_ACTION,
            inspect_tex: art::TEX_LU_BU_INSPECT,
            crest_tex: art::TEX_CREST_LU_BU,
            accent_rgb: [0.80, 0.06, 0.16],
            action_rect: [515.0, -24.0, 560.0, 740.0],
            base_stats: [100, 88, 34, 94, 52],
            max_hp: 1080,
            max_sp: 190,
            hp: 1020,
            sp: 165,
            equipped_idx: 0,
            equips: [
                EquipEntry {
                    name: "无双方天画戟",
                    desc: "双月赤金画戟，一挥可裂山海。",
                    icon: art::TEX_FX_FIRE,
                    bonuses: [34, 0, 0, 4, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "鬼神赤焰戟",
                    desc: "缠绕修罗烈焰的重戟，横扫之处焦土千里。",
                    icon: art::TEX_FX_FIRE,
                    bonuses: [30, 0, 0, 2, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "辕门射戟弓",
                    desc: "百步穿杨的神射宝弓，精准瓦解敌军士气。",
                    icon: art::TEX_FX_PIERCE,
                    bonuses: [24, 0, 0, 14, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "吞天兽面玄甲",
                    desc: "赤金兽面玄铁重甲，免疫击退与打断。",
                    icon: art::TEX_FX_GUARD,
                    bonuses: [14, 18, 0, -2, 0],
                    sp_discount: 0,
                },
            ],
            skills: [
                SkillEntry {
                    name: "天下无双",
                    meta: "鬼神斩",
                    desc: "方天画戟纵横横扫，对敌方全军造成毁灭打击。",
                    icon: art::TEX_FX_FIRE,
                    sp_cost: 54,
                },
                SkillEntry {
                    name: "修罗烈焰斩",
                    meta: "火属性",
                    desc: "引燃戟锋猛劈，附加持续灼烧效果。",
                    icon: art::TEX_FX_FIRE,
                    sp_cost: 36,
                },
                SkillEntry {
                    name: "赤兔踏阵",
                    meta: "先手突袭",
                    desc: "人马合一疾驰破阵，大幅提升下回合暴击率。",
                    icon: art::TEX_FX_SWIFT,
                    sp_cost: 28,
                },
                SkillEntry {
                    name: "鬼神降临",
                    meta: "狂气强化",
                    desc: "大幅强化武力与贯通，震慑周围敌将。",
                    icon: art::TEX_FX_THUNDER,
                    sp_cost: 30,
                },
            ],
        },
        HeroProfile {
            en_name: "ZHUGE LIANG",
            cn_name: "诸葛亮",
            cn_title: "卧龙军师  ·  白羽八卦扇",
            role: "奇门军师 / 天象策士",
            bio: "字孔明，琅琊阳都人。身披玄墨仙鹤氅，手摇白羽扇。借东风、布八阵，运筹帷幄之中，决胜千里之外。",
            callout_quote: "卧龙出山，八卦定乾坤。",
            menu_quotes: [
                "工欲善其事，必先利其兵装法器。",
                "奇门遁甲推演，观天象以制敌先机。",
                "统筹三军粮秣药石，方保久战不殆。",
                "知己知彼，察五维方能用兵如神。",
            ],
            action_tex: art::TEX_ZHUGE_ACTION,
            inspect_tex: art::TEX_ZHUGE_INSPECT,
            crest_tex: art::TEX_CREST_ZHUGE,
            accent_rgb: [0.78, 0.08, 0.24],
            action_rect: [510.0, -18.0, 560.0, 740.0],
            base_stats: [42, 95, 100, 82, 96],
            max_hp: 710,
            max_sp: 440,
            hp: 680,
            sp: 410,
            equipped_idx: 0,
            equips: [
                EquipEntry {
                    name: "朱雀白羽扇",
                    desc: "轻摇即可引动风雷奇门的传世羽扇。",
                    icon: art::TEX_FX_THUNDER,
                    bonuses: [6, 0, 32, 10, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "八阵玄玉令",
                    desc: "刻有天地风云四阵的玄玉军令。",
                    icon: art::TEX_FX_GUARD,
                    bonuses: [4, 24, 0, 8, 0],
                    sp_discount: 15,
                },
                EquipEntry {
                    name: "七星续命灯",
                    desc: "映照星宿轨迹的秘宝，维系全军生机。",
                    icon: art::TEX_FX_HEAL,
                    bonuses: [2, 0, 28, 6, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "卧龙仙鹤氅",
                    desc: "水墨鹤纹法袍，免疫敌方奇谋干扰。",
                    icon: art::TEX_FX_SWIFT,
                    bonuses: [0, 0, 0, 14, 20],
                    sp_discount: 0,
                },
            ],
            skills: [
                SkillEntry {
                    name: "借东风 · 火烧赤壁",
                    meta: "全体火计",
                    desc: "召唤东南狂风席卷火海，焚尽敌阵。",
                    icon: art::TEX_FX_FIRE,
                    sp_cost: 56,
                },
                SkillEntry {
                    name: "九天惊雷阵",
                    meta: "全体雷计",
                    desc: "八卦阵眼引落九霄天雷，破除一切护盾。",
                    icon: art::TEX_FX_THUNDER,
                    sp_cost: 46,
                },
                SkillEntry {
                    name: "八阵图 · 固守",
                    meta: "全军护壁",
                    desc: "展开奇门石阵，为全体附加高额减伤屏障。",
                    icon: art::TEX_FX_GUARD,
                    sp_cost: 34,
                },
                SkillEntry {
                    name: "青囊回春策",
                    meta: "全体治愈",
                    desc: "调和阴阳五行，恢复全体武将气血并净化异常。",
                    icon: art::TEX_FX_HEAL,
                    sp_cost: 30,
                },
            ],
        },
        HeroProfile {
            en_name: "DIAO CHAN",
            cn_name: "貂蝉",
            cn_title: "闭月舞姬  ·  寒银双月刃",
            role: "影舞刺客 / 魅惑辅助",
            bio: "汉末奇女子，舞姿惊鸿闭月，步法如流云幻影。朱砂披帛掩锋芒，寒银双月刃出鞘刹那扰乱群雄心智。",
            callout_quote: "月影惊鸿，刃舞倾城。",
            menu_quotes: [
                "轻灵双刃与绯红霓裳，须得细细择选。",
                "舞步亦是杀招，挑选今日演武之曲。",
                "备妥香囊灵药，随行照料诸位将军。",
                "洞悉众人所长，方能巧借连环之势。",
            ],
            action_tex: art::TEX_DIAOCHAN_ACTION,
            inspect_tex: art::TEX_DIAOCHAN_INSPECT,
            crest_tex: art::TEX_CREST_DIAOCHAN,
            accent_rgb: [0.88, 0.11, 0.30],
            action_rect: [515.0, -24.0, 560.0, 740.0],
            base_stats: [72, 68, 86, 98, 100],
            max_hp: 760,
            max_sp: 360,
            hp: 740,
            sp: 340,
            equipped_idx: 0,
            equips: [
                EquipEntry {
                    name: "寒银双月刃",
                    desc: "新月弧锋轻刃，随舞步连斩不绝。",
                    icon: art::TEX_FX_SWIFT,
                    bonuses: [18, 0, 0, 28, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "绯红凤纹披帛",
                    desc: "丝绸中织入天蚕银丝，刚柔并济。",
                    icon: art::TEX_FX_HEAL,
                    bonuses: [12, 0, 0, 22, 24],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "闭月金步摇",
                    desc: "流苏微晃间动摇敌将心神。",
                    icon: art::TEX_FX_THUNDER,
                    bonuses: [8, 0, 20, 16, 0],
                    sp_discount: 0,
                },
                EquipEntry {
                    name: "惊鸿暗影匕",
                    desc: "藏于霓裳袖底的破甲短刃。",
                    icon: art::TEX_FX_PIERCE,
                    bonuses: [22, 0, 0, 20, 0],
                    sp_discount: 0,
                },
            ],
            skills: [
                SkillEntry {
                    name: "闭月连环舞",
                    meta: "全体加速",
                    desc: "红绸翻飞鼓舞全军，大幅提升全队行动速度与暴击。",
                    icon: art::TEX_FX_SWIFT,
                    sp_cost: 42,
                },
                SkillEntry {
                    name: "弦月双影斩",
                    meta: "高频连斩",
                    desc: "疾步绕后施展双月四连斩，无视部分防御。",
                    icon: art::TEX_FX_PIERCE,
                    sp_cost: 32,
                },
                SkillEntry {
                    name: "芳华回春曲",
                    meta: "群体疗愈",
                    desc: "清歌曼舞安抚军心，恢复全体大量气血。",
                    icon: art::TEX_FX_HEAL,
                    sp_cost: 28,
                },
                SkillEntry {
                    name: "倾城火凤袭",
                    meta: "绯焰爆发",
                    desc: "以披帛卷起炽热凤焰，灼伤并削弱敌方攻击。",
                    icon: art::TEX_FX_FIRE,
                    sp_cost: 44,
                },
            ],
        },
    ]
}

const ITEMS: [ItemEntry; 4] = [
    ItemEntry {
        name: "青囊金疮药",
        desc: "华佗秘方良药，立即恢复当前武将 220 点气血。",
        icon: art::TEX_FX_HEAL,
        hp_heal: 220,
        sp_heal: 0,
    },
    ItemEntry {
        name: "玉露凝神丹",
        desc: "清心凝神灵丹，立即恢复当前武将 120 点战意 SP。",
        icon: art::TEX_FX_THUNDER,
        hp_heal: 0,
        sp_heal: 120,
    },
    ItemEntry {
        name: "杜康百战酒",
        desc: "军中陈酿烈酒，气血 +140、战意 +70，士气大振。",
        icon: art::TEX_FX_FIRE,
        hp_heal: 140,
        sp_heal: 70,
    },
    ItemEntry {
        name: "玄甲行军散",
        desc: "急行军必备药散，恢复气血 +180 并驱散疲惫。",
        icon: art::TEX_FX_SWIFT,
        hp_heal: 180,
        sp_heal: 40,
    },
];

/// Simple deterministic damped spring for crisp P5R UI overshoot & settle.
#[derive(Clone, Copy)]
struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    fn step(&mut self, dt: f32) {
        // Sub-step for unconditional stability even at 50ms frame spikes
        let steps = 4;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let accel = (self.target - self.value) * self.stiffness - self.velocity * self.damping;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
    }
}

struct Paths {
    show_overworld: PathId,
    show_opening_callout: PathId,
    show_hero: PathId,
    show_main_menu: PathId,
    show_subscreen: PathId,
    sub_is_equip: PathId,
    sub_is_skills: PathId,
    sub_is_items: PathId,
    sub_is_status: PathId,
    callout_opacity: PathId,
    callout_quote: PathId,
    slowmo_badge: PathId,

    hero_texture: PathId,
    hero_inspect_texture: PathId,
    hero_crest_texture: PathId,
    hero_silhouette: PathId,
    hero_left: PathId,
    hero_top: PathId,
    hero_width: PathId,
    hero_height: PathId,
    hero_scale: PathId,
    hero_rot: PathId,

    header_dx: PathId,
    item_dx: [PathId; 4],
    item_opacity: [PathId; 4],
    active_scale: PathId,
    nameplate_dx: PathId,
    party_dy: PathId,
    footer_dy: PathId,
    is_sel: [PathId; 4],

    hero_en_name: PathId,
    hero_cn_title: PathId,
    hero_cn_name: PathId,
    hero_role: PathId,
    hero_bio: PathId,
    hero_hp_text: PathId,
    hero_sp_text: PathId,
    hero_hp_bar: PathId,
    hero_sp_bar: PathId,
    footer_quote: PathId,
    hero_active: [PathId; 4],

    sub_title_cn: PathId,
    sub_title_en: PathId,
    sub_notice: PathId,
    row_name: [PathId; 4],
    row_meta: [PathId; 4],
    row_desc: [PathId; 4],
    row_icon: [PathId; 4],
    row_selected: [PathId; 4],
    row_equipped: [PathId; 4],

    stat_val: [PathId; 5],
    stat_bar: [PathId; 5],
    stat_delta_hint: PathId,
}

fn set(store: &mut DataStore, path: &str, value: impl Into<UiValue>) -> PathId {
    let id = store.path(path);
    let _ = store.set(id, value.into());
    id
}

fn percent(value: f32) -> UiValue {
    UiValue::Length(Length::Percent(value))
}

pub struct Showcase {
    pub tree: UiTree,
    pub text: TextLayoutCache,
    pub list: DrawList,
    pub sprites: Vec<SpriteArt>,
    store: DataStore,
    mount: MountedBundle,
    assets: SpriteBundle,
    base: BaseRuntime,
    paint: PaintCache,
    paths: Paths,
    frame: u64,
    projection_dirty: bool,
    #[cfg(test)]
    projection_count: usize,

    // Showcase domain state
    pub screen: Screen,
    pub hero_idx: usize,
    pub menu_idx: usize,
    pub sub_row_idx: usize,
    pub slow_mo: bool,
    pub elapsed: f32,
    pub opening_t: f32,
    pub switch_t: f32,
    pub skill_burst_t: f32,
    roster: [HeroProfile; 4],
    item_counts: [i32; 4],
    sub_notice_text: String,

    // Springs for crisp P5R slide-in & selection feel
    header_spring: Spring,
    item_springs: [Spring; 4],
    active_pop: Spring,
    nameplate_spring: Spring,
    party_spring: Spring,
    footer_spring: Spring,
    band_spring: Spring,
    parallax_x: Spring,
    hero_cam_scale: Spring,
}

impl Showcase {
    pub fn new() -> Result<Self> {
        let mut tree = UiTree::new();
        tree.set_cue_capacity(32);
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let art::SceneArt { sprites, pngs } = art::load_all_sprites()?;
        let assets = SpriteBundle::compile("three_kingdoms_menu", SOURCE, pngs)?;
        for (path, texture) in [
            ("tk.avatar0", art::TEX_AVATAR_ZY),
            ("tk.avatar1", art::TEX_AVATAR_LU_BU),
            ("tk.avatar2", art::TEX_AVATAR_ZHUGE),
            ("tk.avatar3", art::TEX_AVATAR_DIAOCHAN),
            ("tk.crown_texture", art::TEX_CROWN),
            ("tk.ribbon_texture", art::TEX_RIBBON),
            ("tk.stamp_texture", art::TEX_STAMP_EQUIPPED),
        ] {
            set(&mut store, path, assets.image(texture)?);
        }

        let paths = Paths {
            show_overworld: set(&mut store, "tk.show_overworld", UiValue::Bool(false)),
            show_opening_callout: set(&mut store, "tk.show_opening_callout", UiValue::Bool(false)),
            show_hero: set(&mut store, "tk.show_hero", UiValue::Bool(true)),
            show_main_menu: set(&mut store, "tk.show_main_menu", UiValue::Bool(false)),
            show_subscreen: set(&mut store, "tk.show_subscreen", UiValue::Bool(false)),
            sub_is_equip: set(&mut store, "tk.sub_is_equip", UiValue::Bool(true)),
            sub_is_skills: set(&mut store, "tk.sub_is_skills", UiValue::Bool(false)),
            sub_is_items: set(&mut store, "tk.sub_is_items", UiValue::Bool(false)),
            sub_is_status: set(&mut store, "tk.sub_is_status", UiValue::Bool(false)),
            callout_opacity: set(&mut store, "tk.callout_opacity", UiValue::F64(0.0)),
            callout_quote: set(&mut store, "tk.callout_quote", "一枪破阵，常山赵子龙。"),
            slowmo_badge: set(&mut store, "tk.slowmo_badge", ""),

            hero_texture: set(&mut store, "tk.hero_texture", assets.image(art::TEX_ZY_F4)?),
            hero_inspect_texture: set(
                &mut store,
                "tk.hero_inspect_texture",
                assets.image(art::TEX_ZY_INSPECT)?,
            ),
            hero_crest_texture: set(
                &mut store,
                "tk.hero_crest_texture",
                assets.image(art::TEX_CREST_ZY)?,
            ),
            hero_silhouette: set(&mut store, "tk.hero_silhouette", UiValue::Bool(false)),
            hero_left: set(&mut store, "tk.hero_left", UiValue::F64(86.0)),
            hero_top: set(&mut store, "tk.hero_top", UiValue::F64(-34.0)),
            hero_width: set(&mut store, "tk.hero_width", UiValue::F64(1188.0)),
            hero_height: set(&mut store, "tk.hero_height", UiValue::F64(792.0)),
            hero_scale: set(&mut store, "tk.hero_scale", UiValue::F64(0.98)),
            hero_rot: set(&mut store, "tk.hero_rot", UiValue::F64(0.0)),

            header_dx: set(&mut store, "tk.header_dx", UiValue::F64(0.0)),
            item_dx: [
                set(&mut store, "tk.item0_dx", UiValue::F64(0.0)),
                set(&mut store, "tk.item1_dx", UiValue::F64(0.0)),
                set(&mut store, "tk.item2_dx", UiValue::F64(0.0)),
                set(&mut store, "tk.item3_dx", UiValue::F64(0.0)),
            ],
            item_opacity: [
                set(&mut store, "tk.item0_opacity", UiValue::F64(1.0)),
                set(&mut store, "tk.item1_opacity", UiValue::F64(1.0)),
                set(&mut store, "tk.item2_opacity", UiValue::F64(1.0)),
                set(&mut store, "tk.item3_opacity", UiValue::F64(1.0)),
            ],
            active_scale: set(&mut store, "tk.active_scale", UiValue::F64(1.0)),
            nameplate_dx: set(&mut store, "tk.nameplate_dx", UiValue::F64(0.0)),
            party_dy: set(&mut store, "tk.party_dy", UiValue::F64(0.0)),
            footer_dy: set(&mut store, "tk.footer_dy", UiValue::F64(0.0)),
            is_sel: [
                set(&mut store, "tk.is_sel0", UiValue::Bool(true)),
                set(&mut store, "tk.is_sel1", UiValue::Bool(false)),
                set(&mut store, "tk.is_sel2", UiValue::Bool(false)),
                set(&mut store, "tk.is_sel3", UiValue::Bool(false)),
            ],

            hero_en_name: set(&mut store, "tk.hero_en_name", "ZHAO YUN"),
            hero_cn_title: set(&mut store, "tk.hero_cn_title", "常山赵子龙  ·  龙胆亮银枪"),
            hero_cn_name: set(&mut store, "tk.hero_cn_name", "赵云"),
            hero_role: set(&mut store, "tk.hero_role", "银龙先锋 / 陷阵枪将"),
            hero_bio: set(&mut store, "tk.hero_bio", ""),
            hero_hp_text: set(&mut store, "tk.hero_hp_text", "HP 860 / 920"),
            hero_sp_text: set(&mut store, "tk.hero_sp_text", "SP 220 / 260"),
            hero_hp_bar: set(&mut store, "tk.hero_hp_bar", percent(93.0)),
            hero_sp_bar: set(&mut store, "tk.hero_sp_bar", percent(85.0)),
            footer_quote: set(
                &mut store,
                "tk.footer_quote",
                "整备兵刃甲胄，以待长坂破阵。",
            ),
            hero_active: [
                set(&mut store, "tk.hero0_active", UiValue::Bool(true)),
                set(&mut store, "tk.hero1_active", UiValue::Bool(false)),
                set(&mut store, "tk.hero2_active", UiValue::Bool(false)),
                set(&mut store, "tk.hero3_active", UiValue::Bool(false)),
            ],

            sub_title_cn: set(&mut store, "tk.sub_title_cn", "兵装"),
            sub_title_en: set(&mut store, "tk.sub_title_en", "EQUIPMENT"),
            sub_notice: set(
                &mut store,
                "tk.sub_notice",
                "↑↓ 选择 · Enter 确认 · Q/E 切换武将",
            ),
            row_name: [
                set(&mut store, "tk.row0_name", ""),
                set(&mut store, "tk.row1_name", ""),
                set(&mut store, "tk.row2_name", ""),
                set(&mut store, "tk.row3_name", ""),
            ],
            row_meta: [
                set(&mut store, "tk.row0_meta", ""),
                set(&mut store, "tk.row1_meta", ""),
                set(&mut store, "tk.row2_meta", ""),
                set(&mut store, "tk.row3_meta", ""),
            ],
            row_desc: [
                set(&mut store, "tk.row0_desc", ""),
                set(&mut store, "tk.row1_desc", ""),
                set(&mut store, "tk.row2_desc", ""),
                set(&mut store, "tk.row3_desc", ""),
            ],
            row_icon: [
                set(
                    &mut store,
                    "tk.row0_icon",
                    assets.image(art::TEX_FX_PIERCE)?,
                ),
                set(
                    &mut store,
                    "tk.row1_icon",
                    assets.image(art::TEX_FX_THUNDER)?,
                ),
                set(&mut store, "tk.row2_icon", assets.image(art::TEX_FX_SWIFT)?),
                set(&mut store, "tk.row3_icon", assets.image(art::TEX_FX_GUARD)?),
            ],
            row_selected: [
                set(&mut store, "tk.row0_selected", UiValue::Bool(true)),
                set(&mut store, "tk.row1_selected", UiValue::Bool(false)),
                set(&mut store, "tk.row2_selected", UiValue::Bool(false)),
                set(&mut store, "tk.row3_selected", UiValue::Bool(false)),
            ],
            row_equipped: [
                set(&mut store, "tk.row0_equipped", UiValue::Bool(true)),
                set(&mut store, "tk.row1_equipped", UiValue::Bool(false)),
                set(&mut store, "tk.row2_equipped", UiValue::Bool(false)),
                set(&mut store, "tk.row3_equipped", UiValue::Bool(false)),
            ],

            stat_val: [
                set(&mut store, "tk.stat0_val", "97"),
                set(&mut store, "tk.stat1_val", "92"),
                set(&mut store, "tk.stat2_val", "78"),
                set(&mut store, "tk.stat3_val", "96"),
                set(&mut store, "tk.stat4_val", "89"),
            ],
            stat_bar: [
                set(&mut store, "tk.stat0_bar", percent(97.0)),
                set(&mut store, "tk.stat1_bar", percent(92.0)),
                set(&mut store, "tk.stat2_bar", percent(78.0)),
                set(&mut store, "tk.stat3_bar", percent(96.0)),
                set(&mut store, "tk.stat4_bar", percent(89.0)),
            ],
            stat_delta_hint: set(&mut store, "tk.stat_delta_hint", "当前已装备：龙胆亮银枪"),
        };

        let extern_paths: Vec<_> = store
            .inspect_paths(usize::MAX)
            .map(|(path, _, _)| path)
            .collect();
        let mount = assets.bundle.mount(
            "ThreeKingdomsMenu",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&extern_paths)
                .with_actions(ACTIONS)
                .with_tags(fret_base::CONTROL_TAGS)
                .with_textures(&assets.textures),
        )?;
        base.attach_bundle(&mut tree, &mut store, &mount)?;

        // Enable system fonts so PingFang SC (macOS) / Microsoft YaHei (Windows) / Noto CJK render crisply!
        let mut text = TextLayoutCache::with_system_fonts();
        for font in [
            ttf_noto_sans::REGULAR,
            ttf_noto_sans::BOLD,
            ttf_noto_sans::BOLD_ITALIC,
        ] {
            text.register_font_blob(Blob::new(Arc::new(font)));
        }

        let _stage_slot = mount
            .live_nodes()
            .find(|&id| tree.key(id) == Some("gpu-stage"))
            .ok_or("gpu-stage render_slot missing")?;

        let mut app = Self {
            tree,
            text,
            list: DrawList::with_capacity(256, 2048),
            sprites,
            store,
            mount,
            assets,
            base,
            paint: PaintCache::new(),
            paths,
            frame: 0,
            projection_dirty: true,
            #[cfg(test)]
            projection_count: 0,
            screen: Screen::Opening,
            hero_idx: 0,
            menu_idx: 0,
            sub_row_idx: 0,
            slow_mo: false,
            elapsed: 0.0,
            opening_t: 0.0,
            switch_t: 0.0,
            skill_burst_t: 0.0,
            roster: default_roster(),
            item_counts: [5, 4, 3, 4],
            sub_notice_text: "↑↓ 选择 · Enter 确认 · Q/E 切换武将".into(),
            header_spring: Spring::new(-420.0, 290.0, 22.0),
            item_springs: [
                Spring::new(-440.0, 310.0, 21.0),
                Spring::new(-480.0, 295.0, 21.0),
                Spring::new(-520.0, 280.0, 21.0),
                Spring::new(-560.0, 265.0, 21.0),
            ],
            active_pop: Spring::new(1.0, 420.0, 20.0),
            nameplate_spring: Spring::new(560.0, 290.0, 22.0),
            party_spring: Spring::new(-80.0, 280.0, 22.0),
            footer_spring: Spring::new(110.0, 280.0, 22.0),
            band_spring: Spring::new(0.0, 200.0, 18.0),
            parallax_x: Spring::new(0.0, 180.0, 18.0),
            hero_cam_scale: Spring::new(0.98, 260.0, 20.0),
        };
        app.start_opening();
        app.sync_store()?;
        app.sync_motion()?;
        app.flush()?;
        Ok(app)
    }

    pub fn root(&self) -> NodeId {
        self.mount.root()
    }

    pub fn start_opening(&mut self) {
        if self.tree.reduced_motion() {
            self.enter_main_menu_settled();
            return;
        }
        self.projection_dirty = true;
        self.screen = Screen::Opening;
        self.opening_t = 0.0;
        self.switch_t = 0.0;
        self.header_spring.snap(-420.0);
        for (i, sp) in self.item_springs.iter_mut().enumerate() {
            sp.snap(-440.0 - i as f32 * 55.0);
        }
        self.nameplate_spring.snap(560.0);
        self.party_spring.snap(-80.0);
        self.footer_spring.snap(110.0);
        self.active_pop.snap(1.08);
        self.hero_cam_scale.snap(1.06);
    }

    pub fn enter_overworld(&mut self) {
        self.projection_dirty |= self.screen != Screen::Overworld;
        self.screen = Screen::Overworld;
        self.opening_t = 0.0;
        self.switch_t = 0.0;
        self.skill_burst_t = 0.0;
    }

    pub fn enter_main_menu_settled(&mut self) {
        self.projection_dirty |= self.screen != Screen::MainMenu;
        self.screen = Screen::MainMenu;
        self.opening_t = 1.2;
        self.switch_t = 0.0;
        self.header_spring.snap(0.0);
        for sp in &mut self.item_springs {
            sp.snap(0.0);
        }
        self.nameplate_spring.snap(0.0);
        self.party_spring.snap(0.0);
        self.footer_spring.snap(0.0);
        self.active_pop.snap(1.0);
        self.hero_cam_scale.snap(0.98);
        self.band_spring.snap(self.menu_idx as f32 * 14.0);
        self.parallax_x.snap(self.menu_idx as f32 * 5.0);
    }

    pub fn select_menu(&mut self, idx: usize) {
        let idx = idx.min(3);
        if self.screen == Screen::Opening {
            self.enter_main_menu_settled();
        }
        if self.menu_idx != idx {
            self.projection_dirty = true;
            self.menu_idx = idx;
            self.item_springs[idx].snap(22.0);
            self.item_springs[idx].target = 0.0;
            self.active_pop.snap(1.08);
            self.active_pop.target = 1.0;
            self.band_spring.target = idx as f32 * 16.0;
            self.parallax_x.target = idx as f32 * 6.0;
            self.hero_cam_scale.snap(1.005);
            self.hero_cam_scale.target = 0.98;
        }
    }

    pub fn open_subscreen(&mut self, idx: usize) {
        self.projection_dirty = true;
        self.menu_idx = idx.min(3);
        self.screen = Screen::SubMenu(self.menu_idx);
        self.sub_row_idx = if self.menu_idx == 0 {
            self.roster[self.hero_idx].equipped_idx
        } else {
            0
        };
        self.skill_burst_t = 0.0;
        self.sub_notice_text = match self.menu_idx {
            0 => "点击或按 Enter 立即换装，查看属性变化。".into(),
            1 => "点击或按 Enter 发动演武演示！".into(),
            2 => "点击或按 Enter 使用军备补给当前武将。".into(),
            _ => "按 Q / E 或点击右上头像切换查看四位武将。".into(),
        };
    }

    pub fn select_hero(&mut self, idx: usize) {
        let idx = idx.min(3);
        if self.hero_idx != idx {
            self.projection_dirty = true;
            self.hero_idx = idx;
            self.switch_t = 0.24; // Crisp P5R silhouette slash transition!
            self.nameplate_spring.snap(180.0);
            self.nameplate_spring.target = 0.0;
            self.hero_cam_scale.snap(1.05);
            self.hero_cam_scale.target = 0.98;
            if let Screen::SubMenu(0) = self.screen {
                self.sub_row_idx = self.roster[self.hero_idx].equipped_idx;
            }
        }
    }

    fn select_sub_row(&mut self, index: usize) {
        self.projection_dirty |= self.sub_row_idx != index;
        self.sub_row_idx = index;
    }

    fn toggle_slow_mo(&mut self) {
        self.slow_mo = !self.slow_mo;
        self.projection_dirty = true;
    }

    fn confirm_subscreen(&mut self) {
        match self.screen {
            Screen::SubMenu(0) => {
                let hero = &mut self.roster[self.hero_idx];
                hero.equipped_idx = self.sub_row_idx.min(3);
                let eq = hero.equips[hero.equipped_idx];
                self.sub_notice_text = format!("已装备【{}】（{}）！", eq.name, eq.description());
            }
            Screen::SubMenu(1) => {
                let hero = &mut self.roster[self.hero_idx];
                let sk = hero.skills[self.sub_row_idx.min(3)];
                let cost = hero.equips[hero.equipped_idx].cost(sk);
                if hero.sp >= cost {
                    hero.sp -= cost;
                    self.skill_burst_t = 0.55;
                    self.sub_notice_text = format!(
                        "演武发动【{}】！消耗 SP {}（剩余 {}）",
                        sk.name, cost, hero.sp
                    );
                } else {
                    self.skill_burst_t = 0.35;
                    self.sub_notice_text =
                        format!("演武模拟【{}】（战意不足，已进入无消耗演练）", sk.name);
                }
            }
            Screen::SubMenu(2) => {
                let idx = self.sub_row_idx.min(3);
                if self.item_counts[idx] > 0 {
                    self.item_counts[idx] -= 1;
                    let item = ITEMS[idx];
                    let hero = &mut self.roster[self.hero_idx];
                    hero.hp = (hero.hp + item.hp_heal).min(hero.max_hp);
                    hero.sp = (hero.sp + item.sp_heal).min(hero.max_sp);
                    self.sub_notice_text = format!(
                        "已为 {} 使用【{}】！当前 HP {}/{} · SP {}/{}",
                        hero.cn_name, item.name, hero.hp, hero.max_hp, hero.sp, hero.max_sp
                    );
                } else {
                    self.sub_notice_text = "该军备已耗尽，请选择其它补给。".into();
                }
            }
            _ => return,
        }
        self.projection_dirty = true;
    }

    pub fn stage_uniforms(&self, pixel_size: [u32; 2]) -> StageUniforms {
        let hero = &self.roster[self.hero_idx];
        let (mode, curtain, speedlines, halftone, shatter, flash) = match self.screen {
            Screen::Overworld => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            Screen::Opening => {
                let t = self.opening_t;
                if t < 0.09 {
                    let p = (t / 0.09).clamp(0.0, 1.0);
                    (1.0, p, 0.0, 0.0, 0.0, 0.0)
                } else if t < 0.31 {
                    (2.0, 1.0, 0.0, 1.0, 0.0, 0.0)
                } else if t < 0.42 {
                    (2.0, 1.0, 1.0, 1.0, 0.0, 0.0)
                } else {
                    let after = t - 0.42;
                    let shatter = (1.0 - after / 0.24).clamp(0.0, 1.0);
                    let flash = (1.0 - after / 0.09).clamp(0.0, 1.0) * 0.48;
                    (2.0, 1.0, 1.0, 1.0, shatter, flash)
                }
            }
            Screen::MainMenu => {
                let flash = if self.switch_t > 0.16 {
                    ((self.switch_t - 0.16) / 0.08).clamp(0.0, 1.0) * 0.35
                } else {
                    0.0
                };
                (2.0, 1.0, 1.0, 1.0, 0.0, flash)
            }
            Screen::SubMenu(_) => (3.0, 1.0, 0.0, 1.0, 0.0, 0.0),
        };

        let burst = (self.skill_burst_t / 0.55).clamp(0.0, 1.0);
        StageUniforms {
            resolution_time: [
                pixel_size[0] as f32,
                pixel_size[1] as f32,
                self.elapsed,
                mode,
            ],
            transition: [curtain, self.band_spring.value, speedlines, halftone],
            impact: [shatter, flash, burst, self.hero_idx as f32],
            accent: [
                hero.accent_rgb[0],
                hero.accent_rgb[1],
                hero.accent_rgb[2],
                1.0,
            ],
        }
    }

    pub fn advance(&mut self, surface: UiSurface, dt: Duration) -> Result<()> {
        self.frame += 1;
        let viewport = ViewportMetrics::new(surface.logical_size().into());
        self.mount.set_surface_environment(SurfaceEnvironment::new(
            viewport,
            surface.scale_factor(),
            1.0,
        ));
        let raw_dt = dt.as_secs_f32().min(0.05);
        let motion = self.needs_motion();
        if motion {
            self.advance_motion(if self.slow_mo { raw_dt / 2.4 } else { raw_dt });
        }
        let previous_focus = self.tree.focused();
        self.base
            .advance(&mut self.tree, &mut self.store, self.frame, dt);
        if self.tree.focused() != previous_focus {
            self.sync_focused_selection(SeatId::PRIMARY);
        }
        let _ = self
            .tree
            .tick_animations_domains_for_frame(self.frame, dt.as_secs_f32(), raw_dt);
        self.drain_actions()?;
        let projected = self.sync_store()?;
        if motion || projected {
            self.sync_motion()?;
        }
        self.flush()?;

        let input = SurfaceFrameInput::new(self.root(), viewport, surface.scale_factor(), raw_dt)
            .for_surface(surface)
            .with_frame_epoch(self.frame);
        self.surface_runtime().finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        })?;
        Ok(())
    }

    fn needs_motion(&self) -> bool {
        // The overworld beacon and main-menu speedlines continuously sample
        // shader time. The subscreen's only time-dependent shader is the skill burst.
        !matches!(self.screen, Screen::SubMenu(_)) || self.skill_burst_t > 0.0
    }

    pub fn wake_demand(&self) -> WakeDemand {
        if self.needs_motion() {
            return WakeDemand::ContinuousFrame;
        }
        let now = self.tree.frame_monotonic_ns();
        if self.projection_dirty || self.store.has_pending_publication(&self.tree) {
            return WakeDemand::OneShotDeadline { deadline_ns: now };
        }
        let root = self.root();
        self.tree.surface_wake_demand(root, now).demand().combine(
            self.base
                .surface_timer_wake_demand(&self.tree, root, now)
                .demand(),
        )
    }

    fn advance_motion(&mut self, sim_dt: f32) {
        self.elapsed += sim_dt;

        if self.switch_t > 0.0 {
            self.switch_t = (self.switch_t - sim_dt).max(0.0);
        }
        if self.skill_burst_t > 0.0 {
            self.skill_burst_t = (self.skill_burst_t - sim_dt).max(0.0);
        }

        if self.screen == Screen::Opening {
            self.opening_t += sim_dt;
            let t = self.opening_t;
            // Drive diagonal band kick across F1 -> F2 -> F3 -> F4
            if t < 0.20 {
                self.band_spring.target = -45.0;
            } else if t < 0.31 {
                self.band_spring.target = 12.0;
            } else if t < 0.42 {
                self.band_spring.target = 56.0;
            } else {
                self.band_spring.target = 0.0;
            }

            // Trigger staggered P5R left-to-right spring slide-in right after F4 impact (0.44s)!
            if t >= 0.44 {
                self.header_spring.target = 0.0;
                self.nameplate_spring.target = 0.0;
                self.party_spring.target = 0.0;
                self.footer_spring.target = 0.0;
                self.active_pop.target = 1.0;
                self.hero_cam_scale.target = 0.98;
                for (i, spring) in self.item_springs.iter_mut().enumerate() {
                    if t >= 0.44 + i as f32 * 0.045 {
                        spring.target = 0.0;
                    }
                }
            }
            if t >= 0.85 {
                self.screen = Screen::MainMenu;
                self.projection_dirty = true;
            }
        }

        // Step damped springs
        self.header_spring.step(sim_dt);
        for sp in &mut self.item_springs {
            sp.step(sim_dt);
        }
        self.active_pop.step(sim_dt);
        self.nameplate_spring.step(sim_dt);
        self.party_spring.step(sim_dt);
        self.footer_spring.step(sim_dt);
        self.band_spring.step(sim_dt);
        self.parallax_x.step(sim_dt);
        self.hero_cam_scale.step(sim_dt);
    }

    fn sync_motion(&mut self) -> Result<()> {
        let hero = &self.roster[self.hero_idx];
        let show_overworld = self.screen == Screen::Overworld;
        let show_subscreen = matches!(self.screen, Screen::SubMenu(_));
        let show_main_menu = match self.screen {
            Screen::MainMenu => true,
            Screen::Opening => self.opening_t >= 0.44,
            _ => false,
        };
        let show_hero = match self.screen {
            Screen::Overworld | Screen::SubMenu(_) => false,
            Screen::Opening | Screen::MainMenu => true,
        };

        let _ = self
            .store
            .set(self.paths.show_overworld, UiValue::Bool(show_overworld));
        let _ = self
            .store
            .set(self.paths.show_main_menu, UiValue::Bool(show_main_menu));
        let _ = self
            .store
            .set(self.paths.show_subscreen, UiValue::Bool(show_subscreen));
        let _ = self
            .store
            .set(self.paths.show_hero, UiValue::Bool(show_hero));

        // Opening callout ("MENU / 一枪破阵，常山赵子龙。") visible during F1–F3
        let (show_callout, callout_alpha) =
            if self.screen == Screen::Opening && self.opening_t >= 0.09 && self.opening_t < 0.42 {
                let alpha = if self.opening_t < 0.31 { 1.0 } else { 0.68 };
                (true, alpha)
            } else {
                (false, 0.0)
            };
        let _ = self
            .store
            .set(self.paths.show_opening_callout, UiValue::Bool(show_callout));
        let _ = self
            .store
            .set(self.paths.callout_opacity, UiValue::F64(callout_alpha));

        // Hero texture, silhouette tint, and camera transform
        let (tex, is_silhouette, rect, scale, rot_deg) = match self.screen {
            Screen::Opening => {
                let t = self.opening_t;
                let zy_rect = self.roster[0].action_rect;
                if t < 0.09 {
                    let p = (t / 0.09).clamp(0.0, 1.0);
                    let sc = 0.50 + 0.32 * p * p;
                    (
                        art::TEX_ZY_F1,
                        true,
                        [zy_rect[0] - 40.0, zy_rect[1] + 22.0, zy_rect[2], zy_rect[3]],
                        sc,
                        0.0,
                    )
                } else if t < 0.20 {
                    (
                        art::TEX_ZY_F1,
                        false,
                        [zy_rect[0] + 18.0, zy_rect[1] + 18.0, zy_rect[2], zy_rect[3]],
                        0.98,
                        0.0,
                    )
                } else if t < 0.31 {
                    (
                        art::TEX_ZY_F2,
                        false,
                        [zy_rect[0] + 10.0, zy_rect[1] + 14.0, zy_rect[2], zy_rect[3]],
                        1.04,
                        1.8,
                    )
                } else if t < 0.42 {
                    (
                        art::TEX_ZY_F3,
                        false,
                        [zy_rect[0] - 12.0, zy_rect[1] + 10.0, zy_rect[2], zy_rect[3]],
                        1.07,
                        -1.4,
                    )
                } else {
                    let after = t - 0.42;
                    let shake = (1.0 - after / 0.14).clamp(0.0, 1.0);
                    let sc = if after < 0.07 {
                        1.06
                    } else {
                        self.hero_cam_scale.value
                    };
                    let dy = -20.0 - shake * 10.0;
                    let rot = shake * 1.1 * (after * 80.0).sin();
                    (
                        hero.action_tex,
                        false,
                        [
                            hero.action_rect[0] + self.parallax_x.value,
                            hero.action_rect[1] + dy,
                            hero.action_rect[2],
                            hero.action_rect[3],
                        ],
                        sc,
                        rot,
                    )
                }
            }
            _ => {
                // Brief dark silhouette flash during hero switch (P5R signature!)
                let is_sil = self.switch_t > 0.14;
                let sw_dx = if self.switch_t > 0.0 {
                    self.switch_t * 280.0
                } else {
                    0.0
                };
                let breathe = (self.elapsed * 1.8).sin() * 2.5;
                (
                    hero.action_tex,
                    is_sil,
                    [
                        hero.action_rect[0] + self.parallax_x.value + sw_dx,
                        hero.action_rect[1] - 18.0 + breathe,
                        hero.action_rect[2],
                        hero.action_rect[3],
                    ],
                    self.hero_cam_scale.value,
                    0.0,
                )
            }
        };

        let _ = self
            .store
            .set(self.paths.hero_texture, self.assets.image(tex)?);
        let _ = self
            .store
            .set(self.paths.hero_silhouette, UiValue::Bool(is_silhouette));
        let _ = self
            .store
            .set(self.paths.hero_left, UiValue::F64(rect[0] as f64));
        let _ = self
            .store
            .set(self.paths.hero_top, UiValue::F64(rect[1] as f64));
        let _ = self
            .store
            .set(self.paths.hero_width, UiValue::F64(rect[2] as f64));
        let _ = self
            .store
            .set(self.paths.hero_height, UiValue::F64(rect[3] as f64));
        let _ = self
            .store
            .set(self.paths.hero_scale, UiValue::F64(scale as f64));
        let _ = self.store.set(
            self.paths.hero_rot,
            UiValue::F64((rot_deg as f64).to_radians()),
        );

        // P5R slide-in & spring transforms
        let _ = self.store.set(
            self.paths.header_dx,
            UiValue::F64(self.header_spring.value as f64),
        );
        for i in 0..4 {
            let dx = self.item_springs[i].value;
            let op = (1.0 - (-dx / 380.0).clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let _ = self
                .store
                .set(self.paths.item_dx[i], UiValue::F64(dx as f64));
            let _ = self
                .store
                .set(self.paths.item_opacity[i], UiValue::F64(op as f64));
        }
        let _ = self.store.set(
            self.paths.active_scale,
            UiValue::F64(self.active_pop.value as f64),
        );
        let _ = self.store.set(
            self.paths.nameplate_dx,
            UiValue::F64(self.nameplate_spring.value as f64),
        );
        let _ = self.store.set(
            self.paths.party_dy,
            UiValue::F64(self.party_spring.value as f64),
        );
        let _ = self.store.set(
            self.paths.footer_dy,
            UiValue::F64(self.footer_spring.value as f64),
        );

        Ok(())
    }

    fn sync_store(&mut self) -> Result<bool> {
        if !self.projection_dirty {
            return Ok(false);
        }
        let hero = &self.roster[self.hero_idx];
        let _ = self
            .store
            .set(self.paths.callout_quote, hero.callout_quote.into());
        let badge = if self.slow_mo {
            "[慢放 0.42x] 按 S 切回实速 · 按 R 重播破屏开场"
        } else {
            ""
        };
        let _ = self.store.set(self.paths.slowmo_badge, badge.into());
        let _ = self.store.set(
            self.paths.hero_inspect_texture,
            self.assets.image(hero.inspect_tex)?,
        );
        let _ = self.store.set(
            self.paths.hero_crest_texture,
            self.assets.image(hero.crest_tex)?,
        );
        for i in 0..4 {
            let _ = self
                .store
                .set(self.paths.is_sel[i], UiValue::Bool(self.menu_idx == i));
        }

        // Hero identity & stats
        let _ = self.store.set(self.paths.hero_en_name, hero.en_name.into());
        let _ = self
            .store
            .set(self.paths.hero_cn_title, hero.cn_title.into());
        let _ = self.store.set(self.paths.hero_cn_name, hero.cn_name.into());
        let _ = self.store.set(self.paths.hero_role, hero.role.into());
        let _ = self.store.set(self.paths.hero_bio, hero.bio.into());
        let _ = self.store.set(
            self.paths.hero_hp_text,
            format!("HP {} / {}", hero.hp, hero.max_hp).as_str().into(),
        );
        let _ = self.store.set(
            self.paths.hero_sp_text,
            format!("SP {} / {}", hero.sp, hero.max_sp).as_str().into(),
        );
        let hp_pct = ((hero.hp as f32 / hero.max_hp as f32) * 100.0).clamp(0.0, 100.0);
        let sp_pct = ((hero.sp as f32 / hero.max_sp as f32) * 100.0).clamp(0.0, 100.0);
        let _ = self.store.set(self.paths.hero_hp_bar, percent(hp_pct));
        let _ = self.store.set(self.paths.hero_sp_bar, percent(sp_pct));
        let _ = self.store.set(
            self.paths.footer_quote,
            hero.menu_quotes[self.menu_idx].into(),
        );
        for i in 0..4 {
            let _ = self
                .store
                .set(self.paths.hero_active[i], UiValue::Bool(self.hero_idx == i));
        }

        let eq = hero.equips[hero.equipped_idx];
        let equipped_stats = effective_stats(hero, &eq);
        for (i, v) in equipped_stats.into_iter().enumerate() {
            let _ = self.store.set(self.paths.stat_val[i], v.to_string().into());
            let _ = self.store.set(
                self.paths.stat_bar[i],
                percent(v as f32 * 100.0 / MAX_STAT as f32),
            );
        }

        // Sub-screen rows & labels
        let sub_idx = match self.screen {
            Screen::SubMenu(i) => i,
            _ => self.menu_idx,
        };
        let _ = self
            .store
            .set(self.paths.sub_is_equip, UiValue::Bool(sub_idx == 0));
        let _ = self
            .store
            .set(self.paths.sub_is_skills, UiValue::Bool(sub_idx == 1));
        let _ = self
            .store
            .set(self.paths.sub_is_items, UiValue::Bool(sub_idx == 2));
        let _ = self
            .store
            .set(self.paths.sub_is_status, UiValue::Bool(sub_idx == 3));
        let (cn, en) = MENU_TITLES[sub_idx.min(3)];
        let _ = self.store.set(self.paths.sub_title_cn, cn.into());
        let _ = self.store.set(self.paths.sub_title_en, en.into());
        let _ = self
            .store
            .set(self.paths.sub_notice, self.sub_notice_text.as_str().into());

        match sub_idx {
            0 => {
                let sel_eq = hero.equips[self.sub_row_idx.min(3)];
                let preview = effective_stats(hero, &sel_eq);
                let d_str = preview[0] - equipped_stats[0];
                let d_leadership = preview[1] - equipped_stats[1];
                let d_agi = preview[3] - equipped_stats[3];
                let hint = if self.sub_row_idx == hero.equipped_idx {
                    format!("当前已装备：{}（{}）", sel_eq.name, sel_eq.description())
                } else {
                    format!(
                        "换装预览：{}  |  武力 {:+}  ·  统帅 {:+}  ·  速度 {:+}  ·  智力 {:+}  ·  魅力 {:+}",
                        sel_eq.name,
                        d_str,
                        d_leadership,
                        d_agi,
                        preview[2] - equipped_stats[2],
                        preview[4] - equipped_stats[4]
                    )
                };
                let _ = self
                    .store
                    .set(self.paths.stat_delta_hint, hint.as_str().into());
                for i in 0..4 {
                    let e = hero.equips[i];
                    let _ = self.store.set(self.paths.row_name[i], e.name.into());
                    let _ = self
                        .store
                        .set(self.paths.row_meta[i], e.description().as_str().into());
                    let _ = self.store.set(self.paths.row_desc[i], e.desc.into());
                    let _ = self
                        .store
                        .set(self.paths.row_icon[i], self.assets.image(e.icon)?);
                    let _ = self.store.set(
                        self.paths.row_selected[i],
                        UiValue::Bool(self.sub_row_idx == i),
                    );
                    let _ = self.store.set(
                        self.paths.row_equipped[i],
                        UiValue::Bool(hero.equipped_idx == i),
                    );
                }
            }
            1 => {
                let sk = hero.skills[self.sub_row_idx.min(3)];
                let hint = format!(
                    "战法预览：{}（{}）",
                    sk.name,
                    hero.equips[hero.equipped_idx].skill_label(sk)
                );
                let _ = self
                    .store
                    .set(self.paths.stat_delta_hint, hint.as_str().into());
                for i in 0..4 {
                    let s = hero.skills[i];
                    let _ = self.store.set(self.paths.row_name[i], s.name.into());
                    let _ = self.store.set(
                        self.paths.row_meta[i],
                        hero.equips[hero.equipped_idx]
                            .skill_label(s)
                            .as_str()
                            .into(),
                    );
                    let _ = self.store.set(self.paths.row_desc[i], s.desc.into());
                    let _ = self
                        .store
                        .set(self.paths.row_icon[i], self.assets.image(s.icon)?);
                    let _ = self.store.set(
                        self.paths.row_selected[i],
                        UiValue::Bool(self.sub_row_idx == i),
                    );
                    let _ = self
                        .store
                        .set(self.paths.row_equipped[i], UiValue::Bool(false));
                }
            }
            2 => {
                let item = ITEMS[self.sub_row_idx.min(3)];
                let hint = format!("补给对象：{}  |  {}", hero.cn_name, item.desc);
                let _ = self
                    .store
                    .set(self.paths.stat_delta_hint, hint.as_str().into());
                for i in 0..4 {
                    let it = ITEMS[i];
                    let _ = self.store.set(self.paths.row_name[i], it.name.into());
                    let _ = self.store.set(
                        self.paths.row_meta[i],
                        format!("库存 ×{}", self.item_counts[i]).as_str().into(),
                    );
                    let _ = self.store.set(self.paths.row_desc[i], it.desc.into());
                    let _ = self
                        .store
                        .set(self.paths.row_icon[i], self.assets.image(it.icon)?);
                    let _ = self.store.set(
                        self.paths.row_selected[i],
                        UiValue::Bool(self.sub_row_idx == i),
                    );
                    let _ = self
                        .store
                        .set(self.paths.row_equipped[i], UiValue::Bool(false));
                }
            }
            _ => {}
        }
        self.projection_dirty = false;
        #[cfg(test)]
        {
            self.projection_count += 1;
        }
        Ok(true)
    }

    pub fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        let root = self.root();
        let navigation = match &event {
            InputEvent::KeyDown { stroke, .. } => {
                !stroke.modifiers.shortcut()
                    && matches!(stroke.key, KeyCode::Arrow(_) | KeyCode::Tab)
            }
            InputEvent::Navigate { .. }
            | InputEvent::GamepadAxis { .. }
            | InputEvent::GamepadNavigationHold { .. } => true,
            _ => false,
        };
        let starting_hold = matches!(
            event,
            InputEvent::GamepadNavigationHold {
                direction: Some(_),
                ..
            }
        );
        let key = match &event {
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if !stroke.modifiers.shortcut() => Some(stroke.key.clone()),
            InputEvent::GamepadButton {
                button,
                pressed: true,
                repeat: false,
                ..
            } => Some(button.clone()),
            _ => None,
        };

        let mut response = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            root,
            event,
            DispatchOptions::default(),
        );

        if starting_hold && !response.suppressed {
            // Route the first D-pad step while the press is still live. The next
            // event in the same pump may release it before a frame runs.
            let (base, store) = (&mut self.base, &mut self.store);
            self.tree.route_gamepad_navigation_before_motion(
                Duration::ZERO,
                |tree, surface, event| {
                    base.dispatch(tree, store, surface, event, DispatchOptions::default())
                },
            );
        }
        response.consumed |= self.drain_actions()?;
        if !response.ime_owned && !response.suppressed {
            if navigation {
                response.consumed |= self.sync_focused_selection(response.seat);
            }
            if !response.consumed
                && let Some(code) = key
            {
                response.consumed = self.handle_key(code);
            }
        }
        Ok(response)
    }

    fn sync_focused_selection(&mut self, seat: SeatId) -> bool {
        let Some(label) = self
            .tree
            .focused_for_seat(seat)
            .and_then(|node| self.tree.authored_semantics(node))
            .and_then(|semantics| semantics.label.as_deref())
        else {
            return false;
        };
        // The row buttons expose the labels from these same menu and row projections.
        match self.screen {
            Screen::Opening | Screen::MainMenu => {
                let Some(index) = MENU_TITLES.iter().position(|&(title, _)| title == label) else {
                    return false;
                };
                self.select_menu(index);
            }
            Screen::SubMenu(0..=2) => {
                let Some(index) = self.paths.row_name.iter().position(|&path| {
                    self.store.get(path).and_then(UiValue::as_str) == Some(label)
                }) else {
                    return false;
                };
                self.select_sub_row(index);
            }
            _ => return false,
        }
        true
    }

    fn handle_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Character(ref c) if c.eq_ignore_ascii_case("m") => match self.screen {
                Screen::Overworld => self.start_opening(),
                _ => self.enter_overworld(),
            },
            KeyCode::Character(ref c) if c.eq_ignore_ascii_case("r") => self.start_opening(),
            KeyCode::Character(ref c) if c.eq_ignore_ascii_case("s") => self.toggle_slow_mo(),
            KeyCode::Character(ref c) if c == "1" => self.select_hero(0),
            KeyCode::Character(ref c) if c == "2" => self.select_hero(1),
            KeyCode::Character(ref c) if c == "3" => self.select_hero(2),
            KeyCode::Character(ref c) if c == "4" => self.select_hero(3),
            KeyCode::Character(ref c) if c.eq_ignore_ascii_case("q") => {
                self.select_hero((self.hero_idx + 3) % 4);
            }
            KeyCode::Character(ref c) if c.eq_ignore_ascii_case("e") => {
                self.select_hero((self.hero_idx + 1) % 4);
            }
            KeyCode::Arrow(NavDirection::Up) => match self.screen {
                Screen::Opening | Screen::MainMenu => self.select_menu((self.menu_idx + 3) % 4),
                Screen::SubMenu(0..=2) => self.select_sub_row((self.sub_row_idx + 3) % 4),
                _ => {}
            },
            KeyCode::Arrow(NavDirection::Down) => match self.screen {
                Screen::Opening | Screen::MainMenu => self.select_menu((self.menu_idx + 1) % 4),
                Screen::SubMenu(0..=2) => self.select_sub_row((self.sub_row_idx + 1) % 4),
                _ => {}
            },
            KeyCode::GamepadStart | KeyCode::Enter | KeyCode::Space | KeyCode::GamepadSouth => {
                match self.screen {
                    Screen::Overworld => self.start_opening(),
                    Screen::Opening => self.enter_main_menu_settled(),
                    Screen::MainMenu => self.open_subscreen(self.menu_idx),
                    Screen::SubMenu(_) => self.confirm_subscreen(),
                }
            }
            KeyCode::Escape | KeyCode::Backspace | KeyCode::GamepadEast => match self.screen {
                Screen::SubMenu(_) => self.enter_main_menu_settled(),
                Screen::MainMenu | Screen::Opening => self.enter_overworld(),
                Screen::Overworld => {}
            },
            _ => return false,
        }
        true
    }

    pub fn accessibility_action(
        &mut self,
        bridge: &fret_a11y::Accessibility,
        request: accesskit::ActionRequest,
    ) -> Result<()> {
        let root = self.root();
        let action = request.action;
        match bridge.action(&mut self.tree, request) {
            fret_a11y::ActionResult::Widget(request) => {
                self.base.dispatch_semantic(
                    &mut self.tree,
                    &mut self.store,
                    root,
                    SeatId::PRIMARY,
                    request,
                );
            }
            fret_a11y::ActionResult::Handled if action == accesskit::Action::Focus => {
                self.sync_focused_selection(SeatId::PRIMARY);
            }
            _ => {}
        }
        self.drain_actions().map(|_| ())
    }

    fn surface_runtime(&mut self) -> UiSurfaceRuntime<'_> {
        let frame = SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.text,
            paint_cache: &mut self.paint,
            draw_list: &mut self.list,
        };
        UiSurfaceRuntime::new(frame, &mut self.base)
    }

    fn drain_actions(&mut self) -> Result<bool> {
        let batch = self.store.publish_frame(&mut self.tree, [])?;
        let emitted = !batch.actions().is_empty();
        self.base.settle_bundle_edits(
            &mut self.tree,
            &mut self.store,
            &self.mount,
            batch.settlements(),
        );
        let (_, actions, confirmations, _) = batch.into_parts();
        for request in confirmations {
            self.store.resolve_confirmation(&self.tree, request, false);
        }
        for item in actions {
            let UiAction::Trigger { action, .. } = item.action else {
                continue;
            };
            match self.store.action_interner().resolve(action) {
                Some("tk.open_menu") | Some("tk.replay_opening") => self.start_opening(),
                Some("tk.close_menu") => self.enter_overworld(),
                Some("tk.toggle_slowmo") => self.toggle_slow_mo(),
                Some("tk.back_to_main") => self.enter_main_menu_settled(),
                Some("tk.menu.0") => {
                    if self.menu_idx == 0 && self.screen == Screen::MainMenu {
                        self.open_subscreen(0);
                    } else {
                        self.select_menu(0);
                    }
                }
                Some("tk.menu.1") => {
                    if self.menu_idx == 1 && self.screen == Screen::MainMenu {
                        self.open_subscreen(1);
                    } else {
                        self.select_menu(1);
                    }
                }
                Some("tk.menu.2") => {
                    if self.menu_idx == 2 && self.screen == Screen::MainMenu {
                        self.open_subscreen(2);
                    } else {
                        self.select_menu(2);
                    }
                }
                Some("tk.menu.3") => {
                    if self.menu_idx == 3 && self.screen == Screen::MainMenu {
                        self.open_subscreen(3);
                    } else {
                        self.select_menu(3);
                    }
                }
                Some("tk.hero.0") => self.select_hero(0),
                Some("tk.hero.1") => self.select_hero(1),
                Some("tk.hero.2") => self.select_hero(2),
                Some("tk.hero.3") => self.select_hero(3),
                Some("tk.sub.0") => {
                    self.select_sub_row(0);
                    self.confirm_subscreen();
                }
                Some("tk.sub.1") => {
                    self.select_sub_row(1);
                    self.confirm_subscreen();
                }
                Some("tk.sub.2") => {
                    self.select_sub_row(2);
                    self.confirm_subscreen();
                }
                Some("tk.sub.3") => {
                    self.select_sub_row(3);
                    self.confirm_subscreen();
                }
                Some("tk.sub.confirm") => self.confirm_subscreen(),
                _ => {}
            }
        }
        Ok(emitted)
    }

    fn flush(&mut self) -> Result<()> {
        self.base
            .flush_bundle(&mut self.tree, &mut self.store, &mut self.mount)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use fret_core::KeyStroke;
    use fret_render::DrawCmd;

    use super::*;

    const SURFACE: UiSurface = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.0,
    };

    fn press(showcase: &mut Showcase, key: KeyCode) -> Result<()> {
        let stroke = KeyStroke::logical(key, Default::default());
        assert!(
            showcase
                .dispatch(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false
                })?
                .consumed
        );
        showcase.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: true,
        })?;
        showcase.dispatch(InputEvent::KeyUp { stroke })?;
        Ok(())
    }

    fn named_button(tree: &UiTree, node: NodeId, label: &str) -> Option<NodeId> {
        if tree
            .authored_semantics(node)
            .and_then(|semantics| semantics.label.as_deref())
            == Some(label)
        {
            Some(node)
        } else {
            tree.children(node)
                .iter()
                .find_map(|&child| named_button(tree, child, label))
        }
    }

    fn move_focus(showcase: &mut Showcase, direction: NavDirection) -> Result<()> {
        let stroke = KeyStroke::logical(KeyCode::Arrow(direction), Default::default());
        assert!(
            showcase
                .dispatch(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                })?
                .consumed
        );
        showcase.dispatch(InputEvent::KeyUp { stroke })?;
        Ok(())
    }

    #[test]
    fn flagship_live_click_and_gamepad_at_minimum_size() -> Result<()> {
        use fret_core::{PointerButton, PointerId, input::PointerPhase};
        let screen = UiSurface::Offscreen {
            width: 960.0,
            height: 540.0,
            scale_factor: 1.0,
        };
        let mut showcase = Showcase::new()?;
        showcase.enter_overworld();
        showcase.advance(screen, Duration::ZERO)?;
        let open = showcase
            .tree
            .find_by_key(showcase.root(), "overworld-open")
            .unwrap();
        let stroke = KeyStroke::logical(KeyCode::Tab, Default::default());
        showcase.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        })?;
        showcase.dispatch(InputEvent::KeyUp { stroke })?;
        assert_eq!(showcase.tree.focused(), Some(open));
        assert!(
            showcase
                .tree
                .pseudo_state(open)
                .contains(fret_core::PseudoState::FOCUS_VISIBLE)
        );
        showcase.enter_main_menu_settled();
        showcase.advance(screen, Duration::ZERO)?;
        let root = showcase.root();
        let buttons =
            MENU_TITLES.map(|(label, _)| named_button(&showcase.tree, root, label).unwrap());
        for [a, b] in buttons.windows(2).map(|pair| [pair[0], pair[1]]) {
            let a = showcase.tree.visual_bounds(a).unwrap();
            let b = showcase.tree.visual_bounds(b).unwrap();
            assert!(a.y + a.height <= b.y, "menu hitboxes overlap: {a:?}, {b:?}");
        }
        press(&mut showcase, KeyCode::Tab)?;
        for node in buttons {
            assert!(showcase.tree.set_accessibility_focus(root, node));
            assert!(
                showcase
                    .tree
                    .pseudo_state(node)
                    .contains(fret_core::PseudoState::FOCUS_VISIBLE)
            );
        }
        showcase.select_menu(0);
        showcase.advance(screen, Duration::ZERO)?;
        let button =
            named_button(&showcase.tree, showcase.root(), "兵装").ok_or("equipment button")?;
        let bounds = showcase
            .tree
            .visual_bounds(button)
            .ok_or("equipment has no bounds")?;
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            showcase.dispatch(phase.at(PointerId::Mouse, point))?;
        }
        assert_eq!(showcase.screen, Screen::SubMenu(0));
        showcase.advance(screen, Duration::from_millis(16))?;
        ux_smoke::assert_no_origin_ghost_buttons(&showcase.tree);
        press(&mut showcase, KeyCode::Tab)?;
        let confirm = showcase.tree.find_by_key(root, "sub-confirm").unwrap();
        assert!(showcase.tree.set_accessibility_focus(root, confirm));
        assert!(
            showcase
                .tree
                .pseudo_state(confirm)
                .contains(fret_core::PseudoState::FOCUS_VISIBLE)
        );
        let button = |button, pressed| InputEvent::GamepadButton {
            seat: SeatId::PRIMARY,
            button,
            pressed,
            repeat: false,
        };
        showcase.dispatch(button(KeyCode::GamepadEast, true))?;
        showcase.dispatch(button(KeyCode::GamepadEast, false))?;
        assert_eq!(showcase.screen, Screen::MainMenu);
        showcase.advance(screen, Duration::from_millis(16))?;
        let [equipment, skills, items, _] =
            MENU_TITLES.map(|(label, _)| named_button(&showcase.tree, root, label).unwrap());
        assert!(showcase.tree.set_focus_in(root, equipment));
        let stick = |value| InputEvent::GamepadAxis {
            seat: SeatId::PRIMARY,
            axis: fret_core::input::GamepadAxis::LeftStickY,
            value,
        };
        showcase.dispatch(stick(1.0))?;
        showcase.advance(screen, Duration::from_millis(16))?;
        assert_eq!(showcase.tree.focused(), Some(skills));
        assert_eq!(showcase.menu_idx, 1);
        assert_eq!(
            showcase
                .store
                .get(showcase.paths.footer_quote)
                .and_then(UiValue::as_str),
            Some(showcase.roster[0].menu_quotes[1])
        );
        showcase.dispatch(stick(0.0))?;
        let hold = |direction| InputEvent::GamepadNavigationHold {
            seat: SeatId::PRIMARY,
            direction,
        };
        showcase.dispatch(hold(Some(NavDirection::Down)))?;
        showcase.dispatch(hold(None))?;
        showcase.advance(screen, Duration::from_millis(16))?;
        assert_eq!(showcase.tree.focused(), Some(items));
        assert_eq!(showcase.menu_idx, 2);
        assert_eq!(
            showcase
                .store
                .get(showcase.paths.footer_quote)
                .and_then(UiValue::as_str),
            Some(showcase.roster[0].menu_quotes[2])
        );
        showcase.dispatch(button(KeyCode::GamepadSouth, true))?;
        showcase.dispatch(button(KeyCode::GamepadSouth, false))?;
        assert_eq!(showcase.screen, Screen::SubMenu(2));
        Ok(())
    }

    #[test]
    fn reduced_motion_reopens_settled_and_equipment_discount_matches_the_debit() -> Result<()> {
        let mut app = Showcase::new()?;
        app.tree.set_reduced_motion(true);
        for _ in 0..2 {
            app.enter_overworld();
            app.start_opening();
            assert!(app.screen == Screen::MainMenu);
        }
        app.select_hero(2);
        app.open_subscreen(0);
        app.select_sub_row(1);
        app.confirm_subscreen();
        app.open_subscreen(1);
        app.select_sub_row(0);
        let hero = &app.roster[2];
        let equipment = hero.equips[hero.equipped_idx];
        let skill = hero.skills[0];
        let cost = (skill.sp_cost * 85 + 50) / 100;
        assert!(equipment.description().contains("15%"));
        assert!(
            equipment
                .skill_label(skill)
                .starts_with(&format!("SP {cost} ·"))
        );
        let before = hero.sp;
        app.confirm_subscreen();
        assert_eq!(app.roster[2].sp, before - cost);
        Ok(())
    }

    #[test]
    fn equipment_preview_matches_the_applied_stats() -> Result<()> {
        let mut showcase = Showcase::new()?;
        showcase.open_subscreen(0);
        let stats = |showcase: &Showcase| {
            showcase.paths.stat_val.map(|path| {
                showcase
                    .store
                    .get(path)
                    .and_then(UiValue::as_str)
                    .unwrap()
                    .parse::<i32>()
                    .unwrap()
            })
        };
        showcase.advance(SURFACE, Duration::ZERO)?;
        for (item, expected) in [(2, [-6, 0, 0, 8, 0]), (3, [-20, 14, 0, -16, 0])] {
            let before = stats(&showcase);
            showcase.select_sub_row(item);
            showcase.advance(SURFACE, Duration::ZERO)?;
            let hint = showcase
                .store
                .get(showcase.paths.stat_delta_hint)
                .and_then(UiValue::as_str)
                .unwrap();
            assert!(
                hint.contains(&format!(
                    "武力 {:+}  ·  统帅 {:+}  ·  速度 {:+}",
                    expected[0], expected[1], expected[3]
                )),
                "{hint}"
            );
            showcase.confirm_subscreen();
            showcase.advance(SURFACE, Duration::ZERO)?;
            let after = stats(&showcase);
            assert_eq!(
                std::array::from_fn(|index| after[index] - before[index]),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn arrow_focus_updates_the_highlight_and_preview_before_activation() -> Result<()> {
        let mut showcase = Showcase::new()?;
        showcase.enter_main_menu_settled();
        showcase.advance(SURFACE, Duration::ZERO)?;
        let root = showcase.root();
        let equipment = named_button(&showcase.tree, root, "兵装").ok_or("equipment button")?;
        let skills = named_button(&showcase.tree, root, "战法").ok_or("skills button")?;
        assert!(showcase.tree.set_focus_in(root, equipment));
        move_focus(&mut showcase, NavDirection::Down)?;
        assert_eq!(showcase.tree.focused(), Some(skills));
        assert_eq!(showcase.menu_idx, 1);
        showcase.advance(SURFACE, Duration::ZERO)?;
        assert_eq!(
            showcase.store.get(showcase.paths.is_sel[1]),
            Some(&true.into())
        );
        press(&mut showcase, KeyCode::Enter)?;
        assert_eq!(showcase.screen, Screen::SubMenu(1));

        for key in [KeyCode::Enter, KeyCode::Space] {
            for screen in [1, 2] {
                showcase.open_subscreen(screen);
                showcase.item_counts = [2; 4];
                let hero = &mut showcase.roster[0];
                let initial_sp = if screen == 1 { hero.max_sp } else { 0 };
                hero.sp = initial_sp;
                let (labels, preview, expected_sp, expected_counts) = if screen == 1 {
                    let skill = hero.skills[1];
                    (
                        [hero.skills[0].name, skill.name],
                        format!(
                            "战法预览：{}（{}）",
                            skill.name,
                            hero.equips[hero.equipped_idx].skill_label(skill)
                        ),
                        initial_sp - skill.sp_cost,
                        [2; 4],
                    )
                } else {
                    (
                        [ITEMS[0].name, ITEMS[1].name],
                        format!("补给对象：{}  |  {}", hero.cn_name, ITEMS[1].desc),
                        ITEMS[1].sp_heal.min(hero.max_sp),
                        [2, 1, 2, 2],
                    )
                };
                showcase.advance(SURFACE, Duration::ZERO)?;
                let first = named_button(&showcase.tree, root, labels[0]).ok_or("first row")?;
                let second = named_button(&showcase.tree, root, labels[1]).ok_or("second row")?;
                assert!(showcase.tree.set_focus_in(root, first));
                move_focus(&mut showcase, NavDirection::Down)?;
                assert_eq!(showcase.tree.focused(), Some(second));
                assert_eq!(showcase.sub_row_idx, 1);
                move_focus(&mut showcase, NavDirection::Up)?;
                assert_eq!(showcase.tree.focused(), Some(first));
                assert_eq!(showcase.sub_row_idx, 0);
                move_focus(&mut showcase, NavDirection::Down)?;
                showcase.advance(SURFACE, Duration::ZERO)?;
                assert_eq!(showcase.tree.focused(), Some(second));
                for (i, path) in showcase.paths.row_selected.into_iter().enumerate() {
                    assert_eq!(showcase.store.get(path), Some(&(i == 1).into()));
                }
                assert_eq!(
                    showcase
                        .store
                        .get(showcase.paths.stat_delta_hint)
                        .and_then(UiValue::as_str),
                    Some(preview.as_str())
                );
                assert_eq!(showcase.item_counts, [2; 4]);
                assert_eq!(showcase.roster[0].sp, initial_sp);
                press(&mut showcase, key.clone())?;
                assert_eq!(showcase.tree.focused(), Some(second));
                assert_eq!(showcase.sub_row_idx, 1);
                assert_eq!(showcase.item_counts, expected_counts);
                assert_eq!(showcase.roster[0].sp, expected_sp);
            }
        }
        Ok(())
    }

    #[test]
    fn focused_subscreen_buttons_own_enter_and_space() -> Result<()> {
        let mut showcase = Showcase::new()?;
        for key in [KeyCode::Enter, KeyCode::Space] {
            for screen in [1, 2] {
                showcase.open_subscreen(screen);
                showcase.item_counts[0] = 2;
                showcase.roster[0].sp = showcase.roster[0].max_sp;
                showcase.advance(SURFACE, Duration::ZERO)?;
                let initial_sp = showcase.roster[0].sp;
                let cost = showcase.roster[0].skills[0].sp_cost;
                let node = showcase
                    .tree
                    .find_by_key(showcase.root(), "sub-confirm")
                    .ok_or("missing confirm button")?;
                assert!(showcase.tree.set_focus_in(showcase.root(), node));
                press(&mut showcase, key.clone())?;
                assert_eq!(
                    showcase.item_counts[0],
                    if screen == 2 { 1 } else { 2 },
                    "{key:?}, screen {screen}"
                );
                assert_eq!(
                    showcase.roster[0].sp,
                    if screen == 1 {
                        initial_sp - cost
                    } else {
                        initial_sp
                    }
                );

                let inventory = showcase.item_counts;
                let sp = showcase.roster[0].sp;
                let back = showcase
                    .tree
                    .find_by_key(showcase.root(), "sub-back")
                    .ok_or("missing Back button")?;
                assert!(showcase.tree.set_focus_in(showcase.root(), back));
                press(&mut showcase, key.clone())?;
                assert_eq!(showcase.screen, Screen::MainMenu);
                assert_eq!(showcase.item_counts, inventory);
                assert_eq!(showcase.roster[0].sp, sp);
            }
        }
        showcase.open_subscreen(2);
        showcase.item_counts[0] = 2;
        showcase.advance(SURFACE, Duration::ZERO)?;
        showcase.tree.set_focus(None);
        press(&mut showcase, KeyCode::Enter)?;
        assert_eq!(
            showcase.item_counts[0], 1,
            "global fallback with no focused button"
        );
        Ok(())
    }

    #[test]
    fn idle_ticks_park_without_reprojecting_and_skill_motion_wakes_then_parks() -> Result<()> {
        let mut showcase = Showcase::new()?;
        showcase.open_subscreen(1);
        showcase.advance(SURFACE, Duration::ZERO)?;
        let projections = showcase.projection_count;
        let rev = showcase.store.value_revision();
        let shader_time = showcase.elapsed;
        let tick = Duration::from_millis(16);
        for _ in 0..8 {
            assert_eq!(showcase.wake_demand(), WakeDemand::Parked);
            showcase.advance(SURFACE, tick)?;
            assert_eq!(showcase.projection_count, projections);
            assert_eq!(showcase.store.value_revision(), rev);
            assert_eq!(showcase.elapsed, shader_time);
        }
        let allocations = allocation_counter::measure(|| assert!(!showcase.sync_store().unwrap()));
        assert_eq!(allocations.count_total, 0);

        showcase.tree.set_focus(None);
        let sp = showcase.roster[0].sp;
        press(&mut showcase, KeyCode::Enter)?;
        assert!(showcase.roster[0].sp < sp);
        assert_eq!(showcase.wake_demand(), WakeDemand::ContinuousFrame);
        for _ in 0..50 {
            showcase.advance(SURFACE, tick)?;
        }
        assert_eq!(showcase.skill_burst_t, 0.0);
        assert_eq!(showcase.wake_demand(), WakeDemand::Parked);
        assert_eq!(showcase.projection_count, projections + 1);
        assert_eq!(
            showcase
                .store
                .get(showcase.paths.hero_sp_text)
                .and_then(UiValue::as_str),
            Some(
                format!(
                    "SP {} / {}",
                    showcase.roster[0].sp, showcase.roster[0].max_sp
                )
                .as_str()
            )
        );
        showcase.enter_main_menu_settled();
        showcase.advance(SURFACE, tick)?;
        assert_eq!(showcase.wake_demand(), WakeDemand::ContinuousFrame);
        let allocations = allocation_counter::measure(|| assert!(!showcase.sync_store().unwrap()));
        assert_eq!(allocations.count_total, 0);
        Ok(())
    }

    #[test]
    fn verified_assets_follow_the_selected_hero_offscreen() -> Result<()> {
        let surface = UiSurface::Offscreen {
            width: SIZE[0] as f32,
            height: SIZE[1] as f32,
            scale_factor: 1.0,
        };
        let mut showcase = Showcase::new()?;
        showcase.enter_main_menu_settled();
        showcase.advance(surface, Duration::ZERO)?;
        assert!(
            showcase
                .list
                .commands()
                .iter()
                .any(|command| matches!(command, DrawCmd::RenderSlot { id: STAGE_SLOT, .. }))
        );
        assert!(showcase.list.commands().iter().any(
            |command| matches!(command, DrawCmd::Sprite { texture, .. } if *texture == art::TEX_AVATAR_ZY)
        ));

        showcase.select_hero(1);
        showcase.open_subscreen(0);
        showcase.advance(surface, Duration::ZERO)?;
        assert!(showcase.list.commands().iter().any(
            |command| matches!(command, DrawCmd::Sprite { texture, .. } if *texture == art::TEX_LU_BU_INSPECT)
        ));
        assert_eq!(
            showcase.store.get(showcase.paths.hero_hp_bar),
            Some(&percent(
                100.0 * showcase.roster[1].hp as f32 / showcase.roster[1].max_hp as f32
            )),
        );
        Ok(())
    }
}
