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
        let current = tree
            .node_theme_context(self.node)
            .map_or(self.theme_context, |ctx| ctx.0);
        let patch = themes
            .last()
            .and_then(|key| pools.themes.get(key)?.patch_id);
        let context = if themes == self.themes && current == patch.unwrap_or(0) {
            ThemeContextId(current.wrapping_add(1).max(1))
        } else if themes.len() == 1
            && let Some(id) = patch
            && id != current
        {
            ThemeContextId(id)
        } else {
            let mut next = current.wrapping_add(1).max(1);
            while next == current
                || themes
                    .iter()
                    .any(|key| pools.themes.get(key).and_then(|theme| theme.patch_id) == Some(next))
            {
                next = next.wrapping_add(1).max(1);
            }
            ThemeContextId(next)
        };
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
