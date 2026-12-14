use crate::{BlueprintError, Diagnostic};
use fret_core::{
    NodeId, NodeKind, NodeStyle, PointerFilter, TreeError, TreeId, UiTree,
    behaviors::{Layer, LayerKind},
    layout::{EdgeInsets, Length},
    semantics::{SemanticsFlags, SemanticsNode},
    text::{TextDirection, TextStyle},
};
use fret_render::Color;

#[derive(Debug, Default)]
pub(super) struct ErrorBanner {
    visible: Option<VisibleBanner>,
}

#[derive(Debug)]
struct VisibleBanner {
    tree: TreeId,
    node: NodeId,
    diagnostic: Option<Diagnostic>,
}

impl ErrorBanner {
    pub(super) fn diagnostic(&self) -> Option<&Diagnostic> {
        self.visible
            .as_ref()
            .and_then(|banner| banner.diagnostic.as_ref())
    }

    pub(super) fn publish(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        error: &BlueprintError,
    ) -> Result<(), TreeError> {
        let diagnostic = error.diagnostics.first();
        let text = diagnostic.map_or_else(
            || format!("Hot reload failed\n{error}"),
            |diagnostic| format!("Hot reload failed\n{diagnostic}"),
        );
        if let Some(banner) = &mut self.visible {
            if banner.tree != tree.id() {
                return Err(TreeError::InvalidLayer);
            }
            if tree.layer_surface(banner.node) == Some(surface) {
                tree.node_mut(banner.node)?.set_text(text)?;
                banner.diagnostic = diagnostic.cloned();
                return Ok(());
            }
            self.clear(tree);
        }

        let node = tree.spawn(
            NodeKind::Text(text.into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.padding = EdgeInsets::all(Length::Px(12.0));
                style.background = Color::from_srgb8(108, 25, 36, 255);
                style.text_color = Color::WHITE;
                style.pointer_filter = PointerFilter::IgnoreTree;
            }),
        );
        let result = (|| {
            let mut banner = tree.node_mut(node)?;
            banner.set_semantics(Some(SemanticsNode::default().with(|semantics| {
                semantics.flags = SemanticsFlags::DEBUG_OVERLAY;
            })))?;
            banner.set_text_style(Some(TextStyle::default().with(|style| {
                style.direction = TextDirection::Ltr;
            })))?;
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                surface,
                Layer::new(node, LayerKind::Persistent),
            ))
        })();
        if result.is_err() {
            let _ = tree.remove_subtree(node);
        } else {
            self.visible = Some(VisibleBanner {
                tree: tree.id(),
                node,
                diagnostic: diagnostic.cloned(),
            });
        }
        result.map(|_| ())
    }

    pub(super) fn clear(&mut self, tree: &mut UiTree) {
        if let Some(banner) = self.visible.take_if(|banner| banner.tree == tree.id()) {
            let _ = tree.remove_subtree(banner.node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_renders_diagnostic_message_excerpt_and_suggestion_once() {
        let error =
            crate::parse_blueprint("@fret(1)\nexport component Main() { row(min_w: 24dp) }\n")
                .unwrap_err();
        let diagnostic = &error.diagnostics[0];
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut banner = ErrorBanner::default();
        for _ in 0..2 {
            banner.publish(&mut tree, surface, &error).unwrap();
            let node = banner.visible.as_ref().unwrap().node;
            let Some(NodeKind::Text(text)) = tree.kind(node) else {
                panic!("expected a text banner");
            };
            assert!(text.starts_with("Hot reload failed\n"));
            for excerpt in [
                diagnostic.message.as_str(),
                diagnostic.snippet.as_str(),
                "use `w: clamp(min, preferred, max)` instead",
            ] {
                assert_eq!(text.matches(excerpt).count(), 1, "{text}");
            }
            assert_eq!(banner.diagnostic(), Some(diagnostic));
        }
    }
}
