use crate::{
    capture_gpu,
    code_editor::{CASES, mount},
    craft_harness::{contrast_ratio, pixel_luminance, required_bounds},
    package_fixtures::{part, parts},
};
use std::path::PathBuf;

#[test]
fn code_editor_gutter_has_one_unbroken_pixel() {
    for (theme, size, narrow) in CASES {
        let ui = mount(theme, size, narrow);
        let capture = capture_gpu(&ui, size).unwrap();
        let name = if narrow { "rtl-2x-narrow" } else { theme };
        eprintln!("{name} {:?}", capture.adapter);
        if let Some(path) = std::env::var_os("FRET_CODE_EDITOR_CAPTURE_DIR").map(PathBuf::from) {
            std::fs::create_dir_all(&path).unwrap();
            capture
                .image
                .save_png(&path.join(format!("code-editor-{name}.png")))
                .unwrap();
        }
        let viewport = required_bounds(&ui, part(&ui, "editor_viewport"));
        let mut rows: Vec<_> = parts(&ui, "editor_code")
            .map(|n| ui.tree.visual_bounds(n).unwrap())
            .collect();
        rows.sort_by(|a, b| a.y.total_cmp(&b.y));
        let last = rows.last().unwrap();
        let bottom = (last.y + last.height).min(viewport.y + viewport.height);
        let x = rows[0].x.round();
        let luma = |x, y| pixel_luminance(capture.pixel_at_logical([x, y]).unwrap());
        assert!(bottom - rows[0].y > 450.);
        for y in rows[0].y.ceil() as u32..bottom.floor() as u32 {
            let edge = luma(x, y as f32);
            let right = luma(x + 1., y as f32);
            assert!(
                contrast_ratio(edge, right) > 1.5
                    && contrast_ratio(edge, luma(x - 1., y as f32)) > 1.5,
                "{name} gap or wide divider at {x},{y}"
            );
        }
    }
}
