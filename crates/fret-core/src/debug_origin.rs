//! Optional authored provenance. A stripped mount never inserts a binding.
use crate::tree::NodeCapabilities as Caps;
use crate::{NodeId, UiTree, semantics::SourceSpan};
use std::{fmt, sync::Arc};

/// Borrowed location in the exact source revision used for compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeDebugOrigin<'a> {
    module: &'a str,
    span: SourceSpan,
    line: usize,
    column: usize,
    component: &'a str,
    handle: Option<&'a str>,
}
impl<'a> NodeDebugOrigin<'a> {
    /// Constructs a location from a source map using one-based coordinates.
    pub fn new(
        module: &'a str,
        span: SourceSpan,
        (line, column): (usize, usize),
        component: &'a str,
        handle: Option<&'a str>,
    ) -> Self {
        Self {
            module,
            span,
            line,
            column,
            component,
            handle,
        }
    }
    /// Module path relative to the source provider.
    pub fn module_path(&self) -> &'a str {
        self.module
    }
    /// One-based physical line number.
    pub fn line(&self) -> usize {
        self.line
    }
    /// One-based Unicode scalar column.
    pub fn column(&self) -> usize {
        self.column
    }
    /// File identifier, byte offset and byte length.
    pub fn byte_span(&self) -> SourceSpan {
        self.span
    }
    /// Owning declaration name.
    pub fn component(&self) -> &'a str {
        self.component
    }
    /// Authored handle without the ampersand.
    pub fn handle(&self) -> Option<&'a str> {
        self.handle
    }
}
impl fmt::Display for NodeDebugOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.component)?;
        if let Some(name) = self.handle {
            write!(f, "(&{name})")?;
        }
        write!(f, " @ {}:{}:{}", self.module, self.line, self.column)
    }
}

/// Shared immutable source index supplied by a mount. Labels must be available
/// without resolving coordinates or allocating during paint.
pub trait NodeSourceMap: fmt::Debug + Send + Sync {
    /// Resolve a template record for inspection.
    fn origin(&self, owner: u16, record: u32) -> Option<NodeDebugOrigin<'_>>;
    /// Borrow the component name, qualified by its handle when present.
    fn label(&self, owner: u16, record: u32) -> Option<&str>;
}

#[derive(Debug)]
pub(crate) struct Binding {
    map: Arc<dyn NodeSourceMap>,
    owner: u16,
    record: u32,
}

impl UiTree {
    /// Attach a shared source record without altering paint or accessibility state.
    pub fn set_node_source(
        &mut self,
        id: NodeId,
        map: Arc<dyn NodeSourceMap>,
        owner: u16,
        record: u32,
    ) {
        if self.kind(id).is_none() {
            return;
        }
        let Some(origin) = map.origin(owner, record) else {
            self.clear_node_source(id);
            return;
        };
        let span = origin.byte_span();
        // Ordinary layout nodes share the compact source index. Mirror the span
        // into semantic records and named targets without creating a full
        // accessibility record for each anonymous box.
        if (record == 0 || origin.handle().is_some() || self.authored_semantics(id).is_some())
            && let Ok(mut node) = self.node_mut(id)
        {
            node.set_source_span(span);
        }
        self.note(id, Caps::SEMANTICS);
        self.debug_origins
            .insert(id, Binding { map, owner, record });
        self.source_revision = self.source_revision.wrapping_add(1);
    }
    /// Remove provenance on a surviving node when replacing a source image.
    pub fn clear_node_source(&mut self, id: NodeId) {
        if self.debug_origins.remove(id).is_none() {
            return;
        }
        self.source_revision = self.source_revision.wrapping_add(1);
        if let Some(node) = self.semantics.get_mut(id) {
            node.source_span = None;
        }
    }
    /// Revision of source bindings, independent of the visual tree revision.
    pub fn node_source_revision(&self) -> u64 {
        self.source_revision
    }
    /// Resolve the source of a live node, if attached.
    pub fn node_debug_origin(&self, id: NodeId) -> Option<NodeDebugOrigin<'_>> {
        let binding = self.debug_origins.get(id)?;
        binding.map.origin(binding.owner, binding.record)
    }
    /// Resolve the byte span even on nodes with no semantic projection.
    pub fn node_source_span(&self, id: NodeId) -> Option<SourceSpan> {
        self.authored_semantics(id)
            .and_then(|s| s.source_span)
            .or_else(|| Some(self.node_debug_origin(id)?.byte_span()))
    }
    /// Borrow the allocation-free capture label on a live node.
    pub fn node_debug_label(&self, id: NodeId) -> Option<&str> {
        let binding = self.debug_origins.get(id)?;
        binding.map.label(binding.owner, binding.record)
    }
}
