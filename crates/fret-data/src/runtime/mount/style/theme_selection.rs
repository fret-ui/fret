use fret_core::{UiTree, runtime::ThemeContextId};
use smallvec::SmallVec;

use super::super::{BundleError, Retained, ThemeScopeDiff, pools::Pools, rom};

impl Retained {
    pub(in crate::runtime::mount) fn publish_theme_selection(
        &mut self,
        themes: SmallVec<[u64; 4]>,
        pools: &Pools,
        previous_coverage: [u64; 4],
        tree: &mut UiTree,
    ) -> Result<(), BundleError> {
        let scope = self.theme_scope.ok_or(rom::INVALID)?;
        let coverage = pools.theme_coverage(&themes);
        let contrast = pools.theme_contrast(&themes);
        if themes == self.themes
            && coverage == previous_coverage
            && tree.theme_contrast_sources(scope) == contrast
        {
            return Ok(());
        }
        let context = ThemeContextId(self.theme_context.wrapping_add(1).max(1));
        let mut diff = ThemeScopeDiff::default();
        for name in themes.iter().chain(&self.themes) {
            if let Some(theme) = pools.themes.get(name) {
                theme.include_diff(&mut diff);
            }
        }
        tree.update_theme_selection(scope, context, coverage, contrast, diff);
        self.theme_context = context.0;
        self.themes = themes;
        Ok(())
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use crate::{
        DataStore, SurfaceEnvironment, UiValue,
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_core::{
        UiTree,
        layout::{LayoutPass, Length, ViewportMetrics},
        runtime::LayoutNodeFlags,
    };
    use fret_render::Color;

    #[test]
    fn color_only_contrast_changes_relayout_inactive_guards_and_preserve_host_reads() {
        let bundle = FretBundle::compile_single_module(
            r##"@fret(1)
tokens Palette { ink: Color = #000 }
tokens Density { ink: Color = #000 }
export theme high_contrast for Palette @high_contrast { ink = #fff }
theme normal for Palette { ink = #fff }
theme dense for Density { ink = #333 }
extern readonly enabled: Bool
skin Outline { when .high_contrast { border_width: 2px } }
skin Nested { when .hover { when .high_contrast { pad: 4px } } }
export component App() {
    col &root @theme(apply: [enabled ? high_contrast : normal, normal]) {
        col &inner(w: 100px, h: 40px, skin: Outline) @theme(apply: dense) {
            frame &content(w: .fill, h: 10px)
            text &label("123", font_size: 12px) {
                when .high_contrast { font_size: 18px }
            }
        }
        frame &nested(skin: Nested)
        frame &probe(bg: #000) { when .high_contrast && !$env.prefers_high_contrast { bg: #fff } }
        frame &masked(bg: #000) @theme(apply: normal) { when .high_contrast { bg: #fff } }
    }
}
"##,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let enabled = store.path("enabled");
        assert!(store.set(enabled, UiValue::Bool(false)));
        let viewport = ViewportMetrics::new([240.0, 160.0]);
        let mut env = SurfaceEnvironment::new(viewport, 1.0, 1.0);
        let mut mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[enabled])
                    .with_environment(env),
            )
            .unwrap();
        let [root, inner, content, label, probe, masked] =
            ["root", "inner", "content", "label", "probe", "masked"]
                .map(|name| mount.named_node(name).unwrap());
        for id in [root, inner, label, mount.named_node("nested").unwrap()] {
            assert!(
                tree.node_layout_flags(id)
                    .contains(LayoutNodeFlags::SUBTREE_USES_THEME_GEOM)
            );
        }
        for (local, host) in [
            (false, false),
            (true, false),
            (false, false),
            (false, true),
            (true, true),
            (true, false),
        ] {
            let _ = store.set(enabled, UiValue::Bool(local));
            env.high_contrast = host;
            mount.set_surface_environment(env);
            mount.flush(&mut tree, &mut store).unwrap();
            tree.layout(LayoutPass::new(viewport));
            assert_eq!(
                tree.local_bounds(content).unwrap().width,
                if local || host { 96.0 } else { 100.0 }
            );
            assert_eq!(
                tree.effective_font_size(label),
                Some(Length::Px(if local || host { 18.0 } else { 12.0 }))
            );
            assert_eq!(
                tree.style(probe).unwrap().background,
                if local && !host {
                    Color::WHITE
                } else {
                    Color::BLACK
                }
            );
            assert_eq!(
                tree.style(masked).unwrap().background,
                if host { Color::WHITE } else { Color::BLACK }
            );
        }
    }
}
