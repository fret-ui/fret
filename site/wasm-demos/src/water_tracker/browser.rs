#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
#[path = "../showcase.rs"]
mod showcase;

// WindowInertia samples desktop window positions. Browser gestures already supply deltas.
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../../../crates/fret-host/examples/water_tracker/pond.rs"]
mod pond;
const SCENE: &str = include_str!("../../../../crates/fret-host/examples/water_tracker/scene.fret");
include!(concat!(env!("OUT_DIR"), "/tracker.rs"));

struct App {
    tracker: Tracker,
    beats: usize,
    until_beat: f32,
}

impl App {
    fn new(font: &[u8], reduced: bool) -> Result<Self> {
        let mut text = TextLayoutCache::new();
        if text.register_font_bytes(font) == 0 {
            return Err("Could not register Inter".into());
        }
        let mut tracker = Tracker::new(text)?;
        tracker.tree.set_reduced_motion(reduced);
        Ok(Self {
            tracker,
            beats: 0,
            until_beat: 0.0,
        })
    }

    fn command(&mut self, action: &str) -> Result<()> {
        match action {
            "add" | "undo" => self.tracker.click(action)?,
            "reset" => {
                self.tracker.pond = Pond::new();
                self.beats = 0;
                self.tracker.publish_volume()?;
            }
            "shake" if !self.tracker.tree.reduced_motion() => {
                self.beats = 5;
                self.until_beat = 0.0;
            }
            "motion" => self
                .tracker
                .tree
                .set_reduced_motion(!self.tracker.tree.reduced_motion()),
            _ => {}
        }
        Ok(())
    }

    fn tick(&mut self, surface: UiSurface, dt: Duration, _elapsed: Duration) -> Result<bool> {
        let reduced = self.tracker.tree.reduced_motion();
        if reduced {
            self.beats = 0;
        } else if self.beats > 0 {
            self.until_beat -= dt.as_secs_f32();
            if self.until_beat <= 0.0 {
                let direction = if self.beats.is_multiple_of(2) {
                    -1.0
                } else {
                    1.0
                };
                self.tracker
                    .pond
                    .apply_window_impulse(direction * 1100.0, 420.0);
                self.beats -= 1;
                self.until_beat += 0.19;
            }
        }
        self.tracker.frame(surface, dt)?;
        Ok(!reduced)
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<bool> {
        Ok(self.tracker.dispatch(event)?.consumed)
    }

    #[cfg(target_arch = "wasm32")]
    fn paint(&self) -> (&DrawList, &TextLayoutCache) {
        (&self.tracker.list, &self.tracker.text)
    }

    #[cfg(target_arch = "wasm32")]
    fn damage(&self) -> fret_render::DamageRegion {
        // The animated tank, masked odometers, and controls all stay clipped inside
        // the 420×420 card, so subsequent frames skip re-rasterizing the static outer
        // page background and 23px squircle card drop shadow.
        if let Some(bounds) = self.tracker.tree.bounds(self.tracker.nodes.water) {
            let mut damage = fret_render::DamageRegion::EMPTY;
            damage.add(bounds);
            damage
        } else {
            fret_render::DamageRegion::FULL
        }
    }

    #[cfg(target_arch = "wasm32")]
    const TEXTURES: &[(TextureId, u32)] = &[
        (ART, pond::SIDE as u32),
        (SILHOUETTE, pond::SIDE as u32),
        (FOREGROUND, pond::SIDE as u32),
    ];

    #[cfg(target_arch = "wasm32")]
    fn textures(&self) -> [(TextureId, u32, &[u8]); 3] {
        let pond = &self.tracker.pond;
        let side = pond::SIDE as u32;
        [
            (ART, side, &pond.pixels),
            (SILHOUETTE, side, &pond.silhouette),
            (FOREGROUND, side, &pond.foreground),
        ]
    }
}

#[cfg(target_arch = "wasm32")]
use showcase::Demo;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl Demo {
    pub fn tilt(&mut self, dx: f32, dy: f32) {
        self.0
            .tracker
            .pond
            .apply_window_impulse(dx * 30.0, dy * 30.0);
    }
    pub fn doses(&self) -> usize {
        self.0.tracker.pond.doses
    }
    pub fn reduced(&self) -> bool {
        self.0.tracker.tree.reduced_motion()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pour_shake_and_park() -> Result<()> {
        let mut app = App::new(
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf"),
            false,
        )?;
        let surface = UiSurface::ScreenOverlay {
            width: SIZE[0] as f32,
            height: SIZE[1] as f32,
            scale_factor: 1.0,
        };
        let dt = Duration::from_millis(17);
        app.tick(surface, dt, dt)?;
        app.dispatch(InputEvent::WindowFocus(true))?;
        app.command("add")?;
        assert_eq!(app.tracker.pond.doses, 6);
        app.command("shake")?;
        for _ in 0..10 {
            assert!(app.tick(surface, dt, dt)?);
        }
        assert!(app.tracker.pond.wave_energy() > 0.0);
        assert!(app.tracker.pond.odometer_motion().1.abs() > 0.05);
        let tilted = app.tracker.pond.silhouette.clone();
        for _ in 0..15 {
            app.tick(surface, dt, dt)?;
        }
        assert!(app.beats < 4);
        app.command("motion")?;
        assert!(!app.tick(surface, dt, dt)?);
        assert_eq!(app.beats, 0);
        assert_eq!(app.tracker.pond.wave_energy(), 0.0);
        assert_ne!(tilted, app.tracker.pond.silhouette);
        app.command("undo")?;
        assert_eq!(app.tracker.pond.doses, 5);
        assert!(!app.tick(surface, dt, dt)?);
        Ok(())
    }
}
