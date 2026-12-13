use fret_core::NodeId;
use smol_str::SmolStr;

/// A descriptor-approved secondary relationship. Nodes retain their primary owners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorAttachment {
    /// Node owning the decorator behavior.
    pub decorator: NodeId,
    /// Node owning the primary interaction.
    pub primary: NodeId,
    /// Exclusive secondary route claimed by the decorator, when applicable.
    pub route: Option<SmolStr>,
}
