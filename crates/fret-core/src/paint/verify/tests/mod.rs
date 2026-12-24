use crate as fret_core;
use allocation_counter::measure;
use fret_core::{
    ClipPath, DragPreview, FocusMode, InputDeviceId, NodeId, NodeKind, NodeStyle,
    PhysicalSequenceId, PointerButton, PointerId, PointerSequenceKey, PseudoState, SeatId,
    ThemedBackground, Transform2d, UiTree, UiValue,
    behaviors::{Curve, MotionProperty, TransitionSpec},
    input::{DragKindId, DragPayload},
    layout::{EdgeInsets, FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{
        FullDamageReason, PaintCache, PaintDamagePath, PaintOverlay, PaintOverlayContext,
        ScrollDrawList, ScrollPaintFallback, ScrollPaintPath, ScrollPaintUpdate, SubtreeMissReason,
        extract_draw_list_unobserved, extract_draw_list_with_damage,
        extract_draw_list_with_overlay, extract_scroll_draw_list,
    },
    runtime::{LayoutNodeFlags, TextMetrics, ThemeContextId, ThemeScopeDiff},
    semantics::{SemanticsFlags, SemanticsNode, SemanticsRole},
    text::{TextEditConfig, TextLayoutCache, TextStyle, TextVerticalAlign},
};
use fret_render::{
    BlendMode, BorderWidths, BoxShadow, ClipShape, Color, ColorMatrix, Corners, DamageRegion,
    DrawCmd, DrawList, Gradient, GradientRomTemplate, GradientStop, Icon, IconPath, IconStyle,
    Isolation, MaterialId, PaintInkRef, PaintTemplateId, QuadDecoration, Rect, SnapMode,
    StrokeLineCap, TextureId, TextureSampling, UiSurface, UvRect,
};

mod fixtures;
use fixtures::*;

mod motion;
mod overlays;
mod replay;
mod rich;
mod scroll;

fn linear_gradient(angle: f32) -> Gradient {
    Gradient::Linear {
        angle,
        stops: smallvec::smallvec![
            GradientStop {
                color: Color::WHITE,
                offset: 0.0
            },
            GradientStop {
                color: Color::BLACK,
                offset: 1.0
            },
        ],
        color_space: Default::default(),
    }
}
