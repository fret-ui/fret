fn main() {
    let mut build = cc::Build::new();
    build.include("src").std("c11");
    if !build.get_compiler().is_like_msvc() {
        build.flag_if_supported("-Wno-unused-parameter");
    }
    for path in [
        "src/parser.c",
        "src/scanner.c",
        "src/tree_sitter/parser.h",
        "src/tree_sitter/alloc.h",
        "src/tree_sitter/array.h",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    build
        .files(["src/parser.c", "src/scanner.c"])
        .compile("tree-sitter-fret");
}
