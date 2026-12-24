#![forbid(unsafe_code)]

use std::{env, error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let bindings = fret_bindgen::compile_package_for_build("ui/fret.toml", &Default::default())?;
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    bindings.write_if_changed(out.join("bindings.rs"))?;
    Ok(())
}
