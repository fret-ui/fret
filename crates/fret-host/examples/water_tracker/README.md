# Pixel Art Water Tracker

Log water in 250 ml glasses toward a 2 L goal. The tracker opens at 1.25 L.
Use **+ 250 ml** to pour or **Undo** to drain a glass. Both buttons work with
Tab and Space or Enter and disable at their respective limits. Sweep the pointer
through the water to make waves. The eighth glass sends a koi over the button.

```sh
cargo run -p fret-host --example water_tracker
cargo run -p fret-host --example water_tracker -- --capture <dir>
cargo test -p fret-host --example water_tracker -- --nocapture
```

Capture replays the controls and a stir at 60 Hz. It uses the same Fret scene
and wgpu renderer as the window at 2× scale. The output includes
`01-pouring.png`, `02-splash-foam.png`, `03-slosh-tilt.png`, `04-goal-leap.png`,
`05-undo-vortex.png`, `06-window-shake.png` and a labeled `water_tracker_sheet.png`.

A 120 Hz damped heightfield drives three reusable 80 × 80 RGBA textures. The
first carries the Bayer-dithered pond, stream and foam. The second masks two
complementary Fret ink layers. A line fitted to the local surface moves both
copies of the readout together. The third carries the airborne koi and droplets
above the controls. The simulation and rasterizer run on the CPU. The example
tests report mean update time and check allocations after warmup.

Inspired by [Aadi Chowdhury’s pixel art water tracker](https://x.com/AadiChowdhury7/status/2134355586468684206).

## Reduced motion

The native window reads the Windows or macOS motion preference on launch and on focus. Set `FRET_REDUCED_MOTION=1` on any desktop to snap the level to each pour or undo and suppress waves, shaking and the goal leap. The semantic status reports liters and the remaining glasses independently of the two decorative masks.
