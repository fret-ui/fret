//! Semantic editor bindings for the host's seat-aware chord router.
use crate::{CommandId, EditorView, TransactionError};
use fret_core::{
    ActionId, ActionInterner, KeyBinding, KeyChord, KeyCode, KeyStroke, Keymap, ShortcutPlatform,
    ShortcutStroke,
};
/// Bindings use the host action namespace and share its timeout, focus and seat handling.
#[derive(Debug, Default)]
pub struct EditorKeymap {
    bindings: Vec<(KeyBinding, CommandId)>,
}
impl EditorKeymap {
    /// Install this context on each editor focus node with `UiTree::set_key_context`.
    pub const EDITOR_CONTEXT_TAG: &str = "fret.editor";
    /// Required focus-route tag for standard and custom editor shortcuts.
    pub fn context() -> fret_core::ContextTag {
        fret_core::ContextTag::new(Self::EDITOR_CONTEXT_TAG.into())
    }
    /// Conventional primary-modifier commands, resolved on the host platform.
    pub fn standard(ids: &mut ActionInterner) -> Self {
        let mut map = Self::default();
        for (name, key, command) in [
            ("editor.selectAll", "a", CommandId::SelectAll),
            ("editor.undo", "z", CommandId::Undo),
            ("editor.redo", "y", CommandId::Redo),
            ("editor.nextOccurrence", "d", CommandId::AddNextOccurrence),
        ] {
            let stroke = ShortcutStroke {
                stroke: KeyStroke::logical(KeyCode::Character(key.into()), Default::default()),
                primary: true,
            };
            map.bind(ids.intern(name), KeyChord::single(stroke), command);
        }
        map
    }
    /// Add or replace a shortcut before installing the map.
    pub fn bind(&mut self, action: ActionId, chord: KeyChord, command: CommandId) {
        self.bindings
            .retain(|(b, _)| b.action() != action && b.chord() != &chord);
        let b = KeyBinding::new(chord, action)
            .with_context(Some(Self::context()))
            .with_allow_in_text_input(true);
        self.bindings.push((b, command));
    }
    /// Install in the host's Plan 83 router. Multi-stroke state stays with the host seat.
    pub fn install(&self, map: &mut Keymap) {
        for (binding, _) in &self.bindings {
            map.bind_to_focus(binding.clone());
        }
    }
    /// Platform-specific shortcut label.
    pub fn label(&self, command: CommandId, platform: ShortcutPlatform) -> Option<String> {
        self.bindings
            .iter()
            .find(|(_, c)| *c == command)
            .map(|(b, _)| b.chord().label(platform))
    }
    /// Dispatch the resolved action to the attached kernel view.
    pub fn dispatch(
        &self,
        view: &mut EditorView,
        action: ActionId,
        time: u64,
    ) -> Result<bool, TransactionError> {
        view.take_last_commit_result();
        let Some((_, cmd)) = self.bindings.iter().find(|(b, _)| b.action() == action) else {
            return Ok(false);
        };
        view.execute_command(*cmd, time)
    }
}
