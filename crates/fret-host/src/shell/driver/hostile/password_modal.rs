use fret_base::BaseRuntime;
use fret_core::{
    NodeId, UiTree,
    behaviors::{Layer, LayerKind},
    text::TextLayoutCache,
};
use fret_data::{DataStore, parse_blueprint};
use fret_render::UiSurface;

use super::HostedSurface;

pub(super) const SIZE: [u32; 2] = [320, 128];
pub(super) const SURFACE: UiSurface = UiSurface::ScreenOverlay {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.0,
};
pub(super) const WIDTHS: [&str; 2] = ["1fr", "148dp"];

pub(super) fn modal_fixture(width: &str) -> (HostedSurface, TextLayoutCache, [NodeId; 6]) {
    let source = r##"
@fret(1)
export component Main() {
    state public_text: String = "PUBLIC"
    state password: String = ""

    col &panel(key: "panel", w: .fill, h: .fill, bg: #172438) {
        text_input(key: "public", value <=> public_text, w: 140dp, h: 32dp, color: #ffffff)
        form(w: .fill) {
            field(key: "field", required: true, w: .fill, gap: 6dp) {
                row(w: .fill, gap: 6dp) {
                    text_input(
                        key: "password",
                        value <=> password,
                        secret: true,
                        placeholder: "Password",
                        clear_on_escape: true,
                        w: WIDTH,
                        h: 32dp,
                        pad_x: 6dp,
                        overflow: .clip,
                        color: #ffffff,
                        bg: #334862,
                    ) @wire(headless::Field::Input) as part input
                    text("", key: "error") @wire(headless::Field::Error) as part error
                    button(key: "sibling", w: 40dp, h: 32dp, bg: #40ad98)
                }
            }
        }
    }
}
"##
    .replace("WIDTH", width);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, base, mount.root());
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let [panel, field, password, sibling, public, error] =
        ["panel", "field", "password", "sibling", "public", "error"]
            .map(|key| ui.tree.find_by_key(ui.root, key).unwrap());
    ui.tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            ui.root,
            Layer::new(panel, LayerKind::Modal).with(|layer| layer.dismiss_on_escape = true),
        ))
        .unwrap();
    ui.layout(SURFACE, &mut text).unwrap();
    assert!(ui.tree.set_focus_in(ui.root, password));
    (ui, text, [panel, field, password, sibling, public, error])
}

pub(super) fn settle(ui: &mut HostedSurface, text: &mut TextLayoutCache) {
    ui.flush_with_mount_deltas(text, [], |_, _, _, _| {})
        .unwrap();
    ui.layout(SURFACE, text).unwrap();
}
