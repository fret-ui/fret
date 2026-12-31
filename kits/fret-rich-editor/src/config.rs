use fret_core::text::TextDirection;
use fret_editor::{StepBudget, WindowedProjectionConfig};

// Shared logical dimensions for authoring layout, painting and pointer dispatch.
pub(super) const CHROME_PAD: f32 = 3.;
pub(super) const CHROME_RADIUS: f32 = 8.;
pub(super) const CHROME_ROW: f32 = 30.;

/// Layout and resource limits for a rich surface. Dimensions are logical pixels.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct RichEditorConfig {
    /// Maximum synchronous reaction transactions per user gesture.
    pub max_reaction_iterations: usize,
    /// Enable Markdown shortcuts on explicit typing and Enter.
    pub markdown_shortcuts: bool,
    /// Paint built-in authoring overlays in the prepared surface.
    pub show_authoring_chrome: bool,
    /// Paragraph type size.
    pub body_size: f32,
    /// Type sizes in heading order.
    pub heading_sizes: [f32; 6],
    /// Source type size.
    pub code_size: f32,
    /// Family list for inline and embedded code.
    pub monospace: String,
    /// Line height relative to type size.
    pub line_height: f32,
    /// Space after a flow item.
    pub block_spacing: f32,
    /// Offset per nesting level.
    pub indent: f32,
    /// Cell inset on each side.
    pub cell_padding: f32,
    /// Additional prepared rows on each side.
    pub overscan_rows: usize,
    /// Paragraph retention target, with resident rows pinned.
    pub shape_cache_capacity: usize,
    /// Maximum simultaneous live code editors.
    pub code_pool_capacity: usize,
    /// Shared lexical work per frame.
    pub syntax_step_budget: StepBudget,
    /// Native publication limits.
    pub projection: WindowedProjectionConfig,
    /// Device pixel ratio.
    pub scale_factor: f32,
    /// Text zoom.
    pub text_scale: f32,
    /// Snap text metrics to physical pixels.
    pub quantize: bool,
    /// Base direction for paragraphs.
    pub direction: TextDirection,
    /// Language override for shaping.
    pub lang: Option<fret_rich_doc::SmolStr>,
    /// Maximum accepted feedback rounds before the next frame.
    pub max_height_backfill_rounds_per_frame: usize,
    /// Maximum pending stream payload during composition.
    pub max_pending_bytes: usize,
}
impl Default for RichEditorConfig {
    fn default() -> Self {
        Self {
            max_reaction_iterations: 4,
            markdown_shortcuts: false,
            show_authoring_chrome: false,
            body_size: 16.,
            heading_sizes: [32., 27., 23., 20., 18., 16.],
            code_size: 14.,
            monospace: "JetBrains Mono, monospace".into(),
            line_height: 1.5,
            block_spacing: 8.,
            indent: 22.,
            cell_padding: 8.,
            overscan_rows: 2,
            shape_cache_capacity: 256,
            code_pool_capacity: 16,
            syntax_step_budget: StepBudget::new(128, 65536, 262144),
            projection: WindowedProjectionConfig::default().with(|p| p.max_window_bytes = 3999),
            scale_factor: 1.,
            text_scale: 1.,
            quantize: true,
            direction: TextDirection::Auto,
            lang: None,
            max_height_backfill_rounds_per_frame: 3,
            max_pending_bytes: 1024 * 1024,
        }
    }
}
impl RichEditorConfig {
    /// Adjust options before opening the surface.
    pub fn with(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
}
