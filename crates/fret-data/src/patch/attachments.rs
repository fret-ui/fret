use fret_core::NodeId;
use smol_str::SmolStr;

/// A descriptor-approved secondary relationship. Nodes retain their primary owners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorAttachment {
    pub(crate) decorator: NodeId,
    pub(crate) primary: NodeId,
    pub(crate) route: Option<SmolStr>,
}

impl DecoratorAttachment {
    /// Associates a decorator with its primary node without claiming a route.
    pub const fn new(decorator: NodeId, primary: NodeId) -> Self {
        Self {
            decorator,
            primary,
            route: None,
        }
    }

    crate::macros::accessors! {
        /// Node owning the decorator behavior.
        pub [const] fn decorator(&self) -> NodeId = self.decorator;
        /// Node owning the primary interaction.
        pub [const] fn primary(&self) -> NodeId = self.primary;
        /// Exclusive secondary route claimed by the decorator, when applicable.
        pub [const] fn route(&self) -> Option<&SmolStr> = self.route.as_ref();
    }

    crate::macros::refinements! {
        fn with_route(route: Option<SmolStr>);
    }
}
