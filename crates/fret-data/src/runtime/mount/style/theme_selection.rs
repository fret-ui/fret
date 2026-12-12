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
        if themes == self.themes && coverage == previous_coverage {
            return Ok(());
        }
        let context = ThemeContextId(self.theme_context.wrapping_add(1).max(1));
        let mut diff = ThemeScopeDiff::default();
        for name in themes.iter().chain(&self.themes) {
            if let Some(theme) = pools.themes.get(name) {
                theme.include_diff(&mut diff);
            }
        }
        tree.update_theme_scope(scope, context, coverage, diff);
        self.theme_context = context.0;
        self.themes = themes;
        Ok(())
    }
}
