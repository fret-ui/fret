# tree-sitter-fret

Rust binding for the `@fret(1)` grammar. Pass `&tree_sitter_fret::LANGUAGE.into()` to `Parser::set_language`. The crate also exports node metadata and editor queries.

Cargo builds the checked-in ABI 15 parser and external scanner with a C11 compiler. With Cargo dependencies cached, builds work offline without Node or the Tree-sitter CLI. Maintainers updating `grammar.js` should run `tree-sitter generate --abi 15` with CLI 0.26.3, run `tree-sitter test`, and include the regenerated parser, headers and node metadata.
