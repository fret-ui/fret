# Pixel Art Water Tracker

Log water in 250 ml increments toward a 2 L goal. Undo removes the most recent
increment. The example opens at 1.25 L and the primary action becomes disabled
when the goal is reached. Both controls support pointer and keyboard activation.

```sh
cargo run -p fret-host --example water_tracker
cargo run -p fret-host --example water_tracker -- --capture <dir>
```

Capture mode uses the same Fret paint and wgpu compositing as the window. It
writes `01-initial.png`, `02-pouring.png`, `03-high-fill.png`, and
`water_tracker_sheet.png`. The host steps a 1D heightfield and draws the
Bayer-dithered water, jet, and koi into a nearest-sampled 104 × 104 RGBA texture.
A second texture carries the heightfield's binary alpha. The two isolated ink
layers share that silhouette for complementary positive and negative masks.

Inspired by Aadi Chowdhury. [Original water tracker design](https://x.com/AadiChowdhury7/status/2134355586468684206)
