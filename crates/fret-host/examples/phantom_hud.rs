//! Phantom // Rift, a procedural 3D arena with a retained Fret HUD.

#[cfg(not(target_arch = "wasm32"))]
#[path = "phantom_hud/mod.rs"]
mod native;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> native::Result<()> {
    let mut args = std::env::args().skip(1);
    if let Some(flag) = args.next() {
        let capture = match flag.as_str() {
            "--capture-reel" => native::capture_reel,
            "--capture-ux" => native::capture_ux,
            _ => {
                return Err(
                    "usage: phantom_hud [--capture-reel <dir> | --capture-ux <dir>]".into(),
                );
            }
        };
        let dir = args.next().ok_or("capture requires an output directory")?;
        return capture(std::path::Path::new(&dir));
    }
    native::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
