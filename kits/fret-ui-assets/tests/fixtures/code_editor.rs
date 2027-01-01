use crate::craft_harness::SceneBuilder;
use fret_core::{WakeDemand, layout::Direction};
use fret_test::FretTester;

pub const CASES: [(&str, [u32; 2], bool); 4] = [
    ("studio_dark", [1120, 760], false),
    ("studio_light", [1120, 760], false),
    ("studio_high_contrast", [1120, 760], false),
    ("studio_dark", [740, 1420], true),
];

pub fn mount(theme: &str, size: [u32; 2], narrow: bool) -> FretTester {
    mount_with_pointer(theme, size, narrow, false)
}

pub fn mount_with_pointer(theme: &str, size: [u32; 2], narrow: bool, coarse: bool) -> FretTester {
    let source=r#"@fret(1)
import { Story } from "@fret_ui/stories/studio/code_editor.fret"
import "@fret_ui/studio" as studio
export component Scene() {
    col(w: 100vw, h: 100vh, bg: $studio::StudioTokens.surface.frame) @theme(apply: studio::THEME) { Story() }
}
"#.replace("THEME",theme);
    let builder = SceneBuilder::new(&source, size)
        .direction(if narrow {
            Direction::Rtl
        } else {
            Direction::Ltr
        })
        .font_scale(if narrow { 2. } else { 1. })
        .high_contrast(theme == "studio_high_contrast");
    let mut ui = if coarse {
        builder.pointer_coarse()
    } else {
        builder
    }
    .mount();
    assert_eq!(ui.pump_until_settled().unwrap().wake(), WakeDemand::Parked);
    assert_eq!(ui.store.evaluation_faults(), Default::default());
    ui
}
