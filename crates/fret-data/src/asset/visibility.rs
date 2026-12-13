use super::AssetUri;
use smol_str::SmolStr;

use crate::blueprint::{SourceSpan, UiBlueprint};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
/// The scopes in which a source declaration can be imported.
pub enum Visibility {
    #[default]
    /// Visible only in the declaring module.
    Private,
    /// Visible within the declaring package.
    Package,
    /// Visible to importers of the module's public exports.
    Public,
}

/// One item in a selective import, with separate spelling and alias provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportItem {
    /// Exported spelling selected by the import.
    pub name: SmolStr,
    /// Name to introduce in the importing scope, when renamed.
    pub alias: Option<SmolStr>,
    /// Source span of the selected spelling.
    pub span: SourceSpan,
    /// Source span of the optional local alias.
    pub alias_span: SourceSpan,
}

/// Namespace of a linked module declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolKind {
    /// A component template.
    Template,
    /// A nominal type or type alias.
    Type,
    /// A value or callable declaration.
    Value,
    /// A lexical context declaration.
    Context,
    /// A named theme.
    Theme,
    /// A named animation track.
    Keyframes,
    /// A design token.
    Token,
}

impl SymbolKind {
    pub(crate) fn named(tag: &str) -> Option<Self> {
        Some(match tag {
            "component" | "template" => Self::Template,
            "@enum" | "@struct" | "@alias" => Self::Type,
            "@const" | "@fn" => Self::Value,
            "@context" => Self::Context,
            "theme" => Self::Theme,
            "keyframes" => Self::Keyframes,
            _ => return None,
        })
    }
}

/// A local spelling and the declaration selected for it in a file projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibleBinding<'a> {
    /// Name visible to the importing module, including any alias.
    pub spelling: &'a str,
    /// Kind of declaration this name refers to.
    pub kind: SymbolKind,
    /// Spelling in the declaration's original module.
    pub declaration_name: &'a str,
    /// Source span of the original declaration.
    pub declaration: SourceSpan,
}

impl UiBlueprint {
    /// Lists the unambiguous bindings visible in this file projection, ordered by
    /// namespace and local spelling. Declaration spans identify the exact projection.
    pub fn visible_bindings(&self, file_id: u32) -> Vec<VisibleBinding<'_>> {
        let mut bindings = Vec::new();
        for node in self
            .declarations
            .iter()
            .filter(|node| node.span.file_id == file_id)
        {
            if let Some(kind) = SymbolKind::named(&node.tag)
                && let Ok(name) = node.name()
            {
                bindings.push(VisibleBinding {
                    spelling: name,
                    kind,
                    declaration_name: name,
                    declaration: node.span,
                });
            }
        }
        bindings.sort_unstable_by_key(|binding| {
            (binding.kind, binding.spelling, binding.declaration.start)
        });
        bindings
    }
}

impl AssetUri {
    fn package_scope(&self) -> &str {
        self.package_id().unwrap_or_else(|| {
            if let Some(path) = self.scheme_path() {
                let root = path.split('/').next().unwrap_or(path);
                &self.as_str()[..self.as_str().len() - path.len() + root.len()]
            } else {
                ""
            }
        })
    }

    /// Identifies conventional palette paths. A loaded module must also export tokens
    /// to supply a companion palette.
    pub fn companion_palette_directory_scope(&self) -> Option<&str> {
        let (directory, name) = self.as_str().rsplit_once('/')?;
        if !name.ends_with(".fret") {
            return None;
        }
        let root = if directory == "themes" {
            ""
        } else {
            directory.strip_suffix("/themes")?
        };
        let scope = self.package_scope();
        (root.len() >= scope.len()).then_some(if scope.is_empty() { root } else { scope })
    }
}
