//! Optional GPU contact sheets built from the same mounts as the conformance checks.
use fret_test::{
    FretTester,
    golden::{GoldenRenderer, RgbaImage},
};

#[derive(Default)]
pub(crate) struct Sheet {
    renderer: Option<GoldenRenderer>,
    panels: Vec<RgbaImage>,
}
impl Sheet {
    pub(crate) fn push(&mut self, ui: &mut FretTester) {
        if std::env::var_os("FRET_MATRIX_DIR").is_none() {
            return;
        }
        ui.pump(std::time::Duration::ZERO).unwrap();
        let pixels = ui
            .viewport()
            .size()
            .map(|v| (v * ui.scale_factor()).round() as u32);
        let capture = self
            .renderer
            .get_or_insert_with(|| GoldenRenderer::new().unwrap())
            .capture(ui, pixels)
            .unwrap();
        eprintln!(
            "{:?} {} {pixels:?}",
            capture.adapter.backend, capture.adapter.name
        );
        self.panels.push(capture.image);
    }
    pub(crate) fn save(self, name: &str, cols: usize) {
        let Some(dir) = std::env::var_os("FRET_MATRIX_DIR") else {
            return;
        };
        assert!(!self.panels.is_empty());
        assert!(self.panels.len().is_multiple_of(cols));
        let [w, h] = self.panels[0].size();
        let rows = self.panels.len() / cols;
        let mut pixels = Vec::new();
        for row in self.panels.chunks_exact(cols) {
            for y in 0..h as usize {
                for panel in row {
                    assert_eq!(panel.size(), [w, h]);
                    let stride = w as usize * 4;
                    pixels.extend_from_slice(&panel.bytes()[y * stride..(y + 1) * stride]);
                }
            }
        }
        std::fs::create_dir_all(&dir).unwrap();
        RgbaImage::from_rgba8([w * cols as u32, h * rows as u32], pixels)
            .unwrap()
            .save_png(&std::path::Path::new(&dir).join(name))
            .unwrap();
    }
}
