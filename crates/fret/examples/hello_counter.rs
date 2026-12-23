//! Minimal native desktop counter built with the `fret` umbrella crate.
//!
//! Run with:
//! `cargo run -p fret --features "base,source,host" --example hello_counter`
#![forbid(unsafe_code)]

use std::error::Error;

use fret::{
    base::{BaseRuntime, CONTROL_TAGS},
    data::{
        DataStore,
        patch::MountedBlueprint,
        runtime::{BundleMountOptions, FretBundle, MountedBundle},
    },
    host::{
        HostSession, SurfaceId,
        session::{HostApp, HostConfig, HostedSurface},
    },
    prelude::UiTree,
};

const COUNTER_FRET: &str = r##"@fret(1)
tokens Palette {
    canvas: Color = #09090B
    card: Color = #18181B
    border: Color = #27272A
    ink: Color = #FAFAFA
    muted_bg: Color = #27272A
    muted_hover: Color = #3F3F46
    muted_pressed: Color = #52525B
    primary_bg: Color = #FAFAFA
    primary_hover: Color = #E4E4E7
    primary_pressed: Color = #D4D4D8
    primary_ink: Color = #09090B
    focus: Color = #3B82F6
    radius_sm: Length = 7dp
    radius_lg: Length = 12dp
    clear: Color = #0000
}

theme light for Palette {
    canvas = #FAFAFA
    card = #FFFFFF
    border = #E4E4E7
    ink = #09090B
    muted_bg = #F4F4F5
    muted_hover = #E4E4E7
    muted_pressed = #D4D4D8
    primary_bg = #18181B
    primary_hover = #27272A
    primary_pressed = #3F3F46
    primary_ink = #FAFAFA
}

skin ActionButton(primary: Bool = false) {
    h: 34dp
    pad_x: 14dp
    radius: $Palette.radius_sm
    align_x: .center
    align_y: .center
    bg: primary ? $Palette.primary_bg : $Palette.muted_bg
    color: primary ? $Palette.primary_ink : $Palette.ink
    border: { width: 1px, color: primary ? $Palette.clear : $Palette.border }
    font_size: 13dp
    font_weight: 500
    when .hover && !.pressed { bg: primary ? $Palette.primary_hover : $Palette.muted_hover }
    when .pressed {
        bg: primary ? $Palette.primary_pressed : $Palette.muted_pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    }
    when .focus_visible { outline: { width: 2px, color: $Palette.focus, offset: 2px } }
}

component Action(label: String, primary: Bool = false, ...root: Props<Layout>) wraps headless::Button {
    event activate()
    row(skin: ActionButton(primary: primary), ...root) {
        on press => emit self::activate()
        text(label, selectable: false)
    }
}

export component Counter() {
    state count: Int = 0
    state dark: Bool = true

    col(
        w: 100%,
        h: 100%,
        align_x: .center,
        align_y: .center,
        bg: $Palette.canvas,
        pad: 24dp,
    ) @theme(apply: dark ? Palette : light) {
        col(
            w: 320dp,
            pad: 20dp,
            gap: 16dp,
            radius: $Palette.radius_lg,
            bg: $Palette.card,
            border: { width: 1px, color: $Palette.border },
        ) {
            row(w: .fill, align_x: .space_between, align_y: .center) {
                text("Fret Counter", font_size: 16dp, font_weight: 600, color: $Palette.ink)
                Action &theme(label: dark ? "Light" : "Dark") {
                    on activate => set dark = !dark
                }
            }
            text(
                f"{count}",
                key: "count-readout",
                font_size: 40dp,
                font_weight: 700,
                font_numeric: .tabular,
                color: $Palette.ink,
            )
            row(w: .fill, gap: 8dp) {
                Action &dec(label: "-1", w: 1fr) {
                    on activate => set count = count - 1
                }
                Action &reset(label: "Reset", w: 1fr) {
                    on activate => set count = 0
                }
                Action &inc(label: "+1", primary: true, w: 1fr) {
                    on activate => set count = count + 1
                }
            }
        }
    }
}
"##;

struct CounterApp {
    bundle: MountedBundle,
}

impl HostApp for CounterApp {
    fn frame_mount_group(
        &mut self,
        _id: SurfaceId,
    ) -> (
        impl Iterator<Item = &mut MountedBlueprint>,
        impl Iterator<Item = &mut MountedBundle>,
    ) {
        (std::iter::empty(), std::iter::once(&mut self.bundle))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let compiled = FretBundle::compile_single_module(COUNTER_FRET)?;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let options = BundleMountOptions::default().with_tags(CONTROL_TAGS);
    let bundle = compiled.mount("Counter", &mut tree, &mut store, options)?;
    controls.attach_bundle(&mut tree, &mut store, &bundle)?;

    let surface = HostedSurface::new(tree, store, controls, bundle.root());
    let session = HostSession::new(HostConfig::new("Fret Counter", 420, 280), surface);
    session.run(CounterApp { bundle })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret::{
        core::{PointerButton, PointerId, input::PointerPhase, layout::ViewportMetrics},
        data::frame::SurfaceFrameInput,
        prelude::UiSession,
    };

    #[test]
    fn counter_increments_and_resets() {
        let compiled = FretBundle::compile_single_module(COUNTER_FRET).unwrap();
        let mut ui = UiSession::new();
        let mut mount = ui
            .mount_bundle(&compiled, "Counter", Default::default())
            .unwrap();
        let step = |ui: &mut UiSession, mount: &mut MountedBundle| {
            let input = SurfaceFrameInput::new(
                mount.root(),
                ViewportMetrics::new([420.0, 280.0]),
                1.0,
                0.016,
            );
            ui.step_bundle(mount, input).unwrap();
        };
        let click = |ui: &mut UiSession, mount: &mut MountedBundle, handle: &str| {
            let bounds = ui.tree().bounds(mount.named_node(handle).unwrap()).unwrap();
            let point = [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ];
            let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
            let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
            ui.dispatch(mount.root(), down, Default::default());
            ui.dispatch(mount.root(), up, Default::default());
            ui.publish_bundle(mount).unwrap();
            step(ui, mount);
        };
        step(&mut ui, &mut mount);
        let readout = ui
            .tree()
            .find_by_key(mount.root(), "count-readout")
            .unwrap();
        assert_eq!(ui.tree().text_content(readout).unwrap().as_str(), "0");

        click(&mut ui, &mut mount, "inc");
        click(&mut ui, &mut mount, "inc");
        assert_eq!(ui.tree().text_content(readout).unwrap().as_str(), "2");

        click(&mut ui, &mut mount, "dec");
        assert_eq!(ui.tree().text_content(readout).unwrap().as_str(), "1");

        click(&mut ui, &mut mount, "reset");
        assert_eq!(ui.tree().text_content(readout).unwrap().as_str(), "0");

        ui.unmount_bundle(mount).unwrap();
    }
}
