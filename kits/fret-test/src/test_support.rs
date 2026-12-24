//! Fixtures shared by Fret's integration test suites.

pub mod drag_number;
#[cfg(feature = "surface-audit")]
pub mod live_access;
#[cfg(feature = "surface-audit")]
pub mod package_fixture;

/// Locate the build root even when the test runner changes the working directory.
pub fn cargo_target_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| target_from_exe(&std::env::current_exe().ok()?).map(ToOwned::to_owned))
}

fn target_from_exe(exe: &std::path::Path) -> Option<&std::path::Path> {
    let dir = exe.parent()?;
    let profile = match dir.file_name()?.to_str()? {
        "deps" => dir.parent()?,
        // Cargo's new artifact layout uses <profile>/build/<crate>/<hash>/out.
        "out" => dir.ancestors().find(|p| p.ends_with("build"))?.parent()?,
        _ => return None,
    };
    profile.parent()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn resolves_cargo_test_artifact_layouts() {
        for path in [
            "target/debug/deps/suite",
            "target/release/build/fret-test/hash/out/suite",
        ] {
            assert_eq!(
                super::target_from_exe(Path::new(path)),
                Some(Path::new("target"))
            );
        }
        assert_eq!(super::target_from_exe(Path::new("other/suite")), None);
    }
}
