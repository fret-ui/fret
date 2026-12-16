use crate::{
    patch::CustomTagSpec,
    runtime::{BundleError, FretBundle},
};
use std::{borrow::Cow, sync::Arc};

/// Immutable view of a package and its dependencies for one compilation.
/// Paths are slash-separated and rooted in the host's virtual filesystem.
/// The resulting verified bundle does not retain the provider.
pub trait PackageSourceProvider {
    /// Exact, case-sensitive direct children of a directory.
    fn list_dir(&self, path: &str) -> Option<Vec<String>>;
    /// Raw source or asset bytes. The compiler borrows module and manifest buffers.
    fn source(&self, path: &str) -> Option<&[u8]>;
    /// Optional immutable snapshot of exactly the same module. A borrowed byte
    /// slice ends at the VFS boundary and needs a copy for the syntax tree.
    /// Returning a shared string lets the parser retain the original allocation.
    fn shared_source(&self, _path: &str) -> Option<Arc<str>> {
        None
    }
}

struct BorrowedFs<'a>(&'a dyn PackageSourceProvider);
impl fret_compiler::PackageFs for BorrowedFs<'_> {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        self.0.list_dir(dir)
    }
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        Some(self.0.source(path)?.to_vec())
    }
    fn source_bytes(&self, path: &str) -> Option<Cow<'_, [u8]>> {
        Some(Cow::Borrowed(self.0.source(path)?))
    }
    fn shared_source(&self, path: &str) -> Option<Arc<str>> {
        self.0.shared_source(path)
    }
    fn source_text(&self, path: &str) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(
            std::str::from_utf8(self.0.source(path)?).ok()?,
        ))
    }
}

impl FretBundle {
    /// Compile or recompile a host-owned source snapshot with the host's tag catalog.
    pub fn compile_borrowed_package(
        provider: &dyn PackageSourceProvider,
        root: &str,
        tags: &[CustomTagSpec],
    ) -> Result<Self, BundleError> {
        let names = crate::blueprint::host_tag_names(tags);
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        Self::compile_package_with_tag_names(
            &BorrowedFs(provider),
            root,
            None,
            &Default::default(),
            &names,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_compiler::PackageFs;
    struct App(Arc<str>);
    impl PackageSourceProvider for App {
        fn list_dir(&self, path: &str) -> Option<Vec<String>> {
            (path.is_empty()).then(|| vec!["fret.toml".into(), "main.fret".into()])
        }
        fn shared_source(&self, path: &str) -> Option<Arc<str>> {
            (path == "main.fret").then(|| self.0.clone())
        }
        fn source(&self, path: &str) -> Option<&[u8]> {
            match path {
                "fret.toml" => Some(
                    b"[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='main.fret'\n",
                ),
                "main.fret" => Some(self.0.as_bytes()),
                _ => None,
            }
        }
    }
    #[test]
    fn borrowed_source_is_reused_then_reloaded() {
        let mut app = App("@fret(1)\nexport component Main() { text(\"first\") }".into());
        let fs = BorrowedFs(&app);
        assert!(
            matches!(fs.source_bytes("main.fret"),Some(Cow::Borrowed(bytes)) if bytes.as_ptr()==app.0.as_ptr())
        );
        assert!(matches!(
            fs.source_text("fret.toml"),
            Some(Cow::Borrowed(_))
        ));
        assert!(Arc::ptr_eq(&fs.shared_source("main.fret").unwrap(), &app.0));
        let before = FretBundle::compile_borrowed_package(&app, "", &[]).unwrap();
        app.0 = app.0.replace("first", "second").into();
        let after = FretBundle::compile_borrowed_package(&app, "", &[]).unwrap();
        assert_ne!(before.as_fretb(), after.as_fretb());
    }
}
