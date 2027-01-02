# Fret Core Language and Layout Specification (`@fret(1)` / `v1.0-final`)

> **Frozen for v0.1.0.** The `@fret(1)` contract covers source syntax, layout proofs, typed ports, styling and controller roles. See [the package and binary ABI](fret-pkg-abi-spec.md), [the compiler architecture](adr/0028-arena-ir-compiler-and-query-engine.md) and [controller wiring](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md).

---

## 0. Architectural Constitution (8 Non-Negotiable Physical Invariants)

1. **Zero-Parser / Zero-VM / Zero-JIT Release Runtime**: Release artifacts are offline-compiled `.fretb` binary containers. The host loader has zero dependency on `fret-syntax`, no script interpreter, no closures, no recursion, and no arbitrary loops.
2. **Steady-State `0 B` Heap Allocations, Zero `unsafe`, Zero Panics, and Strict Single-Pass Layout**: Built on **Taffy `0.16` (Flexbox + Grid; lockfile verified on `0.16.1`)** with `#![forbid(unsafe_code)]` across the entire stack. Hot layout and expression paths never panic and never feed `NaN`/`±Inf` into Taffy or the 3D `DrawList`. Steady-state no-op frames, `split_scope` / container reprojection / `@container` invalidation, `ThemeScopePool` `O(1)` switches and pruned cursor traversal, in-place dynamic `SizingClampPool`/`CalcPool`/`GradientPool` overwrites, detached exiting snapshots, and direct scalar writes (`0.0189 ms`) perform strictly **`0 B` heap allocations**. The 10,000-node 64-bit retained tree memory budget remains **`<= 8.35 MB` (pre-layout) / `<= 8.60 MB` (post-layout)**, with total SoA and scope-pool overhead locked to **`<= 200 KiB`**.
3. **Single-Node `O(1)` Style Matching**: Permanently forbids CSS descendant/sibling combinators (`.a .b`, `>`, `~`, `:has()`), whole-tree validation scans, and post-layout geometry readback feedback loops.
4. **In-Place Hot Reload (`Survivor Map`)**: Preserves focus (including `@focus(remember: true)` scope memory), IME preedit strings, scroll offsets, text drafts, uncontrolled `inout` backing slots, and active motion tracks across structural edits without rebuilding the tree.
5. **Sensitive input and host data**. A `String` editor opts into redaction with `secret: true`. Hosts classify storage independently with `PathPrivacy::Secret`. The runtime checks the physical path at access time ([§3.3](#33-sensitive-editors-and-mod-isolation)).
6. **Static GPU Admission, HDR Anti-Poisoning, Pixel Snapping, and Unified `DrawList` ABI**: CPU and GPU consume one shared `DrawList` ABI (`DrawCmd <= 64 B`, `GpuClip == 112 B`, `QuadInstance <= 64 B` carrying only 32-bit brush/nine-slice indices backed by a read-only GPU `PaintPayloadBuffer` SSBO for `2..=8`-stop gradients and nine-slice parameters in a single offscreen-free draw, `GlyphInstance <= 48 B`). All color outputs are finite and non-negative (preventing 3D Bloom `NaN` poisoning inside shared render passes), all color transitions/blends/gradients interpolate in **premultiplied linear RGBA**, and `DrawList` emission defaults to resting physical pixel-grid alignment (`pixel_snap: .auto`, seamlessly switching to subpixel during active `Transform` animations without feeding back into Taffy). Offscreen layers, blur radii, motion tracks, and state buckets are budget-verified statically before mount.
7. **Logical RTL, Independent Accessibility Scaling, and Visual Decoupling**: AccessKit semantics are decoupled from Taffy layout boxes. `direction: .ltr | .rtl` writes per-node native `Style.direction` in Taffy alongside physical edge and corner-radius mapping for 100% logical-axis RTL (`start`/`end`), paired with the local-direction-sensitive `.rtl` pseudo-state. Decorative accessibility hiding never suppresses rendering; resolution scaling (`dp`) and accessibility font scaling (`rem`) are completely decoupled; engine-level `$env.prefers_reduced_motion` fast-forwards animations by default to protect vestibular accessibility.
8. **Data-Only Host Extension Seams, Anti-Footgun Grammar, and Anti-Primitive-Bloat Guardrails**:
   - Hosts inject clocks, I/O, windows, event loops, localization, and materials. Surface syntax permanently forbids four footguns: **same-name shorthands** in props, records, and slot parameters (`Button(disabled)`, `{ x, y }`, `slot row(item)`), **valueless boolean shorthands** (`text("Hi", truncate)`), **CSS multi-value space shorthands** (`pad: 8dp 16dp`), and **non-zero unitless numbers as lengths or ratios** (only exact integer literal `0` unambiguously widens to zero length/duration/angle/`Ratio` `0.0`; bare integer `1` is rejected by `Ratio`).
   - **Three anti-bloat guardrails**: (1) Never introduce retained `<svg>`/`<path>` vector DOM nodes (node-graph Bézier wires, curve editors, spectrum visualizers, and fog-of-war render via `render_slot` GPU instancing in the shared render pass); (2) infinite drag pointer capture (`ScrubNumber`) and hold-to-confirm live in `wraps headless::*` controller protocols, while cross-panel drag ghosts reuse `@portal` + `hit: .none` + `transform: { x, y }`; (3) global UI sound cues and HD haptics belong to headless controller contracts and `fret.toml` `[assets]` (throttled for Mods by `MountProfile`), never polluting core node syntax.

---

## 1. Frozen Lexical Envelope and Zero-Ambiguity Self-Contained EBNF

### 1.1 Revision Header and Encoding Safety
- Reject invalid UTF-8 at the first invalid byte. Permit at most one UTF-8 BOM at byte 0 (preserved as trivia and excluded from header recognition).
- The first non-trivia line must be exclusively `@fret(1)`. Future major language generations route frontends via `@fret(N)` while compiling to the same shared `.fretb` binary IR; unknown revisions use only the lossless tolerant `TokenTree` indexer (the `@fret(1)` parser is strictly typed throughout with zero untyped `Trees` token soup).
- Globally reject unescaped Bidi control characters (`U+061C`, `U+200E..U+200F`, `U+202A..U+202E`, `U+2066..U+2069`), zero-width characters (`U+200B..U+200D`, `U+2060`, `U+FEFF` except a single byte-0 UTF-8 BOM), and all C0/C1 control characters (including lone `CR` and `DEL`) other than horizontal tab `U+0009`, `LF` (`U+000A`), and `CRLF` (`U+000D U+000A`)—everywhere including comments and raw strings.

### 1.2 Unified Lexicon, Whitespace/Comment Trivia, Closed 22 Reserved Words, Four Scalar Tiers, and Three-Track Length Units

| Lexical Class | Recognition Rules and Physical Semantics |
| --- | --- |
| **`WHITESPACE` & Comment Trivia** | **Horizontal whitespace**: `U+0020` (`' '`) and `U+0009` (`'\t'`) act solely as separator trivia and never produce `Newline`. **Line terminators**: `LF` (`U+000A`) or `CRLF` (`U+000D U+000A`) produce `Newline` trivia. **Line comments**: `//[^\r\n]*` (do not consume trailing `LF`/`CRLF`; `///` is retained as doc-comment trivia attached to the following declaration for LSP/doc generation). **Nested block comments**: `/* ... */` support arbitrary nesting (as in Rust/Swift); single-line block comments equal horizontal whitespace, whereas **multi-line block comments containing a physical `LF`/`CRLF` emit `HardNL` under `nl_mode == Hard`** (ignored under `nl_mode == Soft`, as in Swift/Go). Unterminated `/*` at EOF is a hard lexical error **`E105_UNTERMINATED_COMMENT`**. Strings `S`, raw strings `r#"..."#`, and `FMT_TEXT` do not trigger comment lexing; comment bodies remain subject to `§1.1` encoding and Bidi rules. |
| **`V` (Property Keys / Field Names / Token Keys, Excluding 3 Literals)** | Matches `(?:_[a-z0-9]+|[a-z][a-z0-9]*)(?:_[a-z0-9]+)*` **excluding lone `_` and the 3 boolean/null literal keywords `true`, `false`, `null`** (no consecutive `__`, no adjacent whitespace, naturally allows `_idx`/`_0`; strictly `snake_case` everywhere—`kebab-case` is permanently retired). Prevents `struct S { null: Int }`, `foo.true`, or `.false` from polluting C99/C++20/Rust/C# `fret-bindgen`. Key-value keys and post-dot members accept full `V` (e.g., `icon(fill: #fff)`, `anchor: .fill`, `prop: .fill`); public `export` items, contract parameters, and struct fields forbid leading `_`. |
| `T` (Types / Components / Skins / Token Schemas / Enum Cases) | `[A-Z][A-Za-z0-9]*` (strict `PascalCase`, following Rust RFC 430 acronym conventions). |
| **`BindableV` (Further Excluding 19 Structural Reserved Words → 22 Total Reserved Words)** | Excludes these **19 structural reserved words** from `V`: `let`, `if`, `else`, `match`, `for`, `in`, `when`, `as`, `part`, `export`, `override`, `slot`, `fill`, `on`, `set`, `emit`, `provide`, `consume`, `command_context` (22 closed reserved words total with `true`, `false`, `null`). All other declaration headers (`state`, `event`, `out`, `action`, `extern`, `computed`, `tokens`, `theme`, `extends`, `from`, `to`, `at`, `key`, `wraps`, `using`, `write_intent`) are positional contextual keywords (`write_intent` is contextually reserved after `emit` and cannot name an `action` or component `event`). **Identifier split**: symbol paths use **`SymId = BindableV \| T`** (disjoint from all 22 reserved words); dot members/enums use **`MemberId = V \| T`** (preserving `.fill` etc., excluding `.true`/`.false`/`.null`). |
| `TOKEN_QUERY` | `$` immediately followed (no whitespace) by `TokenPath` (whose `{ "." V \| "[" S "]" }` suffixes do not cross `HardNL`): supports built-in read-only host tables **`$view.*` (`TokenSchemaId(0)`, 9 slots including root viewport `$view.is_rtl`)** and **`$env.*` (`TokenSchemaId(1)`, 9 slots)**, user short handles `$st.surface.base`, schema names `$StudioTokens.surface.base`, namespace-qualified `$pkg::StudioTokens.surface.base`, and single-schema module aliases `$hud.panel` (auto-resolving when a module exports a single `tokens` table; multi-table modules write `$hud::GameTokens.panel`). Within a token group, bare `V` and string `S` keys normalize identically (`sm` ≡ `"sm"`; duplicate keys error; empty `""` -> `E413`). Link-time lowering produces flat untagged 16 B-aligned coordinates `(TokenSchemaId(u8), TokenSlotId(u16))`. |
| `HANDLE` | `&` immediately adjacent to `BindableV` (100% uniform across declaration, port reads, `choreography`, portals, `slot` `handle:`, and focus navigation—eliminating `#cafe`/`#facade` hex-color collisions). |
| `DOT_ENUM` | Leading `.` + `MemberId` + optional argument list in `Primary`/`Case`: e.g., `.fit`, `.split_lead`, `.hud`, `.top`, `.baseline`, `.wait_exit`, `.overlap(40ms)`, `.cubic_bezier(0.2, 0.0, 0.0, 1.0)`, `.Strong`, `.Message(msg)`, property selectors `.opacity`/`.fill`, and `when` pseudo-states `.hover`/`.rtl`. Bare `fit` is retired; floats require leading zero; spread is `...`—100% LL(1). |
| **Four Scalar Tiers & `UINT` / `NUM` / `UNIT` (Whole-Word Boundary)** | **`UINT = [0-9](?:_?[0-9])*`**; **`NUM = UINT ( "." UINT )?`** (**no trailing bare dot like `0.`**, guaranteeing `pair.0.name` always lexes as `UINT("0")` + `"."` + `V("name")`). Four scalar types: **`Int`** (`i64`, promotes to `Number` with possible rounding beyond ±2^53 as specified in Appendix C), **`u64`** (exact 64-bit handle/mask, integer `UINT` + `u64` only, `- <u64>` is a compile error, never implicitly converts to float), **`Number`** (`f64`), and **`Ratio`** (nominal `[0.0, 1.0]` type that **widens losslessly one-way to `Number`** for dimensional/math operations while forbidding implicit reverse conversion from bare `Number` or bare integer `1`; accepts `0`, `0.0..=1.0`, `0%..=100%`, `Ratio` expressions, and `ratio(x)`). **16 closed unit suffixes** (`%` plus 15 alphanumeric suffixes: `px` `dp` `rem` `vw` `vh` `vmin` `vmax` `fr` `x` `ms` `s` `deg` `rad` `turn` `u64`): when `NUM` is immediately followed by `[A-Za-z_]`, the lexer scans the maximal `[0-9A-Za-z_]+` run; anything not exactly matching those 15 suffixes (or `u64` attached to a decimal `NUM`) emits hard lexical error **`E104_UNKNOWN_NUMERIC_UNIT`** (preventing `100sec` → `100s` + `ec` or `1e5` → `1` + `e5`). Exact integer `0` widens to zero length/duration/angle/`Ratio` `0.0`. Unconstrained `N%` without expected type context (e.g., `let x = 50%`) emits **`E214_AMBIGUOUS_PERCENT_LITERAL`**. |
| **Three-Track Length Units** | **`px`**: logical hairline pixels (`1px` borders); **`dp`**: UI/resolution density scaling (`1dp = 1px * $view.hud_scale`, desktop default `1.0`); **`rem`**: typography & accessibility scaling (`1rem = root_font_size * $view.hud_scale * $view.text_a11y_scale`, ensuring WCAG 1.4.4 200% text scaling never explodes HUD chrome). |
| `COLOR` (Whole-Word Boundary) | After `#`, scan the maximal `[0-9A-Za-z_]+` run; **must be exactly 3, 4, 6, or 8 ASCII hex digits** (sRGB with linear alpha), else hard lexical error **`E103_INVALID_COLOR_LITERAL`** (preventing `#12345` or `#ff00gg` from silently splitting into `#ff00` + `gg`). HDR linear colors use `linear_rgba(...)`/`oklch(...)`. |
| `S` / `FMT` | Cooked double-quoted strings and raw strings `r#"..."#`. Format strings `f"..."` enter a nested soft-newline sub-expression parser upon `{`, **tracking balanced `{}`/`()`/`[]` delimiter depth** (allowing nested `"..."`, `r#"..."#`, and nested `f"..."` such as `f"{name ?? "Guest"}"`). **Only at delimiter depth `0` with no unclosed ternary `?`** is `:` `.` `DIGIT [DIGIT]` recognized as `FMT_PRECISION` (because floats require leading `0`, `.DIGIT` can never legally follow a ternary `:`, giving 100% zero ambiguity; precision `0..=18`, `{{`/`}}` escapes, lone `}` error). **`E210_FORMAT_NON_DISPLAYABLE`**: (1) interpolation slots are statically restricted to non-null scalars **`String \| Int \| u64 \| Number \| Ratio \| Bool`** (nullable `T?` and composites are forbidden); (2) precision suffix **`:.N` (`FMT_PRECISION`) is statically restricted to `Number \| Ratio`** (specifying precision on `String`/`Bool`/`Int`/`u64` emits `E210`). |
| `PUNCT` / `OP` | `_` `(` `)` `[` `]` `{` `}` `,` `;` `.` `?.` `...` `::` `@` `&` `$` `<=>?` `<=>` `=>` `->` `:` `=` `?` `??` `\|` `\|\|` `&&` `!` `==` `!=` `<` `<=` `>` `>=` `+` `-` `*` `/` `%`. `?.` is a maximal-munch single token (a non-nullable `Bool` hitting `flag?.fit:1fr` emits `E204` with a space Quick-Fix); when `AngleList` expects closing `>`, split `>=` and `>>=` on byte boundaries. |

### 1.3 Four-Delimiter Structural Meta-Macros and Complete Self-Contained Typed EBNF

> **Four delimiters uniformly drive `nl_mode`**: The lexer faithfully emits `Newline` trivia (including multi-line nested block comments) and never tracks `<...>` or `{...}`. The parser maintains a single stack `nl_mode ∈ { Hard, Soft }`:
> 1. All `(...)` and `[...]` → push `Soft`;
> 2. All angle lists `AngleList(X) = "<" L(X) ">"` → push `Soft`;
> 3. All comma-separated brace lists `BraceList(X) = "{" [ L(X) ] "}"` (`Import`, `ExportReexport`, `Enum`, `Record`, `MatchValue`) → push `Soft`;
> 4. All statement/declaration blocks `B(X) = "{" NL { X NL } "}"` and `PureBlock` → push `Hard` (`HardNL` or `;` terminates items).
> - **`Hard`-mode line continuation, multi-line attributes, and node-header lookahead**:
>   - Expression continuation: skip subsequent `NL` **after** consuming binary operators, `?`, `:`, prefix `!`/`-`, line-ending `.`/`?.`, and `=`/`=>`/`:`. Under `nl_mode == Hard`, line-leading `(`, `[`, `.`, `?.`, and infix operators never cross a preceding `HardNL`.
>   - Multi-line `[ NL ] DeclSuffix`: peek across `NL` for `@` + `deprecated` as the unique continuation (retaining `NL` as statement terminator before `@mod` or `@story`).
>   - Node headers and choreography tracks across newlines: before `NodeAttach` / `NodeBody` on a `Node`, peek 1 non-newline token across `NL`—consume `NL` to continue the node **if and only if** it is `@`, `as`, or `{` (100% unambiguous). Inside a `Choreo` `Track` block, peek across `NL` for `duration`/`curve`/`phase`/`reduced_motion`/`at` to continue the current track (every `Track` begins with `play` or `transition`, 100% LL(1)). Top-level block declarations and control-flow headers likewise allow `[ NL ]` before `{` or `wraps`.
> - **Closed definition of `ConstExpr`**: Scalar literals, `DotEnum`, tuples/`ListLit`/`Record` built from `ConstExpr`, references to `ConstDecl` and top-level constant `PureAlias`, pure arithmetic/comparison/logical/ternary/`match`/`?.`/`??` operations, and stateless Prelude pure functions excluding `t` and `input_prompt` (statically forbidding `$view`/`$env`, `state`, `extern`, `context`, and component parameters).
> - **Nullability idempotence `(T?)? ≡ T?`**: Fret's `T?` is an unnested union `T | null`; generic monomorphization or `type` alias expansion yielding double nullability normalizes to **`(T?)? ≡ T?`**.
> - **Global acyclic definition proof (`E216`) and module scope**: `export { ... } from "..."` and `export import ...` follow Rust `pub use` semantics. Non-exported top-level `state`/`computed`/`let` bindings are strictly private to a single `UiTree` instance. Cross-module `FnDecl` call graphs, `ConstDecl`/top-level `Computed`/`PureAlias` dependency graphs, `TypeAlias` chains, unboxed value-type `Struct`/`Enum` containment graphs (not mediated by `List<...>`), and intra-component `computed`/`out`/`&handle.<port>` dependency graphs must all be strictly acyclic DAGs (cycles emit **`E216_CYCLIC_DEFINITION`**).

```ebnf
(* === 0. Meta-macros & base tokens (@fret(1) parses strictly typed throughout; untyped TokenTree is reserved for unknown @fret(N) in §1.1) === *)
Header         = ? first logical line exclusively "@fret(1)" ? ;
EOF            = ? end of input ? ;
HardNL         = ? LF / CRLF or multi-line block comment trivia while nl_mode == Hard ? ;
NL             = { HardNL } ;
End            = ";" | HardNL | ? zero-width boundary immediately before "}" or EOF ? ;
Done           = [ ";" ] ;
FieldEnd       = "," | End ;
L(X)           = X { "," X } [ "," ] ;
B(X)           = "{" NL { X NL } "}" ;                   (* pushes nl_mode = Hard *)
BraceList(X)   = "{" [ L(X) ] "}" ;                      (* pushes nl_mode = Soft *)
AngleList(X)   = "<" L(X) ">" ;                          (* pushes nl_mode = Soft; splits >= and >>= on close *)
WhenBlock(X)   = "when" ExprNoRecord [ NL ] B(X)
                 { [ NL ] "else" "when" ExprNoRecord [ NL ] B(X) }
                 [ [ NL ] "else" [ NL ] B(X) ] Done ;    (* parameterized to isolate Skin / Node / Mod items *)
SkinMatch(X)   = "match" ExprNoRecord [ NL ] B(ArmPattern "=>" [ NL ] B(X) [ "," ]) Done ; (* CVA match in Skin / Node / Mod *)
Finish(X)      = [ NL ] B(X) Done | End ;
SymId          = BindableV | T ;                         (* symbol paths: 100% disjoint from the 22 reserved words *)
MemberId       = V | T ;                                 (* dot enums/members: keeps .fill, excludes .true/.false/.null *)
LocalBind      = "_" | BindableV ;
(* Irrefutable tuple destructuring, >= 2 items, strictly LL(1); duplicate bindings in LetPat or for item+idx emit E207 *)
LetPat         = LocalBind | "(" LetPat "," L(LetPat) ")" ;

(* === 1. Top-level modules & re-exports === *)
Module         = Header NL { Top NL } EOF ;
Top            = Import | ExportDecl | Decl | BusDecl | Extern | Action | State
               | Computed | ConstDecl | ContextDecl | FnDecl | PureAlias
               | Keymap | ModOverride | Directive ;

Visibility     = "export" [ "(" "package" ")" ] ;
(* Only export extern readonly name: KeyedTable<K, V> on a public host path can expose a host table.
   Other host declarations require export(package) for export (E109_PUBLIC_EXPORT_HOST_BINDING).
   role = "mod" forbids BusDecl/Extern/Action -> E507 *)
ExportDecl     = Visibility ( Decl
                            | Import
                            | BraceList(ImportItem) "from" S End
                            | ConstDecl | ContextDecl | FnDecl
                            | BusDecl | Extern | Action ) ;
BusDecl        = "bus" T { [ NL ] DeclSuffix } [ NL ] B(Extern | Action) Done ;
Decl           = Enum | Struct | TypeAlias | TokenDecl | Theme | Component | Skin | Keyframes ;

Import         = "import" (S [ "as" BindableV ] | BraceList(ImportItem) "from" S) End ;
ImportItem     = T [ "as" T ] | BindableV [ "as" BindableV ] ;

(* === 2. Types (stack tuples >= 2 items, (T?)? == T?), typed token schemas & derived themes === *)
TypeParams     = AngleList(T) ;
TypeArgs       = AngleList(Type) ;
Turbofish      = "::" TypeArgs ;
PathRef        = SymId { "::" SymId | Turbofish } ;
Name           = SymId { "::" SymId } ;
TupleType      = "(" Type "," L(Type) ")" ;              (* strictly >= 2 items, monomorphized as fixed stack value *)
Type           = ( TupleType | Name [ TypeArgs ] ) [ "?" ] ;
DiscreteType   = Name [ "?" ] ;                          (* link-verified: Bool, finite unit-only enum, or nullable ? *)

Enum           = "enum" T [ TypeParams ] { [ NL ] DeclSuffix } [ NL ] BraceList(EnumCase) Done ;
EnumCase       = T [ "(" PayloadDecl ")" ] { [ NL ] DeclSuffix } ;
PayloadDecl    = L(V ":" Type) | Type ;
Struct         = "struct" T [ TypeParams ] { [ NL ] DeclSuffix } [ NL ] B(Field) Done ;
Field          = V ":" Type [ "=" Expr ] { [ NL ] DeclSuffix } FieldEnd ;
TypeAlias      = "type" T [ TypeParams ] "=" Type { [ NL ] DeclSuffix } End ;
ConstDecl      = "const" BindableV ":" Type "=" Expr { [ NL ] DeclSuffix } End ;
(* Default fallback Expr is restricted to ConstExpr and static user $Token (TokenSchemaId >= 2); no state/extern/$view/$env *)
ContextDecl    = "context" BindableV ":" Type [ "=" Expr ] { [ NL ] DeclSuffix } End ;
FnDecl         = "fn" BindableV [ TypeParams ] "(" [ L(FnParam) ] ")" "->" Type { [ NL ] DeclSuffix } ValueBody ;
FnParam        = LocalBind ":" Type [ "=" Expr ] ;
ValueBody      = "=" Expr End | [ NL ] PureBlock Done ;
PureBlock      = "{" NL { Let NL } Expr NL "}" ;         (* pushes nl_mode = Hard *)

(* export tokens T as short exports both T and short at identical visibility; leaves limited to 16B TokenType allowlist,
   Length forbids % -> E413; TokenKey normalizes sm == "sm" and forbids "" -> E413; RHS limited to ConstExpr & acyclic user $Token *)
TokenDecl      = "tokens" T [ "as" BindableV ] { [ NL ] DeclSuffix } [ NL ] B(TokenField) Done ;
TokenField     = TokenKey ([ NL ] B(TokenField) Done | ":" Type "=" Expr { [ NL ] DeclSuffix } End) ;
TokenKey       = V | S ;
TokenPath      = [ BindableV "::" { BindableV "::" } ] SymId { "." V | "[" S "]" } ;

(* theme cannot override built-in $view / $env -> E409; Length overrides forbid % -> E413;
   expression-level inheritance precedes cycle check and topological evaluation of intra-schema $Token aliases *)
Theme          = "theme" BindableV [ Contrast ] "for" PathRef [ Contrast ] [ "extends" PathRef ]
                 { [ NL ] DeclSuffix | Contrast } [ NL ] B(ThemeField) Done ;
Contrast       = [ NL ] "@" "high_contrast" ;  (* at most once per Theme, no payload *)
ThemeField     = TokenKey ([ NL ] B(ThemeField) Done | "=" Expr End) ;
ThemeArg       = "apply" ":" Expr | "patch" ":" ThemePatch ;
ThemePatch     = BraceList(ThemePatchEntry) ;
ThemePatchEntry = PatchTarget ( ":" Expr | ThemePatch ) ;
PatchTarget    = "$" TokenPath
               | BindableV "::" { BindableV "::" } SymId { "." V | "[" S "]" }
               | TokenKey { "." V | "[" S "]" } ;
(* At most one apply and one patch. Groups inherit their key prefix. Only names can qualify a schema. *)

Extern         = "extern" [ "readonly" ] BindableV ":" Type [ "=" S ] { [ NL ] DeclSuffix } End ;
Action         = "action" BindableV "(" [ PayloadDecl ] ")" [ "=" S ] { [ NL ] DeclSuffix } End ;
State          = "state" BindableV ":" Type "=" Expr { [ NL ] DeclSuffix } End ;
Computed       = "computed" BindableV ":" Type { [ NL ] DeclSuffix } ValueBody ;
Let            = "let" LetPat [ ":" Type ] "=" Expr End ;
PureAlias      = "let" LetPat [ ":" Type ] "=" Expr End ; (* top-level in role = "mod" restricted to ConstExpr *)

(* === 3. Pure static-scope skins (no state/extern, no nested part) & zero-trust Mod overrides === *)
Skin           = "skin" T [ "(" [ L(SkinParam) ] ")" ] { [ NL ] DeclSuffix } [ NL ] SkinBody Done ;
SkinParam      = BindableV ":" Name [ TypeArgs ] [ "?" ] [ "=" Expr ] { [ NL ] DeclSuffix } ;
SkinBody       = B(SkinItem) ;
SkinItem       = PartSkin | SkinLeafItem ;
SkinSpread     = "..." PathRef [ "(" [ L(Arg) ] ")" ] End ;
SkinExpr       = PathRef [ "(" [ L(Arg) ] ")" ] ;
SkinBinding    = "skin" ":" SkinValue ;
(* Parse as Expr with normal Pratt precedence, then statically check every result leaf.
   A non-null leaf must resolve to a named skin or skin application. A null branch contributes no skin. *)
SkinValue      = SkinExpr | "null" | "(" SkinValue ")" | "[" [ L(SkinValue) ] "]"
               | Expr "?" SkinValue ":" SkinValue | SkinValue "??" SkinValue ;
SkinLeafBody   = B(SkinLeafItem) ;
SkinLeafItem   = SkinSpread | SkinProp | WhenBlock(SkinLeafItem) | SkinMatch(SkinLeafItem) | Let | SkinDirective ;
SkinProp       = V ":" Expr End ;
PartSkin       = "part" V [ NL ] SkinLeafBody Done ;
SkinDirective  = Directive ;                             (* statically permits only @transition / @animation[no Emit] / authorized @material -> E504/E505 *)

ModOverride    = "@" "mod" "override" PathRef [ NL ] B(ModItem) Done ;
ModItem        = "part" V [ NL ] B(ModLeafItem) Done ;
ModLeafItem    = SkinProp | WhenBlock(ModLeafItem) | SkinMatch(ModLeafItem) | SkinDirective ;

(* === 4. Motion (pure-static Keyframes), choreography & keymaps === *)
Keyframes      = "keyframes" BindableV { [ NL ] DeclSuffix } [ NL ] B(Frame) Done ;
Frame          = ("from" | "to" | UNIT) [ NL ] B(FrameItem) Done ; (* from == 0%, to == 100%; UNIT in 0%..=100% *)
(* Property values restricted to pure static scope (ConstExpr, static user $Token[TokenSchemaId>=2], stateless Prelude pure fns;
   forbids state/extern/$view/$env); animatable properties only, phase:.exit forbids Layout -> E212;
   Emit permits only first-party top-level Action with ConstExpr args (no write_intent/local event), and Keyframes with Emit
   cannot be referenced by Skin or @mod @animation -> E504 *)
FrameItem      = V ":" Expr End | Emit End ;

Choreo         = "choreography" BindableV "(" Expr ")" [ NL ] B(Edge) Done ;
Edge           = "from" EdgeStates "->" EdgeStates [ NL ] B(MotionItem) Done ;
EdgeStates     = "*" | EdgeState { "|" EdgeState } ;
EdgeState      = "." MemberId | Name | "true" | "false" ;
MotionItem     = "handoff" ":" DotEnum End
               | "cue" "(" L(Arg) ")" [ "at" Expr ] End
               | Handle [ NL ] B(Track) Done ;
(* Shares leading-dot prop selector with @transition(prop: .V); duration required, curve defaults .ease_out,
   phase defaults .enter/.exit, reduced_motion defaults .reduce; peeking across NL for duration/curve/phase/reduced_motion/at is LL(1) *)
Track          = ("play" Name | "transition" "." V) { [ NL ] TrackField } [ [ NL ] "at" Expr ] End ;
TrackField     = ("duration" | "curve" | "phase" | "reduced_motion") ":" Expr ;

Keymap         = "keymap" [ T ] { [ NL ] DeclSuffix } [ NL ] B(Directive) Done ;

(* === 5. Components, nodes & closed slot/fill contracts (E410) === *)
Component      = "component" T [ TypeParams ] "(" [ L(CompParam) ] ")" [ [ NL ] WrapsClause ]
                 { [ NL ] ( DeclSuffix | MaxDepthAttr ) } [ NL ] B(CompItem) Done ;
(* 1 <= N <= 8, <= 32 SCC clones; constant-folded/pruned at compile time -> E216 if recursion survives #N *)
MaxDepthAttr   = "@" "max_depth" "(" UINT [ "," "remaining" "as" BindableV ] ")" ;
(* Three unambiguous inout ownership forms:
   1) `inout x: T`                  = required controlled port (<=> only; `= Expr` -> E414);
   2) `inout? x: T`                 = zero-slot optional relay (<=>?; `= Expr` -> E414; Bool? never coerces to Bool);
   3) `inout x: T = state(Expr)`    = explicit local uncontrolled backing slot (bare `inout x: T = Expr` -> E414).
   `Props<...>` accepts Placement, BoxLayout, LayoutShared and other capabilities plus standard aliases `Surface` and `Control`, and optional exclusions `Layout - pad`. *)
CapSlice       = T { "-" V } ;
CompParam      = "inout" ( "?" BindableV ":" Type
                         | BindableV ":" Type [ "=" "state" "(" Expr ")" ] ) { [ NL ] DeclSuffix }
               | BindableV ":" Type [ "=" Expr ] { [ NL ] DeclSuffix }
               | "..." "root" ":" "Props" AngleList(CapSlice) ;
(* wraps Namespace::Controller [::Role] selects a built-in or registered ControllerProtocol. *)
WrapsClause    = "wraps" PathRef ;
CompItem       = Event | Out | State | Computed | Choreo | Provide | Consume | Let | BodyItem ;
Event          = "event" BindableV "(" [ PayloadDecl ] ")" { [ NL ] DeclSuffix } End ;
Out            = "out" BindableV ":" Type { [ NL ] DeclSuffix } ValueBody ;

BodyItem       = CommonItem | MatchNode ;
CommonItem     = Node | Let | IfNode | ForNode | SlotDecl | Provide | Consume ;
Node           = PathRef [ Handle ] [ PropList ] { [ NL ] NodeAttach } ([ NL ] NodeBody Done | End) ;
Handle         = "&" BindableV ;
PropList       = "(" [ L(PropItem) ] ")" ;
(* At most 1 positional Expr at index 0, permitted only on built-in leaf primitives text/rich_text/icon/image/spacer; components emit E408.
   `...root` or disjoint, path-complete `...root<CapSlice, ...>` partitions cover declared Props<...> capabilities cleanly. *)
PropItem       = "..." "root" [ AngleList(CapSlice) ] | SkinBinding | (V - "skin") Binding | Expr | ScrollScope | Flip | ItemGroup | WireAttach ;
(* <=> requires static Writable<T> PlaceExpr; <=>? binds only optional inout? or local = state(...) (binding required inout emits E407);
   HIR strips leading right-associative ?? spine of MaybeWritable<T> PlaceExpr before normal Null-coalescing typecheck on terminal Expr<T>;
   trailing ?? after an unconditionally Writable<T> emits dead-branch E407 *)
Binding        = ":" Expr | "<=>" PlaceExpr Policy | "<=>?" Expr Policy ;
Policy         = [ "using" "." V { "|" "." V } ] ;       (* CommitPolicy = { .change, .blur, .enter }, default .change *)
(* Syntactically named PlaceExpr (distinct from semantic Writable<T>/MaybeWritable<T>); supports qualified module/bus :: prefixes and raw-slice tuple-index splitting *)
PlaceExpr      = [ SymId "::" { SymId "::" } ] BindableV { "." (V | UINT) | "[" Expr "]" } ;
(* Channel-existence coalescing in write_intent only; every non-final item must be MaybeWritable<T> (dead ?? after Writable -> E407) *)
ChannelTarget  = PlaceExpr { "??" PlaceExpr } ;

NodeAttach     = "@" ( NodeDirectiveTail | FlipTail )
               | "as" [ "export" ] "part" PartSpec ;
ScrollScope    = "@" "scroll_scope" [ "(" ")" ] ;
ItemGroup      = "@" "item_group" ;
NodeDirective  = "@" NodeDirectiveTail ;
NodeDirectiveTail = "state_scope" "(" SymId ")" | "wire" "(" ControllerRole [ "," ] ")"
                  | "theme" "(" L(ThemeArg) ")" | "item_group" | "scroll_scope" [ "(" ")" ]
                  | V [ "(" [ L(Arg) ] ")" ] ; (* other node directive names only, excluding flip *)
ControllerRole = BindableV "::" T "::" T ;
WireAttach     = "@" "wire" "(" ControllerRole [ "," ] ")" ;
(* @flip is node-attachment-only. *)
Flip           = "@" FlipTail ;
FlipTail       = "flip" "(" L(FlipArg) ")" ;
FlipArg        = ( "key" ":" Expr ) | ( "duration" ":" Expr )
               | ( "curve" ":" Expr ) | ( "mode" ":" DotEnum ) ;
(* duration is required exactly once. key, curve, and mode are optional and may occur at most once. *)
(* Visual/Mod part only (strictly decoupled from @wire controller roles).
   = inner valid only on child component calls (omitting : Skin<...> inherits Caps(inner); explicit ReqCaps <= Caps(inner) -> E412);
   multiple lexical export part sites with the same name must declare identical Caps -> E417 *)
PartSpec       = V [ "=" V ] [ ":" "Skin" AngleList(T) ] { [ NL ] DeclSuffix } ;

NodeBody       = B(NodeItem) ;
(* Let/Provide/Consume may precede NodeHeadItem; all NodeHeadItem entries must precede the first structural child (Node/If/Match/For/SlotDecl) *)
NodeItem       = NodeHeadItem | CommonItem | NodeMatch ;
NodeMatch      = "match" MatchScrutinee { [ NL ] Suffix } [ NL ]
                 B(ArmPattern "=>" { [ NL ] Suffix } [ NL ] B(MatchItem) Done [ "," ]) Done ;
MatchItem      = CommonItem | NodeMatch | SkinSpread | SkinProp | WhenBlock(NodeWhenItem) | SkinDirective ;
(* A uniform rule match is a head item. A structural match starts child content. *)
NodeHeadItem   = On | WhenBlock(NodeWhenItem)
               | OverridePart | ExportPartFwd | ExportSlotFwd | ExportOnFwd | FillSlot | CommandContext | NodeDirective End ;
NodeWhenItem   = Let | SkinSpread | SkinProp | WhenBlock(NodeWhenItem) | SkinMatch(NodeWhenItem) | SkinDirective ;
(* Overrides only callee public export part V; properties/motion subset of Caps(V) (E412); forbids container.* *)
OverridePart   = "override" "part" V [ NL ] SkinLeafBody Done ;
(* Single or grouped forwarding (wildcard * forbidden); omitting = inner forwards same-name part;
   omitting : Skin<...> inherits Caps(inner), explicit ReqCaps <= Caps(inner) -> E412 *)
ExportPartItem = V [ "=" V ] [ ":" "Skin" AngleList(T) ] { [ NL ] DeclSuffix } ;
ExportPartFwd  = "export" "part" ( BraceList(ExportPartItem) Done | ExportPartItem End ) ;
(* Single, default (`export slot`), or grouped explicit slot forwarding (wildcard * forbidden) *)
ExportSlotItem = V [ "=" V ] { [ NL ] DeclSuffix } ;
ExportSlotFwd  = "export" "slot" ( BraceList(ExportSlotItem) Done | [ ExportSlotItem ] End ) ;
(* Single or grouped event forwarding (wildcard * forbidden); registers exported events directly into public contract & diff_app_abi *)
ExportOnItem   = V [ "=" V ] { [ NL ] DeclSuffix } ;
ExportOnFwd    = "export" "on" ( BraceList(ExportOnItem) Done | ExportOnItem End ) ;
(* True slot delegation `fill [inner] => slot [outer]` preserves inner fallback when outer omits `outer`, with optional custom fallback override *)
SlotName       = V - "when" ;                          (* when introduces a guard even on an unnamed fill *)
FillSlot       = "fill" [ SlotName ] [ "(" L(FillArg) ")" ] [ "when" ExprNoRecord ]
                 ( "=>" "slot" [ SlotName ] [ "(" L(SlotDeclArg) ")" ] Finish(BodyItem)
                 | Finish(BodyItem) ) ;
(* A fill without parentheses binds zero fields. Named binders may select a non-empty subset.
   Positional binders require full payload arity. Empty () and duplicate field keys emit E410.
   Mixing named and positional binders emits E101. Binding distinct fields to the same local name emits E207. *)
FillArg        = "_" | BindableV [ ":" LocalBind ] ;
CommandContext = "command_context" [ NL ] B(ContextItem) Done ;
ContextItem    = V ":" Expr End | "mask" V End ;

(* Non-mutually-exclusive branches forbid duplicate slot names/anonymous slots; mutually-exclusive same-name slots require identical signatures;
   unknown/duplicate fills emit E410_INVALID_SLOT_CONTRACT; anchor:true / handle / part / wire slots require exact single root Node (min==1 && max==1 -> E410, child subject to E412) *)
SlotDecl       = "slot" [ SlotName ] [ "(" L(SlotDeclArg) ")" ] { [ NL ] DeclSuffix } Finish(BodyItem) ;
SlotDeclArg    = "part" ":" V | BindableV ":" Expr ;
(* Reserved keys specialize the expression: anchor: true, handle: Handle, wire: ControllerRole. *)

(* === 6. Control flow, typed @virtual & type-sound context === *)
IfCond         = "let" Pattern "=" ExprNoRecord | ExprNoRecord ;
IfNode         = "if" IfCond { [ NL ] Suffix } [ NL ] B(BodyItem) [ NL "else" (IfNode | [ NL ] B(BodyItem) Done) ] Done ;
MatchNode      = "match" MatchScrutinee { [ NL ] Suffix } [ NL ] B(ArmPattern "=>" { [ NL ] Suffix } [ NL ] B(BodyItem) Done [ "," ]) Done ;
MatchScrutinee = ExprNoRecord ;
ForNode        = "for" LetPat [ "," LetPat ] "in" ForSource { [ NL ] Suffix } [ NL ] B(BodyItem) Done ;
ForSource      = "@" "virtual" "(" Expr [ "," L(VirtualOpt) ] ")"
               | ExprNoRecord "key" ExprNoRecord ;                 (* key limited to non-null RowKey|Int|u64|String|DiscreteEnum *)
VirtualOpt     = ("extent" | "row_extent" | "col_extent" | "capacity" | "overscan"
                 | "rows" | "cols" | "frozen_rows" | "frozen_cols" | "when") ":" Expr ;

(* provide <=>? uses the same HIR spine stripping as Binding <=>? so wrapper components forward optional controlled inout to consume inout *)
Provide        = "provide" Name (":" Expr | "<=>" PlaceExpr | "<=>?" Expr) End ;
Consume        = "consume" [ "inout" ] Name "as" BindableV [ ":" Type ] [ "=" Expr ] End ;

(* === 7. Event handlers (static Emit + read-your-own-writes), patterns, parenthesized directives, format strings & Pratt expressions === *)
On             = "on" V [ "(" L(BindField) ")" ] "=>" ([ NL ] B(HandlerItem) Done | Operation End) ;
(* No mixing positional and named bindings in one list; at most one trailing "..." to ignore rest; duplicate bindings emit E207 *)
BindField      = "..." | "_" | V ":" LocalBind | BindableV ;
HandlerItem    = Let | Operation End | IfHandler | MatchHandler ;
IfHandler      = "if" IfCond [ NL ] B(HandlerItem) [ NL "else" (IfHandler | [ NL ] B(HandlerItem) Done) ] Done ;
MatchHandler   = "match" MatchScrutinee [ NL ] B(ArmPattern "=>" ([ NL ] B(HandlerItem) Done | Operation End)) Done ;
Operation      = Emit | "set" PlaceExpr "=" Expr ;
Emit           = "emit" ("write_intent" "(" ChannelTarget "," Expr ")" | Name "(" [ L(Arg) ] ")") ;

ArmPattern     = Pattern ;
(* Or-pattern alternatives must bind identical variable names & types; duplicate bindings in a single Case emit E207 *)
Pattern        = Case { "|" Case } ;
Case           = TuplePattern | VariantName [ "(" [ L(PatArg) ] ")" ] | LocalBind
               | Scalar | "-" (NUM | UNIT) | DotCase ;
TuplePattern   = "(" Pattern "," L(Pattern) ")" ;                  (* strictly >= 2 items *)
DotCase        = "." MemberId [ "(" [ L(PatArg) ] ")" ] ;
VariantName    = SymId "::" { SymId "::" } T ;
(* Symmetric to BindField: no mixing positional and named patterns; at most one trailing "..." *)
PatArg         = "..." | V ":" Pattern | Pattern ;

(* Tracks balanced {}/()/[] depth after "{" (allowing nested strings); recognizes FMT_PRECISION only at depth 0 with no open ternary ? *)
Fmt            = FMT_OPEN { FMT_TEXT | FMT_ESCAPE | "{" Expr [ FMT_PRECISION ] "}" } FMT_CLOSE ;
(* Directives take parenthesized arguments. The argument-free @scroll_scope may omit parentheses. *)
Suffix         = "@" V [ "(" [ L(Arg) ] ")" ] ; (* Generic directives exclude specialized forms above. *)
DeclSuffix     = "@" "deprecated" "(" L(DeprecatedField) ")" ;
DeprecatedField = ("note" | "since" | "replace_with") ":" S ;
Directive      = Suffix End ;

Expr           = Pratt(allow_record = true) ;
(* allow_record = false propagates recursively through unparenthesized unary/binary/ternary sub-expressions; resets to true inside (...)/[...]/BraceList/Fmt {...} *)
ExprNoRecord   = Pratt(allow_record = false) ;
Primary        = Scalar | DotEnum | TokenQuery | Handle | Fmt | MatchValue
               | PathRef [ "(" [ L(Arg) ] ")" ]
               | "(" Expr [ "," L(Expr) ] ")"                      (* no comma = grouping; comma with >= 2 items = tuple literal *)
               | ListLit | [allow_record] Record ;
Scalar         = NUM | UNIT | COLOR | S | "true" | "false" | "null" ;
DotEnum        = "." MemberId [ "(" [ L(Arg) ] ")" ] ;
TokenQuery     = "$" TokenPath ;
MatchValue     = "match" MatchScrutinee BraceList(ArmPattern "=>" Expr) ;
Arg            = V ":" Expr | Expr ;
ListLit        = "[" [ L(ListItem) ] "]" ;
ListItem       = "..." Expr | Expr ;
Record         = BraceList(RecordField) ;
RecordField    = "..." Expr | V ":" Expr ;                         (* strictly explicit k: v; bare BindableV shorthand forbidden *)
```

#### Pratt Precedence Table, Bidirectional Literal Typing, Non-Property `Fault` Isolation, and `match` / `if let` / `on` Rules
> Notes: (1) `??` inside value `Expr` **performs strictly nullable `Null` coalescing (`U? ?? V`)** and never mixes with channel existence (`<=>?` strips its top-level `MaybeWritable` spine in HIR before running normal typechecking on the terminal `Expr`; channel presence is queried via Prelude `is_provided(ch) -> Bool`). (2) `null`, empty list `[]`, and untyped `Record` literals `{ k: v }` without `...base` are typed via **bidirectional expected-type context** covering four legal `Record` targets: (a) nominal `struct` (auto-filling defaulted fields; missing required or unknown fields error); (b) built-in structured property records (`border`, `outline`, `transform`, `split_scope`, `TextStyle`, `text_outline`, `text_shadow`, `bg_image` including nested `slice`); (c) `@material(params:)` static reflection schemas; and (d) localization `t(...)` `args`/`inline` open key-value maps (keys in `V`, values restricted to scalars or inline spans). Unannotated `let x = null`, `let xs = []`, or `let r = { a: 1 }` without expected type require explicit `: Type`.

| Binding Power | Operator | Associativity & Semantics |
| :---: | --- | --- |
| 100 | Postfix chain `{ . (V \| UINT) \| ?. (V \| UINT) \| [ Expr ] \| ?.[ Expr ] }` | **Optional-chaining short-circuit + raw-slice tuple indexing (applies equally to `PlaceExpr`)**: (1) A decimal `NUM` token immediately following `.`/`?.` (e.g., `deep.0.10`) must be split directly on the **raw source text slice** at `'.'` into two underscore-free decimal `UINT` indices with no leading zeros except `"0"` (never via `f64`, which drops trailing zeros; out-of-bounds emits **`E208_TUPLE_INDEX_OUT_OF_BOUNDS`**); (2) when any `?.`/`?.[...]` receiver evaluates to `null`, the entire remaining chain short-circuits to `null` while the non-null path retains its declared type; (3) runtime out-of-bounds `list[idx]` read produces a single-slot `Fault` falling back to default, and out-of-bounds write safely drops and records a `Fault` with zero panic. |
| 90 | Prefix `!`, unary `-` | Right-associative (`- UINT` folds before `i64` range checking; `- <u64>` is a compile error) |
| 80 / 70 | `* / %`, then `+ -` | Left-associative (governed by Appendix C dimensional algebra; `Int` and `Ratio` promote one way to `Number` under the precision rules in Appendix C) |
| 60 / 50 | `< <= > >=`, then `== !=` | Non-associative (reset by parentheses; `Length` comparison forbids `%` -> `E205`) |
| 40 / 35 | `&&`, then `||` | Left-associative, short-circuiting |
| 30 | `??` | Right-associative, lazy, **pure `Null` coalescing (LHS must be nullable `U?`)** |
| 10 | `? Expr : Expr` | Right-associative (`allow_record = false` propagates through unparenthesized `then`/`else` branches so `IfNode` blocks are never misparsed as records) |

- **`match` Static Exhaustiveness Gate (`E213_NON_EXHAUSTIVE_MATCH`)**: `MatchValue`, `MatchNode`, `MatchHandler` and `SkinMatch` all enforce compile-time exhaustiveness. `Bool`, same-package `enum`, nullable `T?`, and tuples thereof support structural exhaustiveness; infinite or open-domain types (`Int`, `u64`, `Number`, `Ratio`, `String`, `Length`, `List`, `Struct`, and cross-package non-exhaustive `enum`) require a `_` or top-level variable catch-all arm. All use `match scrutinee { pattern => ... }` and the same arm patterns. Value arms return expressions. Node, handler and style arms retain their own body grammar and effects. Within a node body, all non-neutral arms of one match must uniformly contain style rules or structural children. Empty arms and local lets are neutral. A structural suffix fixes the kind to structural. For an entirely neutral node-body match, a comma selects rules and no comma selects structural content. Never mix the two kinds.
- **`if let` Refutability and Generic Unwrapping**: Conditions must be refutable (irrefutable emits **`E206_IRREFUTABLE_IF_LET`**): (1) a top-level bare `BindableV` (bare `_` forbidden) requires RHS `T?`, tests `!= null`, and binds **`NonNull(T)`** (under `(T?)? ≡ T?`, generic instantiation `T = U?` remains assignable to `T`); (2) enum variants, literals, or tuples with refutable elements require non-null structural matching.
- **`on` Handler Transactional Read-Your-Own-Writes & Deterministic Non-Property `Fault` Isolation**:
  - Within a single `on` block, `set x = v` updates the transaction staging slot immediately so subsequent `let`/`if`/`match`/`set`/`emit` and any `computed` reading `x` observe the new value; dirtying and host `Action` dispatch commit atomically on handler exit.
  - **Deterministic non-property `Fault` semantics**: `IfCond`/`WhenBlock` `Fault` evaluates as `false`; `MatchNode`/`MatchHandler` scrutinee `Fault` matches no arm (`MatchValue` propagates a single-slot `Fault` falling back to the enclosing property's resting default); `ForSource` list `Fault` yields `[]`; a `Fault` while evaluating `set` or `emit` inside `on` aborts only that single operation (no corrupted state write, no malformed `ActionWirePayload` dispatched) and logs a diagnostic `Fault`.

### 1.4 Lookahead Certificate
1. **LL(1) node bodies.** `@state_scope(name)` can attach to a retained node or appear before its first structural child. Dispatch `@` once and select the directive by name. A bare identifier starts a node path, so `NodeBody` needs no contextual two-token scope test. Parse a node-body `match` through one production, classifying its arms by their first non-neutral item. The directive adds no reserved word. Only `scope::name.state` reads the named ancestor. Cross-line continuation on node headers is decided by the next non-newline token (`@`, `as` or `{`). `SkinParam` consumes `Name` once before optional type arguments. Semantic checks restrict generic skin imports to `KeyedTable<K, V>`.
2. **Bounded lookahead.** In an undecided `match` arm, a leading `...Skin` or a property key followed by `:` selects style rules. Other dispatch points use a single `peek(1)` without backtracking.
   - **6 key-value / binding dispatches**: `PropList` (`V` followed by `:`/`<=>`/`<=>?`), `Arg` (`V` followed by `:`), `PatArg` (`V` followed by `:`; `"..."` is LL(1)), `BindField` (`V` followed by `:`; `"..."`/`"_"` are LL(1)), `PayloadDecl` (`V` followed by `:` distinguishing named fields vs single payload type), `ContextItem` (`V` followed by `:` distinguishing `mask: expr` vs `mask cmd_name`);
   - **1 pattern-path dispatch**: `Case` (`SymId` followed by `::` distinguishing `VariantName` vs `LocalBind`);
   - **1 component-body contextual header dispatch**: `CompItem` (5 contextual keywords `state`/`computed`/`event`/`out`/`choreography` followed by `peek(1) == BindableV` vs `Node`);
   - **1 top-level `@` header dispatch**: `Top` (`@` followed by `peek(1) == "mod"` distinguishing `ModOverride` vs top-level `Directive`).

---

<a id="2-six-unique-topology-primitives-native-rtl-closed-enums-and-single-slot-size-algebra"></a>

## 2. Seven Unique Topology Primitives, Native RTL, Closed Enums, and Single-Slot `Size` Algebra

### 2.1 Seven Layout Containers (Native RTL + `DisplayMode` / `OverflowMode` / `HitMode` + `aspect_ratio`)

- The seven container topologies are `row`, `col`, `flow`, `grid`, `grid_lanes`, `stack` and `frame`. Grid lanes pack items into masonry tracks.
- **Writing direction and paragraph alignment**
  - `TextStyle::direction` defaults to `TextDirection::Inherit`. With `text_align: .start`, Latin labels and digits in RTL layout align to the right edge. Explicit `TextDirection::Auto` (`direction: .auto` for text) uses the paragraph’s first strong character, useful for chat and filenames. Paragraph detection leaves the layout direction unchanged.
  - Logical writing direction is formally named **`direction: .ltr | .rtl`** (completely decoupled from `flow`'s axis `dir: .row | .col`; governed by `Layout` capability). The root default comes from `ViewportMetrics.direction` (exposed via Fret's own thin `Direction { Ltr, Rtl }` enum with zero `taffy::*` leakage) and inherits via `NodeFlags::IS_RTL` along the **lexical ownership subtree** (naturally covering mounted `@portal` overlays while allowing local `direction: .ltr` islands for code, file paths, or numbers inside RTL UIs).
  - `taffy 0.16.1` natively embeds `pub direction: taffy::Direction` inside `taffy::Style` across Flexbox and Grid, **but Taffy does not inherit `Style.direction` from parent to child during layout**. Consequently, whenever `direction` is inherited or toggled dynamically, the runtime walks all lexical descendants without an explicit `direction` override and updates in place:
    1. Each descendant's internal `out.direction`;
    2. Physical left/right edge mapping (`pad`/`margin`/`border`/`bg_image.slice` left/right, and `offset_inline` in `finalize_child_placement` driven by `parent_is_rtl`);
    3. Logical-to-physical corner radius mapping (`radius_top_start`/`radius_top_end`/`radius_bottom_start`/`radius_bottom_end` → physical corners);
    4. Re-shaping affected Parley BiDi text leaves and calling `clear_taffy_cache_to_root` on each affected node (stepping through `display: .contents` and following `@portal_host` physical layout parents to the layout root).
  - **Never** stack `RowReverse`, manually flip `Start <-> End`, or post-mirror multi-column `grid` containers.
- **Frozen closed `DisplayMode` and `OverflowMode` enums (both under `Layout` capability)**:
  - **`display: DisplayMode = { .auto, .none, .contents }`** (default `.auto`): `.auto` participates in layout using the tag's inherent topology (never exposing `.flex`/`.grid` so `stack`/`frame`'s 1×1 Grid backing never leaks, while enabling responsive column reveal via `when container.w >= 800dp { display: .auto }`); `.none` toggles dynamically (transitioning `.none -> .auto` must reproject against the effective parent's latest `(topology, x_stretch, y_stretch)` and clear cache); `.contents` is strictly a compile-time constant (forbidden inside `skin`/`when`/`@mod`; authoring box/paint props on `.contents` emits `W305_BOX_PROPS_ON_CONTENTS`).
  - **`overflow` / `overflow_x` / `overflow_y: OverflowMode = { .visible, .clip }`** (`slots(overflow) = {overflow_x, overflow_y}`, default `.visible`; owned by `Layout` so `@mod` under `Paint` cannot remove host clipping; writing `.scroll` on non-`scroll_view` containers is statically forbidden to prevent bypassing headless scroll controllers and `unbounded_fr_in_intrinsic_flex`).
- **Aspect ratio `aspect_ratio: Number?` (under `Layout` capability)**:
  - Maps directly to `taffy::Style.aspect_ratio: Option<f32>` (`w / h`, supporting 3D Studio 16:9 camera previews `render_slot(w: 1fr, aspect_ratio: 16.0 / 9.0)` and asset thumbnails).
  - Statically rejects `<= 0.0` or non-finite constants (`E205`); runtime `<= 0.0` or non-finite values trigger a single-slot `Fault` falling back to `None`.
- **Closed `HitMode` hit-testing contract & Safe Leaf Defaults (first-party `Hit` capability only)**:
  - `HitMode = { .auto, .passthrough, .opaque, .none, .force }` (default `.auto`): transparent layout containers without `bg`/`bg_image`/`@material`/pointer `on` handlers/interactive decorators/controller roles and `render_slot` resolve `.auto` → `.passthrough`; nodes with `bg`/`bg_image`/`@material`, interactive semantics, or `host_slot` resolve `.auto` → `.opaque`; `spacer`, `text`/`rich_text` (when `selectable: false`), `icon` without pointer `on` handlers, and `image` without pointer `on` handlers resolve `.auto` → `.none`; transparent hit blockers use explicit `hit: .opaque`, and low-opacity interactive targets use explicit `hit: .force`.
  - **Safe leaf defaults**: `text` and `rich_text` default to `selectable: false` (opt in via `selectable: true` for copyable diagnostics, IDs, logs, and documents); `icon` defaults to `a11y: .decorative` whenever `a11y_label` is omitted; and `icon` / `image` without pointer `on` handlers resolve `HitMode::Auto` → `.none` so decorative chrome never steals clicks or focus from enclosing triggers.
- **Logical edge-pair radii, Paint-domain `.concentric` / `.parent_radius`, and Pure `@item_group`**:
  - In addition to uniform `radius` and 4 logical corners (`radius_top_start`, `radius_top_end`, `radius_bottom_start`, `radius_bottom_end`), nodes accept logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) that expand to their two logical corners.
  - `radius: .concentric` and `radius: .parent_radius` are **paint-domain** corner modes (`RomCornerRadiusMode`; valid on `radius:` only, rejected in conditional expressions or individual edge/corner props with `E205`) resolved during single-pass paint extraction via a `16 B` preorder `ConcentricFrame` stack (`0 B/node` RAM, zero Taffy layout perturbation):
    - `.concentric` computes `max(0.0, parent_corner - min(border_h + pad_h, border_v + pad_v))` independently at each of the 4 physical corners so asymmetric horizontal padding never collapses circular corner arcs;
    - `.parent_radius` copies the enclosing painted box's resolved corners verbatim;
    - **Automatic `corner_smoothing` inheritance**: nodes using `radius: .concentric` or `radius: .parent_radius` without an explicit `corner_smoothing` override automatically inherit `corner_smoothing` along the enclosing `concentric_parent` chain (stopping at layer/portal roots, matching `resolved_corners`, without expanding the `16 B` `ConcentricFrame`). Authoring an explicit `corner_smoothing` (including `0.0`) overrides inherited curvature;
    - **Mixed per-corner overrides**: nodes may combine `radius: .concentric` (or `.parent_radius`) with explicit edge or corner overrides (for example `radius: .concentric, radius_start: 4dp`) to replace selected corners while deriving the remaining corners concentrically.
  - **`@item_group`** (legal on container nodes only; leaf nodes emit `E505`, Mod emits `E507`): maintains structural `.first_item` (`PseudoStateMask::FIRST_ITEM = 1 << 22`) and `.last_item` (`PseudoStateMask::LAST_ITEM = 1 << 23`) on its direct visible flow children in `O(1)` across structural changes, with zero implicit negative margins or hidden z-index mutations.
- **Omitted sizing `AxisSizing::Auto` vs explicit `AxisSizing::Fit` and universal reprojection**:
  - Containers, components, `host_slot`, and `render_slot` default omitted axes to `Auto` (`text`/`rich_text`/`icon`/`image` default to `Fit`). Under parent `.stretch` / `cross_stretch: true` or child self-stretch, `Auto` stretches while explicit `.fit` hugs content. Whenever any container's `(effective_topology, x_is_stretch, y_is_stretch)` triple changes, invoke zero-allocation `reproject_container_children_in_place` (skipping `display: .none`, exiting snapshots, and `@portal` lexical children up front; outside layout, follow immediately with `clear_taffy_cache_to_root` on the container).
- **Global Border-Box `min-wins` `MaxContent` clamping and Content-Box leaf measurement for `truncate` / `max_lines`**:
  - Verified against `taffy 0.16.1` source: `inputs.available_space` arriving at `compute_child_layout` is already **Border-Box space after subtracting child margins**, and `AvailableSpace::MaxContent.maybe_clamp` does not clamp upper bounds. Therefore `compute_child_layout` clamps `MaxContent` to `max_px.max(min_px).max(0.0)` at entry (preserving CSS `min-wins` when `min > max`, never double-adding/subtracting margins).
  - `available_space` passed by `taffy::compute_leaf_layout` to `measure_function` is **Content-Box space** after subtracting `margin + border + padding`. Single-line `truncate: true | .ellipsis | .middle` (without `max_lines` or with `max_lines == 1`, where `.middle` selects `TextOverflow::MiddleEllipsis` preserving both visual ends for file/asset paths) under `known_dimensions.width == None` measures width as `MinContent -> 0px`, `MaxContent -> W_unwrapped`, and **`Definite(content_av) -> W_unwrapped.min(content_av.max(0.0))`** (shaping ellipsis in place), while height **always returns `1 * resolved_line_height` even for empty string `""`**. **`max_lines: N` (`N >= 1`)** caps shaping and painting to at most `N` lines regardless of `truncate` (appending `"…"` when `truncate: true | .ellipsis`, middle-eliding when `truncate: .middle`, hard-clipping when `truncate: false`; **omitted `w` defaults to `ShrinkableFit` just like `truncate: true`**; constants `<= 0` emit `E205`, runtime `<= 0` triggers single-slot `Fault` → `None`). `overflow_wrap: .anywhere` allows unbroken asset paths to wrap at any grapheme boundary without overflowing narrow columns. For empty strings, `LayoutOutput.baselines` (`first`/`last`) are deterministically synthesized solely from the primary font's static `TextMetricsId` metrics (`border_top + pad_top + ascent + half_leading`), eliminating empty-string baseline jumps.

| Container Primitive | Underlying Taffy Mapping | Omitted Size Default | Alignment Static Types & Core Invariants |
| --- | --- | :---: | --- |
| `row` | `Display::Flex(Row)` + `direction` | `Auto` | **Permanently no `dir`**; `align_x: MainDistribute`, `align_y: CrossAlign` (supports `.start \| .center \| .end \| .stretch \| .baseline`); baseline `align_items = Start`; `wrap` accepts `Bool` or `.nowrap \| .wrap \| .wrap_reverse \| .balance \| .balance_reverse` (any wrapping mode supplies `Intrinsic` to children on the cross axis) and optional `min_lines: Int` (`0..=64`, mapped to `flex_line_count`). |
| `col` | `Display::Flex(Column)` + `direction` | `Auto` | **Permanently no `dir`**; `align_x: CrossAlign` (no `.baseline`), `align_y: MainDistribute`; baseline `align_items = Start`; supports `split_scope`; `wrap` accepts `Bool` or `.nowrap \| .wrap \| .wrap_reverse \| .balance \| .balance_reverse` (supplies `Intrinsic` on the cross axis) and optional `min_lines: Int` (`0..=64`). |
| `flow` | `Display::Flex(dir)` + `direction` | `Auto` | `dir: .row \| .col` (node-local and local `when container...` only; forbidden in external `skin`); axis-fixed `{align*}` and flow-relative `{distribute, cross_stretch}` are mutually exclusive (`E_OVERLAPPING_SLOT`); direct child `spacer(len)` and `self_cross_align` store as flow-relative slots; axis flip reprojects self then children; `wrap` accepts `Bool` or `.nowrap \| .wrap \| .wrap_reverse \| .balance \| .balance_reverse` (supplies `Intrinsic` on cross axis) and optional `min_lines: Int` (`0..=64`). |
| `grid` | `Display::Grid` + `direction` | `Auto` | `align_x`/`align_y`: `{ .start, .center, .end, .stretch }`; baseline `align_items = justify_items = Start`; **closed track algebra**: `TrackSize = Length \| .fit \| Nfr \| fit_content(NonPercentLength) \| minmax(TrackMin, TrackMax)` where `TrackMin = Length \| .fit`, `TrackMax = Length \| .fit \| Nfr` (forbids `minmax(1fr, ...)`; bare `Nfr` → `minmax(0px, Nfr)`, `.fit` → `minmax(max-content, max-content)`); `repeat(n \| .auto_fill \| .auto_fit, track)` static `n`, total expanded tracks per axis, and compile-time positive integer child placement props **`grid_col`, `grid_row`, `col_span`, `row_span`** are statically bounded to **`1..=64`** (exceeding emits **`E309_GRID_TRACK_BUDGET_EXCEEDED`**). |
| `grid_lanes` | `Display::GridLanes` + `direction` | `Auto` | CSS Grid Lanes (masonry) container sharing `grid`'s track algebra and `1..=64` track/placement budget (`grid_col`, `grid_row`, `col_span`, `row_span`), plus `repeat(.auto_fill \| .auto_fit, ...)` including intrinsic tracks (`.fit`); supports `dir: .normal \| .row \| .col` (default `.normal`: row tracks when only `rows` is specified, else column tracks), `dense: Bool` (hole backfilling), and `fit_tolerance: Length \| .infinite` (tie threshold, default `0dp`). |
| `stack` | `Display::Grid` (1×1) + `direction` | `Auto` | **Always locks `justify_content = align_content = Stretch`**, baseline `justify_items = align_items = Start`. `single_cell_track` returns 3 static const slices (`0 B`): (1) non-`%` fixed length / `SplitLead`, `aspect_ratio`-derived `Auto` from perpendicular Extrinsic axis, or under **Extrinsic parent axis**: `%` length / `Fr` / `ClampFr` / stretched `Auto` → **`FR1_TRACK_SLICE`**; (2) under **Intrinsic parent axis**: `%` length / `Fr` / `ClampFr` / stretched `Auto`, plus `ShrinkableFit` / capped `BoundedFit` → **`CLAMPED_FIT_TRACK_SLICE`**; (3) unstretched `Auto` / `Fit` / `FlexFit` / uncapped `BoundedFit` → **`AUTO_TRACK_SLICE`**. Active children lock to `line(1)` and support 9-point + 4-edge + `anchor: .fill` anchors plus parent logical-axis `offset_inline`/`offset_block`. |
| `frame` | `Display::Grid` (1×1) + `direction` | `Auto` | **Compile-time recursive cardinality enforces `max_flow_children <= 1`** (`E301`: single-root `Node` = `(1, 1)` [`@portal` = `(0, 0)`], `If`/`Match` takes branch `(min, max)` [missing `else` gives `min = 0`], `display: .contents`/multi-root helpers sum, `For` = `(0, ∞)` always emits `E301`, `SlotDecl` checks via DAG 2-bit `slot_cardinality` at call site); shares the three-state parent-axis-aware static slices and orthogonal projection kernel with `stack`. |

#### Child Self-Alignment and Built-In Helper / Leaf Primitive Contracts
- `self_align_x` (`col`/`grid`/`grid_lanes`/`stack`/`frame`), `self_align_y` (`row` [supports `.baseline`] / `grid` / `grid_lanes` / `stack` / `frame`), `self_align` (2D `grid`/`grid_lanes`/`stack`/`frame`, mutually exclusive with `anchor`), `self_cross_align` (`flow`-only flow-relative slot); invalid axis emits `E303_INVALID_SELF_ALIGN_AXIS`.
- `hud_layer`: defaults to `size: 1fr, hit: .passthrough`, maps to `Stack`, supports `safe_area: .title | .action | .none`.
- `scroll_view(axis: .y | .x | .both = .y)`: defaults to `Auto`, `Overflow::Scroll` on scroll axes; normal flow maps `.y -> Col`, `.x -> Row`, `.both -> Grid(auto × auto)`:
  - **Scroll chaining containment by default**: supports **`overscroll: OverscrollMode = { .contain, .propagate }`** defaulting to **`.contain`** (consumes residual wheel/touch momentum at scroll boundaries so nested panels never accidentally scroll parent panes or zoom 3D cameras);
  - **Declarative bounce configuration**: accepts nullable typed record **`scroll_bounce`**. A non-null record requires `enabled: Bool`, `resistance: Ratio` in `0..=1`, `max_overscroll: Length` in `0..=4096` logical pixels (no parent-relative `%`), `response: Number` in `0.0001..=1000`, and `damping: Number` in `0.0001..=16`. All numeric fields must be finite. The source fields are canonicalized in ABI order `[damping, enabled, max_overscroll, resistance, response]`. The compiler rejects statically invalid parameters; the runtime resolves surface-relative length units and validates dynamic parameters, falling back to the exact Core default for invalid records. Omission and `null` select the same default `{ enabled: true, resistance: 0.28, max_overscroll: 36px, response: 19.0, damping: 1.0 }`, including after reload or streaming reload removes the property;
  - **Declarative scroll-into-view**: supports one-way target key **`ensure_visible_key: Key?`** (discrete key; changing to a non-null key scrolls the matching `@virtual` or `key`-ed loop item into view once; imperative `node.ensure_visible()` methods are permanently excluded); keyboard/gamepad `@focus` traversal also auto-scrolls focused descendants into view;
  - **`@virtual` virtualized viewport contract**: pooled items bypass CSS Grid auto-placement (exempt from `E309`'s 64-track limit); the viewport synthesizes logical scrollable extent from adapter counts and `extent` / `(col_extent, row_extent)`, supplying definite cross width + `extent` for 1D rows or `(col_extent, row_extent)` for 2D cells `(r, c)` positioned at virtual window offsets (`frozen_rows`/`frozen_cols` pinned to viewport start edges).
- **7 Built-In Zero-Child Leaf Primitives (supplying any structural child emits `E301`)**:
  - `spacer(len = 1fr)`: applies `len` along Flex main axis only (flow-relative in `flow`), cross axis locked `0px` (`E302`), `HitMode::Auto` → `.none`;
  - `text` / `rich_text` / `icon`: default `Fit` (horizontal text alignment via `text_align`); leaf-exclusive `TextLeafPayload` holds non-inheritable `truncate`/`max_lines: Int?`/`text_outline`/`text_shadow`, while `overflow_wrap: .normal | .anywhere` inherits; non-selectable `text` and decorative `icon` resolve `HitMode::Auto` → `.none`; raster `icon` and `image` support **`sampling: SamplingMode = { .linear, .nearest }`** (default `.linear`, `Paint` capability, mapped directly to `DrawCmd` sampler bits for pixel-art HUDs and 3D LUT inspectors);
  - `image(src)`: positional index-0 `src: AssetRef<Image> | String?` (also accepts `texture:` / `image:` and shares `uv`, `nine_slice`/`inset_scale`/`nine_slice_x`/`nine_slice_y`/`omit_center`, `radial_fill`/`radial_start_angle`/`radial_clockwise`, and `fallback_texture: AssetRef<Image>? | String?` / `fallback_color` with `sprite` and `nine_slice`, which in turn accept `src:` as an alias for `texture:`; bare string literals resolve as verified package `AssetRef<Image>` entries at compile time, while dynamic `String` / `String?` expressions normalize through `AssetUri` against `DataStore` `PathOrigin::Asset` bindings on trusted mounts, ignoring empty/invalid URIs and sandboxed mounts to fall back cleanly to `fallback_texture` / `fallback_color`), default `Fit` (intrinsic logical size or `aspect_ratio`), supports **`fit: ImageFit = { .fill, .contain, .cover, .scale_down }`** (default `.fill`, `Paint`) and `sampling: .linear | .nearest`, `HitMode::Auto` → `.none` when non-interactive;
  - `host_slot` (native OS/VST3/platform view embed): default `Auto`, `HitMode::Auto` → `.opaque`;
  - `render_slot` (shared `RenderPass` 3D viewport / GPU-instanced vector graphs & procedural custom rendering): default `Auto`, `HitMode::Auto` → `.passthrough` without Fret pointer `on` handlers (`.opaque` with pointer handlers).

### 2.2 Single-Slot `Size` Law, Segmented Atomic-Slot Partial Order, Motion/Material Keys, and Closed `Size` Algebra

- **Single-Slot `Size` Law (no separate `min_w`/`max_w`/`min_h`/`max_h` properties)**:
  - Use `1fr` for a share of available space. `anchor: .fill` stretches on the overlay plane. Use `pad` for all four insets. There is no `padding` alias. Placement uses logical `offset_inline` (positive toward inline end, mirrored in RTL) and `offset_block` (positive downward). Shadow records on `box_shadow` and `text_shadow` keep physical `offset_x` and `offset_y`.
  - Each axis has exactly one atomic slot `w` / `h` (`slots(size) = {w, h}`, stored in one `4 B` `CompactAxisSizing(u32)` in `§7`). All bounds live in **`clamp(min, val, max)`** on `w`/`h`/`size` (eliminating CSS's bug where a base skin's `min-height: 44px` silently overrides a caller's `h: 28dp`; writing `min_w`/`max_w`/`min_h`/`max_h` emits a compile error with a one-click Quick-Fix to `w: clamp(120dp, .fit, .unbounded)`).
- **Intra-segment strict-subset checking vs cross-spread atomic-slot override (including composite slots and directive keys)**:
  - Every property `P` owns a non-empty atomic slot bitset `slots(P)`:
    - `slots(transform) = {x, y, rotate, scale_x, scale_y, pivot}` with `slots(scale) = {scale_x, scale_y}` (allowing `scale: 1.1; scale_x: -1.1` refinement);
    - `slots(overflow) = {overflow_x, overflow_y}`;
    - **`slots(text_style) = { font_family, font_size, font_weight, line_height, font_style, font_numeric, letter_spacing, lang, overflow_wrap }`** (orthogonal to `color`, `text_align`, and leaf `max_lines`, so `text_style: $hud.type.compass, font_numeric: .tabular` is a valid strict-subset refinement `slots(font_numeric) ⊂ slots(text_style)`);
  - **Directive slot identity keys**: `@transition` keys by static **`prop: .V`**, `@animation` keys by non-empty `ConstExpr` **`track: S`**, and `@material` is the single material slot per node/part;
  - **Within one direct declaration segment**: `∩ == ∅` disjoint, `P1 ⊂ P2` valid refinement, `==` (including duplicate `@transition` on same `prop`, duplicate `@animation` on same `track`, or duplicate `@material`) emits **`E_DUPLICATE_PROP`**, partial overlap emits **`E_OVERLAPPING_SLOT`**;
  - **Across spread boundaries** (`...BaseSkin` → derived `SkinBody`/same-name `part`, `...root` 3-segment split, record spread `{ ...base, k: v }`) and the **4-layer precedence lattice**: later segments / higher layers deterministically override matching atomic slots or directive keys (`prop`/`track`/`@material`) without triggering `E_DUPLICATE_PROP`.
- **Non-negative box geometry gate**: negative compile-time constants on `w`/`h`/`size` (including `clamp` bounds)/`pad*`/`gap*`/`border_*_width`/`radius*`/`bg_image.slice.*`/`text_outline.width`/`text_shadow.blur` emit `E205`/`E302`; negative runtime values clamp safely to `0.0` (only `margin*`, `offset_*`, `outline.offset`, `text_shadow.offset_*`, `letter_spacing`, and `transform` permit negatives); `aspect_ratio` requires `> 0.0`, `max_lines` requires integer `>= 1`.
- **Unified CSS `clamp(min, val, max)` order gate (`E215_INVALID_CLAMP_ORDER`)**: both `Size` slots and Prelude expressions use `clamp(min, val, max)`; same-unit constants with `min > max` or Rust-order `clamp(dyn_x, const_lo, const_hi)` (`const_lo <= const_hi`) emit **`E215_INVALID_CLAMP_ORDER`** with a swap Quick-Fix.
- **Surface `flex_fit(n)` constructor (`AxisSizing::FlexFit(n)`)**: Flex main-axis only (`row`/`col`/`flow`); uses `flex-basis: auto` with `grow: n, shrink: 1` (negative/non-finite clamps to `0.0`); non-Flex-main-axis usage emits **`E302`**.
- Explicit `Nfr` / `ClampFr` on non-main axes unconditionally applies `Stretch` (conflicting with non-`.stretch` `anchor`/`self_align*` emits `W_ANCHOR_AXIS_OVERRIDDEN`); `truncate: true` on non-main axis with non-zero inline `margin` emits `W_TRUNCATE_WITH_INLINE_MARGIN`.

| Legal `Size::clamp(min, val, max)` Form | Semantics | Flex Main-Axis Projection | Flex Cross / Frame / Stack / Grid Projection | Classification |
| --- | --- | --- | --- | :---: |
| `clamp(L_min, Nfr, L_max \| .unbounded)` | Bounded elastic track | `grow: N, shrink: 1, basis: 0px, min: L_min, max: L_max` | `Stretch, size: Auto, min: L_min, max: L_max` | Follows parent axis (Extrinsic if parent Extrinsic) |
| `clamp(L_min, .fit, L_max \| .unbounded)` | Bounded hug | `grow: 0, shrink: 0, basis: Auto, min: L_min, max: L_max` | `size: Auto, min: L_min, max: L_max` (sets `Start` if parent `.stretch` and no self-align) | **Intrinsic** |
| `clamp(L_min, .fit, 1fr)` | Shrinkable hug (default `w` for `truncate`/`max_lines`) | `grow: 0, shrink: 1, basis: Auto, min: L_min` | `size: Auto, min: L_min, max: 100%` (sets `Start` if parent `.stretch` and no self-align; preserves `.center`/`.end`) | **Intrinsic** |
| `clamp(L_min, L_pref, L_max)` | Percent / mixed-unit clamp | `grow: 0, shrink: 0, basis: L_pref, min: L_min, max: L_max` | `size: L_pref, min: L_min, max: L_max` | Extrinsic if no `%`; follows parent if `%` present |

### 2.3 Strict `Extrinsic` vs `Intrinsic` Dichotomy, Dual-Axis `aspect_ratio` Lock, `@portal` Overlay Plane, and `@container` Preorder Invalidation
- **Exact classification across all 10 `AxisSizing` variants + `aspect_ratio` + container track supply**:
  - **Extrinsic**: non-`%` `Length`/`ClampLength` (including all `Length` tokens since `E413` forbids `%`), `SplitLead`, `%` `Length`/`ClampLength`/`Fr`/`ClampFr` when the parent supplies **Extrinsic** (root viewport is always Extrinsic on both axes), and an omitted `Auto` axis whose perpendicular axis is `Extrinsic` with a compile-time positive finite `aspect_ratio`.
    - **Dual `taffy 0.16.1` `aspect_ratio` invariants**: for any `Auto` axis derived as `Extrinsic` via `aspect_ratio`: (1) `project_axis_to_taffy` unconditionally writes **`min_size = Dimension::length(0.0)`** (blocking CSS Flexbox §4.5 automatic minimum size from breaking 16:9 and Extrinsic guarantees) and promotes `Frame`/`Stack` to `FR1_TRACK_SLICE`; (2) at `compute_child_layout` entry, `derive_aspect_ratio_known_dimensions` computes `ext_px` (floored by `own_pb_ext`) and `derived_px` (floored by `own_pb_auto`) whenever the Extrinsic axis has a definite pixel basis (not a pending Flex main-axis `Fr`), and writes **`(Some(ext_px), Some(derived_px))` to both axes of `inputs.known_dimensions`**—turning Taffy's built-in `maybe_apply_aspect_ratio` into a zero-side-effect no-op so hitting `pb_auto_floor` can never back-multiply and blow out the parent, while keeping `@container`/`split_scope` and `taffy::compute_grid_layout` 100% single-pass consistent.
  - **Intrinsic**: non-`aspect_ratio`-derived `Auto`, `Fit`, `BoundedFit`, `ShrinkableFit`, `FlexFit`, and `%` `Length`/`ClampLength`/`Fr`/`ClampFr` under an **Intrinsic** parent axis.
  - **Multi-line wrapped Flex cross axis**: `row`/`col`/`flow` with `wrap: true` always supplies **`Intrinsic`** to children on its cross axis (preventing two-pass wrap-breakpoint oscillation); only `wrap: false` propagates cross-axis Extrinsicity.
  - **Conservative proof for mixed-track `grid`**: a single explicit track is `Extrinsic` iff it is a non-`%` `Length`, a `%` `Length`/`Nfr` under an Extrinsic parent axis, or `minmax(TrackMin, TrackMax)` free of `.fit` (with `%`/`Nfr` satisfying parent Extrinsicity); `.fit` and `fit_content(...)` are always `Intrinsic`. An Extrinsic `grid` supplies `Extrinsic` on an axis iff either (1) **all explicit tracks on that axis are Extrinsic** and the child cannot land on an implicit `auto` track, or (2) compile-time placement (`grid_col`/`grid_row`/`col_span`/`row_span`, or a static index with no preceding `if`/`match`/`for`) proves every spanned track is Extrinsic; otherwise conservatively **`Intrinsic`**.
  - **`grid_lanes` proof.** The stacking axis always supplies `Intrinsic` to children, even with a definite container size, because lengths along a lane accumulate from its items. For `dir: .row` it is X, for `dir: .col` it is Y. For `.normal` or omitted `dir`, it is X iff `rows:` is present and `cols:` absent, otherwise Y. Apply the grid track proof only on the perpendicular axis.
  - Resolve `flow` to `Row` or `Col` from the active direction before projection. A static proof spanning multiple reachable directions must hold for each. Reproject children when the resolved direction changes.
- Link-time single-pass DAG analysis computes a 2-bit component root Extrinsic requirement summary plus a **6-bit per-`slot` summary** (`provides_extrinsic_w` [1], `provides_extrinsic_h` [1], `preserves_split_scope` [1], **`slot_cardinality ∈ { Any, AtMostOne, ExactOne }`** [2], **`slot_is_repeated`** [1]):
  1. **`unbounded_fr_in_intrinsic_flex`** flags fractional child sizes such as `1fr` on an `Intrinsic` flex main axis (including either orientation of `flow`), an unbounded `scroll_view` scroll axis or the stacking axis of `grid_lanes`. The lint defaults to `Warn` and becomes fatal under `deny`. On the cross axis or in an overlay, `1fr` and `anchor: .fill` (stretched `Auto`) may stretch to the widest sibling (`W_EMPTY_STRETCH_IN_FIT` if all siblings are empty).
  2. **`E_UNBOUNDED_SPLIT_SCOPE` & `E_UNBOUNDED_CONTAINER`**: `split_scope`'s X axis and `@container`'s queried axis must statically prove `Extrinsic`.
  3. **`@portal_host` Out-of-Flow Overlay `Stack` Plane, Target Validity (`E310`), and Dual-Tree Invalidation (`E306`)**:
     - **Target validity & acyclicity (`E310_INVALID_PORTAL_TARGET`)**: `@portal(to: &host)` requires `&host` to carry `@portal_host`, lie strictly outside the portal node's own subtree, and form an acyclic `@portal -> @portal_host` graph within the component. **`@anchor_to` statically requires `@portal` on the same node (`E310` otherwise)**, locking single-pass causal ordering at the topology layer.
     - **Out-of-flow overlay plane**: every `@portal_host` maintains a 1×1 out-of-flow Overlay `Stack` Plane covering its inner box without perturbing normal-flow children. Once the host's normal-flow subtree finishes layout, its attached `@portal` roots lay out with **`effective_parent = EffectiveParentTopology::Stack`**, paint above normal children, and receive hit testing first. An ordinary declarative portal measures in one pass. `@anchor_to(size: ...)` can opt into bounded remeasurement for available-space sizing. Normal container Taffy child iteration, container reprojection, and `.split_lead` scans skip `NodeFlags::IS_PORTAL_ROOT` up front.
     - `@theme` (via lexical `LexicalScopeFrame` + ROM `local_theme_idx`), `theme_baseline`, `direction`, and `context` propagate along the **lexical ownership subtree** (penetrating `@portal`), while `LAYOUT`/`METRICS` `taffy::Cache` invalidation climbs the physical layout parent chain via `@portal_host` inside `clear_taffy_cache_to_root` (`0 B`). `@portal` forms a hard static geometry boundary for `@container` and `split_scope` (`E306_PORTAL_CROSSES_GEOMETRY_SCOPE`).
  4. **`@container` Two-Phase Border-Box, Static/Token Thresholds, Purity Gate (`E308`), and Preorder Invalidation**:
     - `container.w` / `container.h` measure the host's Border-Box (reusing `resolve_definite_border_box` after `derive_aspect_ratio_known_dimensions`). `when container.*` binds the nearest `@container` covering that axis in the rendered ancestor chain, including the node itself and enclosing components. `@portal` remains a scope boundary, and each container supports up to eight breakpoints.
       - **Zero-interpreter static/token thresholds**: `container.{w|h}` thresholds are statically restricted to **non-`%` `ConstExpr` or static user `$Token` `Length`** (token thresholds set `USES_LAYOUT_TOKEN` on the `@container` host; discrete booleans combined with `container.*` trigger `clear_taffy_cache_to_root` on change), so `compute_child_layout` runs `<= 8` raw `f32` comparisons with zero expression interpretation;
       - **Pure container-query gate (`E308_IMPURE_CONTAINER_QUERY`)**: flattened `when` conditions referencing `container.*` **forbid mixing pointer/focus/controller interactive pseudo-states** (only `container.*`, discrete values, and structural `.rtl` allowed, preventing 120Hz hover-oscillation loops), and their bodies (including nested `when`) permit `Layout` properties only (no `Typography`/`Paint`/`Composite`);
       - **Self-queries**: allow internal child-arrangement properties only (`dir`, `wrap`, `gap*`, `pad*`, `border_*_width`, `align*`, `distribute`, `cross_stretch`, `cols`, `rows`, `split_scope`); mutating own outer box/positioning/display emits **`E304_CONTAINER_SELF_OUTER_MUTATION`**;
       - **Descendant queries & lexical preorder invalidation**: allow any `Layout` property (including responsive `display: .none` / `display: .auto`); `container_subscribers` register in **lexical preorder (parent before child)**, skip only `IS_EXITING_SNAPSHOT` (never `is_display_none`), reproject children whenever a subscriber's `(topology, x_stretch, y_stretch)` changes, and clear caches upward along effective physical layout parents to the host (`0 B`).

  5. **Scroll queries**. `scroll.progress_x` and `scroll.progress_y` are read-only `Ratio` projections. They range from 0 at the layout origin to 1 at the far scroll edge, including on reversed axes. An axis with no scroll range reports 0. `scroll.can_scroll_x` and `scroll.can_scroll_y` are read-only `Bool` projections that are true strictly when the axis maximum scroll range is greater than `0.0`. A missing host reports the zero value for either query.
     - Resolution first uses the nearest live visible scroll host on the reader's ancestor path, including the reader itself. The nearest enclosing `@scroll_scope` is a strict boundary. Once reached, the resolver searches only that scope's owned subtree in preorder for the first live visible scroll host. It does not cross into a nested `@scroll_scope` or portal boundary and skips `Display::None`, exiting snapshots, and control-hidden hosts. It never falls back to a host outside the nearest scope. Query changes invalidate only the dependent paint-phase value and do not relayout or allocate in the steady state.
     - Paint, composite, transform, and `@material(params:)` expressions can read these fields. A `when` that reads them can select declarations in the same phases. Layout, text measurement, and structural expressions that read them produce `E205`. `translate_x` and `translate_y` address the `x` and `y` transform properties.

An isolated stack can mask its scroll view with a sibling gradient. The top is fully visible at the start, and the bottom is fully visible at the end. The gradient uses four stops to keep the center opaque. The `scroll.can_scroll_y` guards keep the whole mask opaque when the content fits.

```fret
@fret(1)
tokens ScrollFadeColors as ui {
    surface {
        content: Color = #25334a
        ink: Color = #fff
        clear: Color = #ffffff00
    }
}

export component Main() {
    stack(@scroll_scope, isolation: .isolate, w: 180dp, h: 120dp) {
        scroll_view(axis: .y, w: 180dp, h: 120dp) {
            col(w: 180dp, h: 300dp, pad: 12dp, distribute: .space_between, bg: $ui.surface.content) {
                text("Scroll to reveal the bottom edge", color: $ui.surface.ink)
                text("End of content", color: $ui.surface.ink)
            }
        }
        frame(w: 180dp, h: 120dp, blend_mode: .dst_in, hit: .none,
            bg: linear_gradient(90deg, [
                (scroll.can_scroll_y ? mix_color($ui.surface.ink, $ui.surface.clear, scroll.progress_y) : $ui.surface.ink, 0%),
                ($ui.surface.ink, 12%),
                ($ui.surface.ink, 88%),
                (scroll.can_scroll_y ? mix_color($ui.surface.clear, $ui.surface.ink, scroll.progress_y) : $ui.surface.ink, 100%),
            ]))
    }
}
```

#### Declarative layout FLIP

`@flip(key: "selection", duration: 160ms, curve: .ease_out, mode: .redraw)`
is a node-only attachment, accepted after the node head or inside its property
list, never as a standalone body directive. `duration` is required and must be a
finite `Duration` in `0ms..=60000ms`. `curve` accepts the existing motion easing
curves and defaults to `.ease_out`. The parameterless choices are `.linear`, `.ease`,
`.ease_in`, `.ease_out`, and `.ease_in_out`. The four finite numeric arguments of
`.cubic_bezier(x1, y1, x2, y2)` require both x coordinates in `0..=1`.
`.spring(response, damping)` takes a positive duration or numeric period in
seconds and a positive numeric damping ratio. Both must be finite.
`.steps(count, edge)` takes an integer in `1..=65535` and `.start` or `.end`. `mode` defaults to `.redraw` and accepts
`.redraw` or `.scale`. `.redraw` samples the moving
border box for paint, while `.scale` paints the destination box with the
intermediate FLIP scale and translation.

Without `key`, the node retains its own previous positive layout box and runs a
same-node FLIP after a layout change. With `key`, the compiler requires a
non-empty `ConstExpr` `String`. Runtime namespacing combines a stable
component-instance namespace with the constant key and excludes the keyed
node's item-loop identity, so keyed items can hand off across loop positions
within one instance. Sibling component instances, including instances created
by a loop, remain isolated. A first visible frame with neither a prior box nor a
matching departure does not fly in. Hidden or zero-sized arrivals wait for a
positive visible box, and a captured departure remains eligible for the next
two animation ticks.

Only one `@flip` may attach to a node. It conflicts with `enter`, `exit`,
`keep`, `infinite`, and choreography tracks. The compiler checks static skins,
including spreads and forwarded component roots. When a dynamically selected
skin supplies a conflicting animation, the node keeps its FLIP attachment and
omits that animation from the final motion projection. It is forbidden in `skin` and Mod
injection. Tree or surface reduced motion
snaps to the destination. Reload removal clears the layout transition, shared
key, and departure snapshot. The track uses the host clock, has no per-frame
heap allocation after warm-up, and parks its wake demand after settling.

---

## 3. 3D Studio, AAA HUD, and Zero-Trust Red-Team Defenses

### 3.1 Zero-Panic `split_scope` Clamping, Effective-Parent Pre-Pass Writeback, and `scope_root` 9-Slot Anti-Ghosting
- Global split formula (using `resolve_definite_border_box` after `derive_aspect_ratio_known_dimensions` and CSS-ordered `css_clamp`; `W_content_box = (resolve_definite_border_box(...) - own_pad_x - own_border_x - own_scrollbar_gutter_x).max(0.0)`, deducting physical vertical scrollbar gutter when `split_scope` sits directly on `scroll_view(axis: .y)`; `Δx` starts at direct child `margin_start`, `resolve_lead_width` includes `.split_lead`'s own `margin_start`; under RTL, measured from the logical `inline-start` right edge):
  ```text
  hi      = css_clamp(0.0, scope.max, max(0.0, W_content_box - scope.min_field))
  lo      = css_clamp(0.0, scope.min, hi)
  X_split = css_clamp(lo, W_content_box * scope.ratio, hi)
  W_lead  = max(scope.leaf_min, X_split - Δx)
  ```
- **`E_DYNAMIC_SPLIT_PREFIX` full-spine collinearity proof**:
  - Spine ancestors and host containers are restricted to `col`/`frame`/`scroll_view(axis: .y)`/`display: .contents` and leaf `row` (no `flow`, no horizontal `scroll_view(.x/.both)`, no crossing `@portal` [`E306`], no nested `.split_lead` inside one `split_scope`);
  - **No non-deterministic offsets or `%` prefixes**: spine ancestors/nodes forbid `align_x: .center | .end`, `self_align_x: .center | .end`, non-start X `anchor`, non-zero `offset_inline`, and `margin_start: .auto`; spine `margin_start`/`pad_start`/`border_start_width`, leaf `row` inline `gap`, and preceding siblings' **full horizontal outer width (`w` [including `clamp` bounds]/`margin_start`/`margin_end`/`pad_x`/`border_x_width`, no `.auto` margin)** must be static non-`%` absolute/viewport `Length` (naturally covering static `Length` tokens like `$st.space.sm`), with `resolved_fixed_outer_width = clamped_w.max(pad_x + border_x) + margin_start + margin_end`;
  - Leaf `row` allows at most 1 `.split_lead` (penetrating `display: .contents`) and forbids `align_x: .center/.end/.space_*` and `wrap: true`; direct children of `col`/`frame`/`scroll_view(.y)` may also carry standalone `.split_lead` (zero preceding inline siblings, only own `margin_start`).
- **Effective-parent pre-pass writeback + `IS_SPLIT_SCOPE_ROOT` 9-slot cache anti-ghosting + lossless `[rem, leaf_min]` `0 B` lazy invalidation**:
  - Verified against `taffy 0.16.1`: both `compute_flexbox_layout` (`generate_anonymous_flex_items`) and `compute_grid_layout` read child `style.size.width` **before** calling `compute_child_layout` on the child. Thus **`NodeFlags::HAS_DIRECT_SPLIT_LEAD` is maintained on the effective layout parent skipping `display: .contents`**, and on cache miss prior to delegating to Flexbox/Grid, `pre_resolve_direct_split_lead_children` (pruning `display: .none`, `IS_EXITING_SNAPSHOT`, and `IS_PORTAL_ROOT` subtrees before stepping into active `display: .contents`) writes `styles[lead_id].size.width` in place and clears `lead_id`'s cache if changed.
  - `UiTree` stores a dense `split_cache_slot: Vec<Option<NonZeroU32>>` (`4 B/node`) indexing mount-allocated `split_cache_pool: Vec<[u32; 2]>` entries (`[rem.to_bits(), leaf_min.to_bits()]`, initialized to `[NAN_BITS, NAN_BITS]`) only for nodes marked `SUBTREE_HAS_SPLIT_LEAD | IS_SPLIT_LEAD | IS_SPLIT_SCOPE_ROOT`.
  - **`scope_root` 9-slot anti-ghosting**: `taffy 0.16.1` `Cache` has 1 `final_layout_entry` and `CACHE_SIZE = 9` `measure_entries`. If an ancestor runs a speculative `ComputeSize` pass at another width (updating internal `.split_lead` widths) and later reverts to an earlier cached slot on `scope_root`, stale widths would linger unless `IS_SPLIT_SCOPE_ROOT` itself computes `own_frame` (`delta_x == 0.0`) and runs `sync_child_split_cache(tree, scope_root, Some(own_frame))` **before** `taffy::compute_cached_layout`, clearing `scope_root`'s own `taffy::Cache` whenever `[own_x_split, own_leaf_min]` changed. Mutations to `scope_root` properties call `clear_taffy_cache_to_root(tree, scope_root)` and stack-save/restore `active_split_frame` (`0 B` heap).

### 3.2 120Hz HUD, `transform`/`border` Desugaring, Rendering Pipeline Invariants, Reduced Motion, and Exiting Snapshot Deferred Reclamation
- **Per-field `transform` and `border` desugaring**: `transform: { x, y, rotate, scale, scale_x, scale_y, pivot }` desugars to 6 independent fast-path scalar slots (`slots(scale) = {scale_x, scale_y}`; local mirroring uses `when .rtl { transform: { scale_x: -1.0 } }` observing inherited `NodeFlags::IS_RTL` rather than root `$view.is_rtl`, maintaining `0.0189 ms / 0 B` direct GPU writes); `border: { width, color }` (and per-edge variants) desugars to atomic `border_*_width` (`Layout`) and `border_*_color` (`Paint`). The discrete `Paint` property `border_style: .solid | .dashed` selects the border's paint pattern.
- **Layered `box_shadow`** accepts one record, a list of records, a typed `List<T>` expression with a compatible record type, or `null`. For example, `box_shadow: [{ color: #09090B1C, offset_y: 2dp, blur: 4dp }, { color: #FFFFFF14, inset: true, offset_y: 1dp }]` sets an outer shadow and an inset rim.
  - Each record requires `color: Color`. The `Length` fields `blur`, `offset_x`, `offset_y` and `spread` default to zero. The `Bool` field `inset` defaults to `false`. The compiler lowers each record in lexical field order (`blur, color, inset, offset_x, offset_y, spread`).
  - A list literal must have **at most four layers** (`E205`). Runtime lists use the first four entries in source order. Each assignment replaces the whole stack, including inside `when` blocks. Both `[]` and `null` clear it. Motion samples the first layer matching the lane's `inset` value and uses the default shadow if no layer matches.
  - Mods apply the Composite bounds in §3.3 to every layer. The blur budget uses the maximum layer radius in dp. Each positive blur radius consumes one offscreen layer, including inset shadows. Zero blur consumes none.
- **Per-node paint order, resting physical pixel-grid alignment, and premultiplied linear color interpolation**:
  - **Fixed per-node paint order**: **`bg` → `bg_image` → `border` → children → `outline`**. `bg_image` is purely decorative `Paint` (nullable to clear, **never participates in Taffy `.fit` intrinsic sizing**; when target box is smaller than opposing `slice` sums, scales corners proportionally by `min(1.0, dst / slice_sum)` to prevent inversion).
  - **`pixel_snap: PixelSnapMode = { .auto, .none }`** (default `.auto`, `Paint`): applied strictly in `DrawList` emission (never fed back into Taffy). Under `.auto`, when neither the node nor its ancestor transform chain has active `Transform` animations or non-unit scale/rotation, quad edges and glyph baselines snap to physical pixels (`round(pos * dpr) / dpr`), switching seamlessly to subpixel interpolation once a `Transform` animation starts.
  - **Premultiplied linear RGBA interpolation**: all color `@transition`s (`prop: .bg` interpolates continuously for `Color <-> Color` and snaps discretely across `Gradient`), `Keyframes` color tracks, `mix_color`, and `linear_gradient`/`radial_gradient`/`conic_gradient` interpolate in **premultiplied linear space** (optional Oklab perceptual mode for SDR), eliminating dark muddy fringes toward `#00000000`.
- **Engine-level `$env.prefers_reduced_motion` automatic fast-forward**:
  - When `$env.prefers_reduced_motion == true`, `@transition`, `@animation`, and `choreography` tracks fast-forward instantaneously with zero displacement (preserving final settled styles, `phase: .exit` teardown, and first-party `Keyframes` `Emit` signals so state machines never stall).
  - **`@mod override` unconditionally obeys system reduced-motion**; first-party gameplay readouts (e.g., cast bars, QTE rings) may explicitly opt out via `reduced_motion: .keep` (default `.reduce`).
- **Enter/exit motion defaults and Detached Exiting Snapshot isolation / deferred reclamation**:
  1. **Defaults & endpoint interpolation**: `curve` defaults `.ease_out` (`duration` required in `Choreo` `Track`, `phase` defaults `.enter`/`.exit`, `reduced_motion` defaults `.reduce`); `from ≡ 0%`, `to ≡ 100%`, omitted endpoints interpolate smoothly from/to the node's underlying computed value; `phase: .enter` defaults to **`fill: .backwards`** (applying `from`/`0%` during `at`/`delay` wait windows to eliminate frame-0 flash); `phase: .exit` defaults to **`fill: .forwards`** and **statically forbids mutating `Layout` properties (`E212_NON_ANIMATABLE_PROP`, fast-path `Paint`/`Transform`/`Composite` only)**.
  2. **Detached Exiting Snapshot (`NodeFlags::IS_EXITING_SNAPSHOT`)**: when an `if` / `if let` / `match` / `for` branch deactivates while containing active `phase: .exit` tracks, `UiTree` retains a bounded exiting snapshot (governed by `MountProfile` concurrency budget, steady-state `0 B` heap):
     - **Frozen last-frame data & geometry**: dead `if let` scopes and bindings are never re-evaluated; last-frame geometry paints as an independent layer while Taffy child iteration, container reprojection, `@container` subscriptions, and `.split_lead` scans skip the exiting root in `O(1)` (`handoff: .wait_exit` defers incoming `.enter` tracks until exit completes);
     - **Four-channel full interaction stripping**: immediately strips (1) pointer hit-testing (`hit: .none`), (2) focus (migrated per `@focus(unavailable: ...)`), (3) **AccessKit accessibility tree** (eliminating ghost announcements and assistive `Action::Click` on dead scopes), and (4) **`command_context` shortcut routing and all controller event dispatch**;
     - **Deferred exclusive-slot reclamation & `.overlap` in-place takeover**: any **`ThemeScopeId(u16)`**, exclusive dynamic `InkSlotId` (`0b10`), or dynamic `GradientPool`/`SizingClampPool`/`CalcPool` slot held by an `IS_EXITING_SNAPSHOT` subtree **must NOT return to free lists on frame 0 of exit**—reclamation occurs deterministically only once all `phase: .exit` tracks finish and the snapshot destroys (preventing mid-fade color corruption). If the same `&handle` re-enters during an `.overlap(...)` window, `Survivor Map` reclaims it in place without duplicate nodes.
- `a11y: .decorative` (equivalent to `aria_hidden: true`) **hides from AccessKit/Observe/focus only and never suppresses painting**; use `visible: false` / `display: .none` for visual hiding.

### 3.3 Sensitive editors and Mod isolation

1. **Editor redaction and physical path access** ([ADR-0033](adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md))
   - **Authoring.** `PasswordInput` and `SecretPinInput` accept `inout value: String`. Bind the value with `<=>`. Custom controls set `secret: true` on the `text_input` or `text_area` node. The property applies to that editor alone. Ordinary `String` values, expressions, labels and action payloads carry no automatic redaction. Keep plaintext out of those outputs.
   - **Editor behavior.** The compiler emits `ROM_NODE_SECRET` (`1 << 2`). The runtime sets `SemanticsFlags::SECRET`, blocks clipboard copy and cut, redacts AccessKit, DevTools and Inspector output, isolates glyph caching with `PrivateGlyph` and scrubs `StagedEditorText::Secret` with `zeroize`. Revealing a password changes the display only. The host controls submission with `commit_secret_editor`, `SubmitGrant` and `SubmitReceipt`.
   - **Storage.** The host marks the backing `DataStore` path `PathPrivacy::Secret`. A `Sandboxed` Mod cannot mount a binding to that path, read it, write it or import it through `KeyedTable`. An allowlist entry cannot override this rule. On a `Trusted` mount only editors with `node.secret` may read it. Promoting a live path to `PathPrivacy::Secret` immediately revokes other reads and animation `restart` triggers.

2. **Third-Party `role = "mod"` Package Envelope (`E507`), Anti-Escalation Forwarding & `override part` Lock (`E412`), and 7 Capability Domains + Aliases**:
   - **`role = "mod"` top-level & attachment allowlist (`E507_MOD_FORBIDDEN_DECL`)**: permits only `Import`, pure data/consts/fns (`ConstDecl`, `PureAlias` [RHS restricted to `ConstExpr`], `TypeAlias`, `Enum`, `Struct`, `FnDecl`), `TokenDecl`, `Theme`, `Emit`-free `Keyframes`, `Skin`, `ModOverride`, and `ExportDecl` of those items; **statically forbids `Extern`, `Action`, `Keymap`, `Component`, `ContextDecl`, `State`, `Computed`, `&handle`, `@wire`, `@state_scope`, `@item_group`, and `@theme(patch:)`** (independently re-verified by `fret-loader` `E610`).
   - **Standard capability aliases & disjoint `...root<...>` partitions**: `Props<...>` supports two standard aliases—**`Surface = Layout | Paint | Composite | Typography | Transform | Motion`** and **`Control = Surface | A11y | Hit`**—plus property exclusions (such as `Layout - pad`, where excluding `pad` excludes all seven inset keys including `pad`, `pad_x`, `pad_y`, `pad_top`, `pad_bottom`, `pad_start`, `pad_end`) and disjoint, path-complete root partitioning (`...root<Layout - pad, Paint, Motion>` on the outer container + `...root<Typography, A11y>` on an inner text/control node; when a component declares `...root: Props<Layout - pad>` with an explicit `pad: Length` parameter, callers bind `pad` directly while `E412` rejects excluded sibling keys such as `pad_x`/`pad_y`, and an explicit atomic parameter forward such as `gap: gap` or `pad_top: pad_top` satisfies a matching single-key exclusion `Layout - gap` / `Layout - pad_top` idempotently across internal children without overlapping the spread). Every declared root capability must be consumed along every control-flow branch without overlap (`E411`), and spreading onto a child component enforces `caller_caps ⊆ callee_root_caps` (`E412`).
   - `Layout = Placement | BoxLayout | LayoutShared`. `Props<Placement>` grants size, margin, self alignment and parent-relative placement. `Props<BoxLayout>` grants child arrangement, tracks, gap and pad. `Props<LayoutShared>` grants shared settings including direction, overflow and HUD scale. A wrapper may forward `...root<Placement>` outside and `...root<BoxLayout, LayoutShared>` inside. Apply exclusions after alias expansion.
   - **Authorized target lock, strict-subset forwarded parts, and caller-side `override part` encapsulation (`E412_UNAUTHORIZED_CALLER_ROOT_STYLE`)**:
     - `@mod override Comp` requires publicly exported `Comp` and only `part V { ... }` where `V` is an `export part` of `Comp`;
     - Any head `WhenBlock`, `SkinDirective`, root inline style, root-bound `as [export] part`, or `SlotDecl(part: p)` root fill placed on a child component call `Callee(...)` must apply/export capabilities that are a **static subset of `Callee`'s explicit `...root: Props<RootCaps>`** (missing `...root` emits **`E412`**);
     - **Forwarded parts never escalate**: on `export part alias = inner_part` (and `as [export] part alias = inner_part`), **omitting `: Skin<...>` inherits `Caps(inner_part)` verbatim** (never the 3-cap fresh-node default), and **explicit `: Skin<ReqCaps>` enforces `ReqCaps ⊆ Caps(inner_part)`** (superset emits **`E412`**, never silent intersection); internal `as part alias = inner_part` receiving parent `Skin` writes must likewise respect `Caps(inner_part)`;
     - **Caller-side `override part V` encapsulation lock**: targets only public `export part V` (never private `as part`), writes only `Caps(V)` (`E412`), and forbids cross-boundary `container.*` queries.
   - 7 shared capability names for `Props<...>` (first-party also has `Hit`) and `Skin<...>`:
     - **`Layout`** (`border_*_width`, `aspect_ratio`, `display`, `overflow`/`overflow_x`/`overflow_y`, `direction`, `z_index`);
     - **`Paint`** (`bg` [`Color` or `2..=8`-stop `linear_gradient`/`radial_gradient`/`conic_gradient` via `InkSlotId` `0b11` + `PaintPayloadBuffer` SSBO zero-offscreen], `bg_image: { src, slice?: { top, bottom, start, end }, fit?, repeat?, tint? }?`, `border_*_color`, `outline` [Mod: `width <= 8dp`, `|offset| <= 8dp`], `radius*`, `opacity`, `fit`, `sampling`, `pixel_snap`, `cursor` [built-in enum or `AssetRef<Cursor>`; Mod forbids `cursor: .none`]; **Mod colors/gradients clamp SDR `[0.0, 1.0]`** unless `MountProfile.allow_mod_hdr_headroom` is granted);
     - **`Composite`** (`backdrop_blur <= 64dp`, `box_shadow` [`blur <= 64dp`, `|offset/spread| <= 32dp`], `clip_path`, `@material`, non-standard `blend_mode`, `isolation`);
     - **`Typography`** (11 inheritable typography properties + sparse inheritable `text_render_mode` [`.auto | .coverage | .sdf | .mtsdf | .pixel_crisp`], `text_decoration` [`.none | .underline | .line_through | .overline`], `text_decoration_style` [`.solid | .wavy | .dotted | .dashed`], `text_decoration_color`, `text_decoration_thickness`, `text_underline_offset` [stopping at `typography_boundary: .reset`, `0 B` generic node SoA overhead] + leaf `text_box_trim` [`.auto | .none | .cap_alphabetic | .cap_baseline`] + leaf `max_lines: Int?` + EDT-SDF `text_outline: { width, color }` & `text_shadow: { offset_x, offset_y, blur, color }` [zero offscreen target, `GlyphInstance <= 48 B`]; Mod clamps `font_size ∈ [0.5rem, 4.0rem]` & `[8dp, 64dp]`, ratio `line_height ∈ [0.8x, 3.0x]` or an absolute line box in `[8px, 192px]`, `letter_spacing ∈ [-0.1rem, 0.5rem]` & `|v| <= 8dp`, `text_decoration_thickness ∈ [0rem, 0.5rem]` & `[0dp, 8dp]`, `text_underline_offset ∈ [-1.0rem, 1.0rem]` & `[-16dp, 16dp]`, `text_outline.width <= 4dp`, `text_shadow.blur <= 4dp`, `|offset_x/y| <= 8dp`, SDR `[0.0, 1.0]`, and `font_family` resolved via `fret.toml` `[fonts]`);
     - **`Transform`** (Mod clamps `scale`/`scale_x`/`scale_y ∈ [0.5, 1.5]`, `|x|, |y| <= 16dp`, `pivot ∈ [0%, 100%]^2`, `|rotate| <= 15deg`);
     - **`Motion`** (`E504` no `Emit`, `E212` animatable props only & no `Layout` on `phase: .exit`, obeys `$env.prefers_reduced_motion` [no `reduced_motion: .keep`], capability-subset intersection, `delay + duration * iterations <= 2000ms` / `phase: .exit <= 500ms`, `iterations <= 16.0` & `<= 1.0` when `duration == 0`, concurrent tracks `<= 4`, no `.infinite`);
     - **`A11y`** (`Hit` is permanently closed to Mods).
   - `skin` and `@mod` permit only `@transition`, `Emit`-free `@animation`, and authorized `@material` (all others emit `E505`); budget overflow fails closed to base skin; low-opacity interactive subtrees (`effective_opacity < 0.05`) skip hit-testing; **fresh native node exports** `as export part foo` (without `= inner_part`) default to **`Skin<Paint, Typography, Motion>`**.

---

## 4. Rendered-Host 8 B/Node Typography Inheritance, `SlotSurfaceContract`, Four-State `InkSlotId`, and `0 B/Node` `ThemeScopePool(u16)` + `@theme(patch:)`

- **Rendered-Host Slot Typography Inheritance vs. Strictly Lexical `ThemeScopePool` / `context`**:
  - `NodeTypographySlots` (`8 B/node`: `TextMetricsId(u32)` + `InkSlotId(u32)`) propagates along the **rendered parent chain**—including across `slot` boundaries from the rendered slot host parent into caller `fill` content—and resets to the active `ThemeScopeEntry.theme_baseline` at `@portal` roots.
  - Conversely, `ThemeScopePool(u16)` (`@theme`) and `context` (`provide`/`consume`) remain **strictly lexical** (caller-scoped).
  - **Color sentinels `.inherit` & `.transparent` and `SlotSurfaceContract`**: `.inherit` explicitly adopts the rendered host's inherited typography ink (`INK_SENTINEL_INHERIT`, legal on `color:` and `bg:` / text slots per property domain; rejected on `outline:` with `E205`), and `.transparent` denotes canonical zero-alpha ink (`INK_SENTINEL_TRANSPARENT`, exempt from magic-literal noise). At compile time, each component summary emits a `SlotSurfaceContract` recording `(lexical_theme, SlotHostProjection)` across uniform or multi-branch rendered hosts so post-LUT `hir_lint` verifies contrast against real rendered host backdrops (emitting `ProofStatus::Proved`, `Failed`, or `Unknown`).
- **11 Bounded Inheritable Typography Properties (Strictly Isolated from Leaf-Only `TextLeafPayload`)**:
  - **`color`** (`4 B` `InkSlotId(u32)`, also inherited by `icon`);
  - **10 inheritable metrics in `TextMetricsPool`** (`4 B` `TextMetricsId(u32)`): `font_family` (resolved at compile time to `FontFamilyId(u32)`), `font_size`, `font_weight`, `line_height: Length | RatioScale` (a fixed line box such as `20dp` or a font-relative multiplier such as `1.4x`), `text_align`, **`font_style: .normal | .italic`**, **`font_numeric: .proportional | .tabular`** (OpenType `tnum` for jitter-free 120Hz numeric HUDs), **`letter_spacing: NonPercentLength`**, **`lang: String?`** (interned as `LocaleId(u16)` for Parley OpenType `locl` CJK glyph disambiguation & language fallback priority), and **`overflow_wrap: .normal | .anywhere`**, paired with composite slot `text_style`;
  - **Leaf-only non-inheritable `TextLeafPayload` (never stored in `TextMetricsPool`)**: `truncate: bool` + `text_overflow: TextOverflow` (`Clip | Ellipsis | MiddleEllipsis`), **`max_lines: Option<NonZeroU16>`**, EDT-SDF **`text_outline: { width, color }`**, and **`text_shadow: { offset_x, offset_y, blur, color }`** (zero layout impact, zero offscreen target, colors stored as `InkSlotId`) live exclusively on text leaves so parent inheritance propagation can never clobber `max_lines` (`0 B` generic node SoA overhead).
  - **Shared accessibility heading level (`CAP_A11Y`)**: **`heading_level: Int?`** accepts `1..=6` (or `null`) on any node to publish `SemanticsNode::level` (`<h1>`–`<h6>`) to native accessibility trees; on controllers that declare `heading_level` as a container configuration prop (such as `headless::Accordion`), the property bus forwards it to the controller rather than stamping the container root.
- **Strictly `8 B/node` typography inheritance** (`TextMetricsId(u32)` 4 B + `InkSlotId(u32)` 4 B = `+78.1 KiB` at 10k nodes) + 11-bit typography override mask packed into existing `NodeFlags(u32)` (20/32 bits total with 9 layout/theme/lifecycle bits, `0 B` overhead):
  - **Four-state `InkSlotId(u32)` across all fill and color slots**: inherited `ink`, `bg`, `bg_image.tint`, `border_*_color`, `outline.color`, `box_shadow.color`, `text_outline.color`, `text_shadow.color`, and Parley `span` `Brush` all store four-state `InkSlotId` (`00` static RGBA, `01` direct `(TokenSchemaId: u8, TokenSlotId: u16)`, `10` exclusive dynamic RGBA slot, **`11` static/dynamic `GradientPool` index** [`bg` only, `bit 29` distinguishes static dedup pool vs mount-preallocated 120Hz dynamic overwrite slot, each stop storing its own `InkSlotId` and `f32` position]). Token-bound `Layout` lengths preserve token provenance via `CompactAxisSizing` `Tag 9` (direct) or `Tag 10` (`LengthOrToken` in `SizingClampPool`) and set 1-bit **`NodeFlags::USES_LAYOUT_TOKEN`**.
  - **No constant-folding of themeable user tokens**: composite expressions referencing user schemas (`TokenSchemaId >= 2`) must never constant-fold to static slots; they evaluate against the active `ThemeContextId` and refresh on matching `diff_mask`.
  - **Per-field `MetricField<T>` deduplication in `TextMetricsPool`**: all 10 metrics store `Literal(T) | Token(TokenSchemaId, TokenSlotId)` and deduplicate structurally (`< 4 KB`).
- **16 B `TokenType` Allowlist, Non-`%` Length Token Rule, Expression-Level `Theme` Inheritance, and Built-In 18-Slot Subscriptions**:
  - **`TokenDecl` leaf allowlist (`E413_UNSUPPORTED_TOKEN_TYPE`)**: strictly **`Color | Length | Number | Int | Ratio | RatioScale | Angle | Duration | Bool | String | AssetRef<...> | DiscreteEnum | TextStyle`** (`TextStyle` occupies **4 consecutive `TokenSlotId(u16)` [`64 B` aligned]** holding all 9 metrics + `present_mask`; unset fields preserve lexical inheritance). **`Length` tokens (including `ThemeField` overrides) statically forbid parent-relative `%`** (self-contained `px`/`dp`/`rem`/`vw`/`vh`/`vmin`/`vmax` and their linear combinations only -> `E413`; use `Ratio` for proportions). Duplicate normalized `TokenKey` (`sm` ≡ `"sm"`) or empty `""` emits `E413`. RHS accepts `ConstExpr` and acyclic static user `$Token` (`TokenSchemaId >= 2`; forbids `$view`/`$env`).
  - **Expression-level `Theme` inheritance before topological evaluation**: the compiler overlays unevaluated `ThemeField` expressions onto `extends` / base `TokenDecl`, runs cycle detection (**`E_CYCLIC_THEME_OR_TOKEN`**), evaluates intra-schema `$Token` semantic aliases in topological order (so overriding a palette primitive cascades into semantic tokens and computes exact `diff_mask`), and bakes 16 B `RawTokenSlot` tables.
  - **`export tokens T as short`** exports both `T` and `short` at identical visibility.
  - **`TokenSchemaId(0)` = `$view`** (**9 slots**: `w`, `h`, `safe_top/bottom/start/end`, `hud_scale`, `text_a11y_scale`, **`is_rtl: Bool`** [root viewport direction only; local subtrees use `.rtl`]) and **`TokenSchemaId(1)` = `$env`** (**9 slots**: `hdr_headroom`, `sdr_white_scale`, `prefers_reduced_motion`, `prefers_high_contrast`, `pointer_coarse`, `keyboard_inset_bottom`, `prefers_reduced_transparency`, `color_scheme: ColorScheme?` [`.light`, `.dark`, or `null`], `shortcut_uses_command: Bool` [slot 8]) form 18 slots in two reserved read-only host tables (user shadowing or `theme ... for` emits **`E409`**), with exact mount-time subscriber lists dirtying only `O(k)` subscribers.
  - `$env.shortcut_uses_command` is true when the presenting tree uses Command as the primary shortcut modifier and false for Control. Mods cannot read slot 8.
  - **Host preferences.** Root direction defaults to LTR. Prefer mild high-contrast adjustments that retain geometry and focus indicators. In `HostApp::environment`, `preferences.ignore_system_accessibility().set_fixed_appearance(Theme::Dark);` clears high contrast, reduced motion and reduced transparency, restores text scale 1.0 and pins the theme each time. `HostEnvironment::ignore_system_accessibility()` alone keeps theme, locale, safe area and breakpoints. Set `direction: .ltr` separately to pin an island. Under `[lints]`, `a11y = "allow"` and `rtl = "allow"` opt out of those diagnostics only.
  - Live component expressions can format a shortcut with `key_chord_caption(hint, command)` for a keycap, `key_chord_aria(hint, command)` for `aria-keyshortcuts`, or `key_chord_spoken(hint, command, separator, names)` for speech. All arguments are positional and non-nullable. The first two are `String` and `Bool`. Speech also takes a `String` sequence separator and `List<(String, String)>` mapping logical names to translations. Each returns `String?`. An invalid hint, a hint longer than 256 bytes or more than 64 spoken names yields `null`.
  - The compiler emits `OP_KEY_CHORD = 0x23` only in `AppComponent` DAGs. Registers A and B carry the hint and modifier convention. Immediate C selects caption (0) or ARIA (1). Register C carries the packed `(separator, names)` tuple for speech.
- **`ThemeScopePool` + `ThemeScopeId(u16)` + `LexicalScopeFrame` + Monotonic Sticky `SUBTREE_USES_THEME_GEOM` Pruning (`0 B/node`, Overflow-Proof, Loop-Isolated)**:
  - **Never store per-node `ThemeContextId` or subscription-list pointers**: `UiTree` maintains on-demand **`ThemeScopePool`** indexed by **`ThemeScopeId(u16)`** (`65,535 > 10,000` nodes; each `ThemeScopeEntry` is `56 B`, storing `ctx: ThemeContextId`, `parent: Option<ThemeScopeId>`, `overridden_schemas: [u64; 4]` with a reserved host bit for `is_high_contrast`, `8 B` `theme_baseline: NodeTypographySlots`, and a single intrusive list head `paint_dynamic_subs: SubListHead` whose `(prev, next)` links live inside already-allocated `DynamicInkEntry`/`DynamicGradientEntry`/`AnimTrackEntry`; `~2.5 KiB` total including `2 B/ComponentInstance`, strictly `0 B/node` SoA overhead).
  - **`LexicalScopeFrame` addressing**: each ROM template node stores a static `local_theme_idx: u8` (`0` = inherit `ComponentInstance.entry_theme_scope`; `1..` = index local `@theme` slot on its `LexicalScopeFrame`). Normal nodes use their `ComponentInstance` as `LexicalScopeFrame`; **only when a `for` body (or `slot_is_repeated == true` `fill` block) lexically contains `@theme` (`loop_local_theme_count > 0`, `0 B` for 99.9% of loops)** does each loop iteration allocate `loop_local_theme_count` local `ThemeScopeId(u16)` slots—preventing per-card `@theme` color bleeding at `0 B/node`.
  - `export theme high_contrast for AppTokens @high_contrast { ... }` declares contrast independently of the theme name. The bare attribute also fits before `for` and propagates through `extends`. `@theme(apply: [t1, t2])` resolves token values last-wins and ORs contrast across the stack. A lexical child inherits contrast from schemas it leaves untouched. Selecting an ordinary theme for the same schema shadows that contribution. An empty selection inherits.
  - Register `Layout` and typography metric writes under `when .high_contrast` on the lexical `SUBTREE_USES_THEME_GEOM` chain even while inactive. A change in either direction forces `PAINT | METRICS | LAYOUT` and reevaluates readers, including literal `border_width: 2px` under a color-only theme. Otherwise use the token diff below.
    - **`PAINT`**: direct `InkSlotId::from_token`, static `GradientPool` stops, and Parley `span` `InkSlotId` brushes need **zero `UiTree` writes**; only `paint_dynamic_subs` refreshes composite `Paint` expressions, dynamic gradients, color `@transition`s, and active `$Token` `@animation`s;
    - **`LAYOUT` / `METRICS`**: mounting any layout/metrics/font `$Token` node (including `rich_text` whose `span` uses metrics/font `$Token`) marks `NodeFlags::SUBTREE_USES_THEME_GEOM` up its lexical parent chain (stopping in `O(1)` at an already-set ancestor; monotonic sticky bit requiring zero refcount teardown). When `diff_mask` contains `LAYOUT` or `METRICS`, a zero-allocation cursor DFS over the lexical ownership subtree (penetrating `@portal`, skipping `IS_EXITING_SNAPSHOT`, pruning branches without `SUBTREE_USES_THEME_GEOM`, and stopping at any child `@theme` where `child_scope.masks_all(&changed_schemas)`) refreshes matching nodes and calls `clear_taffy_cache_to_root` (`< 20 µs`, `0 B` heap).
  - Each root / `@theme` host captures its `8 B` `theme_baseline` after resolving its own typography; `@portal`/`Popover` `typography_boundary: .reset` copies the nearest active `ThemeScopeEntry.theme_baseline` in 8 bytes.
- **Pure-Static Inline `@theme(patch: { ... })` (Deduplicated `0x11 ThemePatchTable`, `0 B/node`)**:
  - `@theme` accepts `apply: ThemeExpr`, `patch: { ... }`, or both together (`@theme(apply: dark, patch: { $Ui.surface.panel: #1b2029, text { muted: $ui.text.secondary } })`).
  - Every `patch:` right-hand side is statically restricted to **`ConstExpr` and static user `$Token` (`TokenSchemaId >= 2`)**—referencing `state`, `extern`, `$view`, `$env`, component parameters, or viewport-relative `%`/viewport length units emits **`E413`** (duplicate patch keys emit `E207`; type mismatch emits `E205`).
  - Resolve `$Schema.path: value`, bracketed string keys and grouped keys such as `text { "muted": #8899aa }` to canonical (schema, slot) pairs. A relative key must resolve uniquely. Empty groups, invalid schemas and unknown or ambiguous keys emit `E413`. Aliases and grouping cannot hide duplicates (`E207`). The [emitter](../crates/fret-compiler/src/hir_emit/attachments.rs#L338-L363) partitions by destination schema and deduplicates each partition. One `0x11 ThemePatchContextDesc` names exactly one schema, so a multi-schema source patch needs separate contexts. Invalid target slots fail verification. Mods cannot patch (`E507` at compile time, `E610` at load time).
- **`Survivor Map` hot reload & deferred exit reclamation**: hot reload recomputes migrated subtree `InkSlotId`s before reclaiming unmounted dynamic slots; `IS_EXITING_SNAPSHOT` subtrees hold their `ThemeScopeId(u16)` and exclusive dynamic pool slots until all `phase: .exit` tracks finish.

---

## 5. CVA `match` Skins, 3-Tier Layer 3 Cascade, Widened `PseudoStateMask`, `&handle`/`@state_scope`, 50-Controller `@wire`, Three-State `inout`, `export slot`, and Typed Headless Enums

- **Pure-Static `Skin`, CVA `match`, `else when` Ladders, `Keyframes`, Part Consistency (`E416`/`E417`), and Split Budgets**:
  - Skin expressions may read parameters, constants, tokens and stateless pure functions. The only host table input is a public read-only `KeyedTable<K, V>`. Declare `export extern readonly palette: KeyedTable<String, Color> = "hud.palette"` on a public host path and use `lookup(palette, key)` through a typed skin parameter or an authorized sparse import. A lookup returns `V?`, with `null` for a missing key or absent table. Table handles never confer arbitrary extern, private path or write access. Module state and `container.*` remain unavailable.
  - **CVA `match` and `else when` ladders**: `skin`, `part`, node-head rule blocks, and `@mod override` support exhaustive `match` (including tuple variants such as `match (tone, size) { (.Strong, .Small) => { ... }, _ => { ... } }`; non-exhaustive emits `E213`) and mutually exclusive `when ... { ... } else when ... { ... } else { ... }` ladders. Constant-false and unreachable guards are pruned before charging the LUT budget.
  - **Top-level `Keyframes` pure-static scope & `Emit` gate**: property values accept only `ConstExpr`, static user `$Token` (`TokenSchemaId >= 2`), and stateless Prelude pure functions (no `state`/`extern`/`$view`/`$env`); first-party `Keyframes` `Emit` permits only top-level `Action` with `ConstExpr` arguments (no `write_intent`/local `event`), and **`Keyframes` containing `Emit` cannot be referenced by `Skin` or `@mod override` `@animation` (`E504`)**.
  - `Skin` has no first-class runtime representation. Attach a named skin or compose `skin: [Base, cond ? SkinA : null]` in order. Conditions must be non-nullable Bool expressions. The compiler checks both branches of `?:` and both operands of `??` even when only one contributes a skin. At equal precedence the later writer wins per atomic slot. Do not store skins in data, return them from functions or select a spread target at runtime. Local `...Accent(tone: .Strong)` (a `SkinSpread`) is legal at the skin root and inside `part`, `when` and `match` arms. Expand the acyclic graph in place, preserving the enclosing part and guard. A leaf spread cannot introduce nested parts. Pass only outer discrete parameters or compile-time discrete constants to spreads (no token reads, live data or lookups, `E416`). Discrete variants cover Bool, unit enums and nullable forms. Scalar and table inputs do not multiply the variant count.
  - **Multi-host/multi-site part consistency & symmetric grouped forwarding**: (1) nested ancestors within one component template cannot both attach `Skin`s defining the same `part P` over the same descendant (**`E416_OVERLAPPING_ANCESTOR_PART_SKIN`**, preserving single-hop `O(1)` host lookup); (2) multiple lexical `export part P` sites in one component must declare identical `Skin<...>` capability sets (**`E417_INCONSISTENT_PART_CAPABILITY`**); (3) `PartSpec` `= inner` is valid only on child component calls; **`ExportPartFwd`**, **`ExportSlotFwd`**, and **`ExportOnFwd`** all support explicit single and grouped forwarding (`export part { a, b = c }`, `export slot` / `export slot { a, outer = inner }`, `export on { e, outer = inner }`, wildcard `*` permanently forbidden): omitting `: Skin<...>` on forwarded parts inherits `Caps(inner)` and explicit `: Skin<ReqCaps>` enforces `ReqCaps ⊆ Caps(inner)` (`E412`); forwarded slots and events register directly into the component's public contract and `diff_app_abi` with exact payload signature matching.
  - **Two independent budgets**: (1) discrete variant product of `SkinParam` + `SkinExpr` `<= 64` (across multiple skins attached to the same node, discrete parameters bound to the same canonical expression path and base type count once, and discrete parameters pinned to compile-time constants—such as `.Primary`, `Variant::V0`, module `const`, `true`, `false`, or `null`—contribute cardinality `1`); (2) compiled post-specialization pseudo-state LUT per `Skin` `<= 512` entries (`512 × 2 B = 1 KB` shared ROM, `0 B/node`; exceeding emits `E416`).
- **Widened `u32` `PseudoStateMask` (24 Defined Bits), Direct `&handle.<state>` & Same-Tree `@state_scope`, and `when` Resolution (`E211`)**:
  - Frozen **24-bit `PseudoStateMask(u32)`** (`0x00FF_FFFF`; reserved high bits `24..=31` `0xFF00_0000` must be zero in `.fretb`):
    - Universal & interaction bits `0..=21`: `.hover` (0), `.pressed` (1), `.focused` (2), `.focus_visible` (3), `.disabled` (4), `.drop_target` (5), `.checked` (6), `.selected` (7), `.focus_within` (8), `.invalid` (9), `.readonly` (10), `.indeterminate` (11), `.open` (12), `.exiting` (13), `.active` (14), `.focus_visible_within` (15), `.starting` (16), `.ending` (17), `.empty` (18), `.placeholder_shown` (19), `.dragging` (20), `.resizing` (21);
    - Pure `@item_group` structural boundary bits `22..=23`: **`.first_item` (22)** and **`.last_item` (23)**;
    - Orthogonal compiler-tracked axes (outside `PseudoStateMask`): **`.rtl`** (inherited `NodeFlags::IS_RTL`), **`.high_contrast`** (`$env.prefers_high_contrast || scope.is_high_contrast`), and **`.reduced_motion`** (`$env.prefers_reduced_motion`).
  - **Watch resolution.** In `when`, `&card.hover` reads an enclosing handle in the same component. `@state_scope(panel)` exports an ancestor state across component boundaries within the same portal tree as `scope::panel.hover`. Undeclared scopes and portal crossings fail with `E310`. Mount binds each watch slot once, with O(1) reads and no selector search. Mods cannot declare scopes or access remote watches.
  - **Bounded sibling extension.** `&sibling.state` requires a named peer with the same component instance, retained parent and portal boundary, guaranteed once for the consumer's lifetime. Reject conditional, repeated, projected or otherwise unproven targets. Never scan siblings. A reader must support the sibling watch feature in §3.9 of the binary specification.
  - **Retained cardinality lattice.** Track possible instance counts as intervals with lower bound 0 or 1 and upper bound 0, 1 or many. The cases are absent, optional, exactly once, one or more, and zero or more. A direct retained declaration contributes one, an absent path zero. Sum sequences with saturation and join branches by minimum lower and maximum upper bound. An unbounded loop widens a possible occurrence to zero or more. Only `[1, 1]` with a single stable declaration proves guaranteed-once identity. Flow geometry, including `.contents` splicing, cannot prove retained identity.
  - **Resolution gate (`E211_PSEUDO_STATE_OUTSIDE_WHEN`)**: argumentless `DotEnum` resolves as a `PseudoState` boolean predicate **only in `WhenBlock` expected-`Bool` positions and `@visual_from` arguments** (writing `.hover` in `Bool` positions outside `when` emits `E211`). Standalone `Skin`s may freely reference canonical controller pseudo-states; if a mount target does not project a state, the linker folds it to `false`, prunes dead buckets, and may emit `unprojected_control_pseudo`.
  - `part P { when .hover { ... } }` inside `Skin` consumes the skin host node's pseudo-states by default (passive `hit: .none` parts in `@mod override` follow the nearest interactive controller part host unless explicitly routed via `@visual_from`).
- **4-Layer Precedence Lattice & Fixed 3-Tier Layer 3 Cascade with Decoupled `auto_disabled_gate`**:
  1. Primitive inherent defaults;
  2. **Resting layer**: `skin` base props & pure `SkinParam` `match`/`when` `<` node inline 3-segment composition (`pre-defaults` → `...root` [atomic-slot override] → `post-locked invariants`) `<` node-head pure-data local `when`;
  3. **Dynamic response layer** (`skin` `<` node-head dynamic `when`, evaluated in **three fixed semantic tiers** rather than CSS predicate-count specificity; source order wins within the same tier):
     - **Structural tier (tier `0`, no `auto_disabled_gate`)**: `.rtl` (and structural `.first_item` / `.last_item` boundary rules never trigger `auto_disabled_gate`, so corner rounding remains intact on disabled items);
     - **Tier 3.1** covers model and transient interaction. Automatic disabled gating applies to transient atoms as specified below. Model indicators retain their geometry when disabled.
     - **Tier 3.2**: Explicit `.disabled` rules (including `when .disabled && .focus_visible` for focusable `aria-disabled` controls such as loading buttons or roving disabled tabs/items);
     - **Tier 3.3**: Accessibility preference overrides (`.high_contrast`, `.reduced_motion`), preserving explicit `.disabled` and `auto_disabled_gate` context across nested guards.
  4. **External override layer** (internally `resting < dynamic when`): caller `override part` (public `export part` only, `Caps` subset `E412`, no `container.*`) `<` `@mod override` (public visual pseudo-states including `.rtl` only).

#### Atomic disabled gating by source × kind

For each atom let `S` be its bound source and `D(S)` that source's disabled bit. Apply the gate before boolean composition. With no explicit disabled test for S, a transient read is `state(S) && !D(S)`. Negation, conjunction and disjunction then operate on the result. A disabled hover cannot erase a true selected branch in `.hover || .selected`.

| Source | Transient interaction | Model, validation, lifecycle or structural | Explicit disabled test for this source |
| --- | --- | --- | --- |
| Self or projected part host | Gate by host disabled | Read unchanged | Use the written condition |
| `&ancestor` or `&sibling` | Gate by the watched node's disabled bit | Read unchanged | Use the written condition |
| `scope::name` | Gate by the bound ancestor's disabled bit | Read unchanged | Use the written condition |
| Environment | No transient bits | Read preferences unchanged | No disabled bit |

Transient states include hover, pressed, focused, focus-visible, both focus-within states, dragging, drop-target and resizing. An explicit disabled predicate in the rule or an enclosing guard suppresses automatic gating only for that source. Thus `.disabled && .focus_visible` can style disabled focus, and a self test cannot override a peer's gate. Tier precedence still applies.

#### Controller roles, ports and slots

- **50-Controller Structural Wire Separation (`@wire` & `wraps headless::<Controller>::<Role>`) vs. Visual `as export part`**:
  - Structural controller role binding uses nominal **`wraps headless::<Controller>`** (component root), **`wraps headless::<Controller>::<Role>`** (exported compound sub-primitive), and **`@wire(headless::<Controller>::<Role>)`** (internal node), lowered to a fixed **`2 B` ROM `WireAttachment(ControllerTypeId(u8), SubRoleId(u8))`** (`0x0F ControllerWireTable`, `0 B/node` RAM) covering all **50 canonical built-in controllers (`1..=50`)** in `crates/fret-compiler/src/hir/wire_table.rs` (controller `30` `MenuItem` intentionally defines `0` sub-roles). Complex multi-role kit bindings (such as paired `Accordion` trigger/content or `Display::Contents` delegated triggers) emit compact verified sparse edge metadata (`12 B/edge`).
  - **Custom controllers.** Register a `ControllerProtocol` in the compiler catalog and the matching host runtime. `wraps studio_ctl::BezierGraph` and `@wire(studio_ctl::BezierGraph::Canvas)` use the registered namespace, ports, allowed node types, role counts and edges. The built-in `headless` namespace stays reserved. A protocol is a host contract, with no DSL declaration or executable code in the bundle.
  - `as [export] part` is reserved **exclusively for visual skinning and `@mod override`**. Runtime controllers never inspect visual `part` names, structurally eliminating cross-component collisions from nested display components (`Card` exporting `part panel` inside `Tabs`). Cross-component `slot_controllers` analysis tracks the owning controller(s) of every slot across `fill ... => slot` delegations and rejects mismatched `@wire` placements inside caller fills with `E205`. In `ScrollArea` and `StudioScrollArea`, `slot viewport(wire: headless::ScrollArea::Viewport)` supplies the role to the selected root, including a forwarded fill. A matching explicit `@wire` is optional. If only the fallback declares `@wire`, repeat it on the replacement root to retain the role.
  - **Typed Prelude Enums on Built-In Headless Controls**: built-in headless controller configuration props (`orientation`, `activation`, `visibility`, `collision`, `value_unit`, `pattern`, `selection_fallback`, `keep_lifecycle`, `indicator_space`, `cue_haptic`, `side`, `align`, `snap_align`, `placement`, `swipe_direction`, `selection_mode`, `collision_detection`, `displacement`, `presentation`) accept closed Prelude dot-enums (`.horizontal`, `.vertical`, `.always`, `.hover`, `.scrolling`, `.push`, `.manual`, `.automatic`, `.keep`, `.release`, `.destroy`, `.single`, `.multiple`, `.modal`, `.inline`, `.embedded`, etc.); legacy string literals are rejected with **`E205`**.
- A component binding must name a compatible declared `inout` or `inout?` port (`E205`). Rest props check visual properties against the capability mask. Identity, `skin`, test metadata, input policy and options declared by the effective native controller have separate contracts. Unknown properties and undeclared control state such as `selected`, `checked` and `open` are rejected (`E412`).
- **Three-State `inout` Ownership Contract, `PlaceExpr` Lens, Closed `CommitPolicy`, and `is_provided(ch)` Flow Narrowing**:
  - Frozen **`CommitPolicy = { .change, .blur, .enter }`** (default `.change`, combinable with `|`).
  - **`PlaceExpr` lens & zero-panic bounds**: any `PlaceExpr` (`root.field`, `root.0`, `root[idx]`) inherits `Writable<T>` or `MaybeWritable<T>` from `root`; runtime out-of-bounds `list[idx]` read returns a single-slot `Fault` default and out-of-bounds write safely drops and records a `Fault`.
  - **HIR `<=>?` spine stripping & dead-branch ban (`E407`)**: before standard `Expr` typechecking, `<=>?` (`Binding` and `Provide`) strips leading right-associative `MaybeWritable<T>` `PlaceExpr` prefixes (`MaybeWritable<T> { "??" MaybeWritable<T> } [ "??" (Writable<T> | Expr<T>) ]`), running pure `Null`-coalescing typecheck only on the terminal `Expr<T>`. Likewise, every non-final element of `ChannelTarget` in `emit write_intent` must be `MaybeWritable<T>`. Any `??` following an unconditionally `Writable<T>` emits **`E407`**.
  1. **`inout x: T` (required controlled `Writable<T>`)**: forbids `= Expr` (**`E414`**); call site accepts `<=> PlaceExpr` only (omission, `:`, or `<=>?` emits `E407`); guaranteed writable inside the component.
  2. **`inout? x: T` (zero-slot optional pure relay `MaybeWritable<T>`)**: allocates `0` state slots and forbids `= Expr` (**`E414`**); `Bool?` does not silently coerce to `Bool` (`E205`). Valid in `is_provided(x)`, `<=>?` (including `provide ctx <=>? x`), and `ChannelTarget`; readable as `T` only along paths proven `is_provided(x) == true` by standard `(when_true, when_false)` boolean flow facts (across `!`, `&&`, `||`, `?:`, `if / else`), otherwise emits **`E415_READ_UNBACKED_INOUT`**.
  3. **`inout x: T = state(Expr)` (explicit local uncontrolled backing slot `MaybeWritable<T>`)**: bare `inout x: T = Expr` without `state(...)` is a hard error (**`E414`**); the `state(Expr)` initializer must be static/const-compatible (no ambient module `state` -> `E413`). Preallocates 1 uncontrolled backing slot in the component's fixed state frame (`0 B` steady-state heap, preserved by `Survivor Map` on `(ComponentInstanceId, ParamSymbol)`):
     - `<=> w`: direct read/write to `w` (`is_provided(x) == true`);
     - `: expr`: read-only `expr` (`is_provided(x) == true`, `write_intent` silently no-ops); `W_READONLY_INOUT_BINDING` warns when a constant locks local state or a writable place is passed one-way without writeback. Omit the argument for local ownership or bind `open <=> expanded` for host-controlled updates.
     - `<=>? chain`: with terminal `?? Writable<T>` or `?? Expr<T>`, **`is_provided(x)` is always `true`** (never falls back to self-backing slot; read-only terminal `write_intent` no-ops); without terminal fallback, `is_provided(x)` reflects whether any upstream chain link is provided;
     - **Omitted at call site (uncontrolled, `is_provided(x) == false`)**: standalone consumption (`Expr` read, `emit write_intent(x, v)`, single-target `Child(p <=>? x)`, or `provide ctx <=>? x`) binds the component's own backing slot (parent/child 100% synchronized); as a non-final prefix in `x ?? fallback`, falls through to `fallback`. Authoring a manual `state local_x` that redundantly shadows an `inout x: T = state(expr)` emits **`W_REDUNDANT_INOUT_SHADOW_STATE`**.
  4. **`consume [inout] ctx as v [= fallback]` and `is_provided(ch) -> Bool`**: for `consume`, `is_provided(v)` tests strictly whether a live ancestor mounts a provided `provide ctx` (unaffected by `ContextDecl`/`Consume` defaults, aligned 1:1 with `ChannelTarget` routing); if neither `ContextDecl` nor `Consume` has a default, shares the same `(when_true, when_false)` narrowing and `E415` rule.
- **`&handle` Compile-Time Anchor Boundary, `E216` Acyclicity, Root Cardinality (`E411`), `...root`, `E410` Slot Contracts, and `Survivor Map`**:
  - **`&handle` is NOT a first-class runtime value**: cannot be stored in `state`/`let`/`CompParam`/`struct`/`List`/tuples or returned; bare `&id` in `Expr` is legal only in built-in directive/slot handle positions (`@portal`, `@anchor_to`, `@attach_to`, `@visual_from`, `@focus`, `slot(handle:)`) or as the direct receiver of `&id.<port>`. `&child.<port>` reads only explicit `out` ports and non-geometric controller projections—**never Taffy layout coordinates or sizes**. All intra-component `computed`/`out`/`&handle.<port>` and global `fn`/`const`/top-level `computed`/`PureAlias`/`type`/unboxed `struct`/`enum` graphs must be acyclic (`E216_CYCLIC_DEFINITION`).
  - **Component root cardinality (`E411`) & `...root` partitioning**: components declaring `wraps`, `...root: Props`, or receiving caller node-level attachments must have a single root `Node` (`E412` on caller root styling). When `...root: Props<...>` is declared, either `...root` is spread once on the single root `Node` (or once on each mutually-exclusive terminal single-root branch of an `if`/`else` or `match` body whose flow cardinality is `1`), OR disjoint `...root<...>` capability slices cover every declared capability across every control-flow path without overlap (`E411` on missing, overlapping, or unused root capabilities). Multi-`BodyItem` helper components expand as implicit static `display: .contents` fragments.
  - Positional index-0 args are allowed exclusively on `text`/`rich_text`/`icon`/`image`/`spacer` (components emit `E408`).
  - **Closed slot contract gate (`E410_INVALID_SLOT_CONTRACT`) & repeated-slot `Survivor Map` isolation**:
    - `anchor`, `handle`, `part`, and `wire` are reserved slot config keys. `fill header { ... }` binds zero payload fields. `fill header(title: label) { ... }` can bind any non-empty subset of the slot's fields by name. Unknown or duplicate field keys emit `E410`. Non-empty positional binders (`local_var` or `_`) bind every field in declaration order. Empty `()` emits `E410`. Mixing named and positional binders emits `E101`. Binding distinct fields to the same local name emits `E207`. All forms retain the slot's required-fill, root-cardinality, and part capability checks.
    - **`E410_INVALID_SLOT_CONTRACT`** enforces: (1) no duplicate slot names (or duplicate anonymous slots) across non-mutually-exclusive branches; (2) identical parameter signatures and reserved configs for same-name slots across mutually-exclusive `if/else`/`match` branches; (3) no unknown/duplicate `fill`s or signature mismatches (free children with no anonymous `slot` emit `E_NO_DEFAULT_SLOT`); (4) **Exact single-root constraint (`slot_cardinality == ExactOne`)**: any `SlotDecl` with `anchor: true`, `handle: &h`, `part: p`, or `wire: Namespace::Controller::Role` (and any upstream `SlotDecl` relayed into it via `fill inner => slot outer`) requires both fallback (if present; if absent, caller cannot omit fill) and every caller fill to statically yield **exact 1 flow root `Node` (`min == 1 && max == 1` -> `E410`; child component fills obey `E412`)**.
    - **Loop-repeated slots (`slot_is_repeated` & `E_LOOP_SCOPED_HANDLE`)**: any `slot` inside a `for` loop (or relayed into one) sets `slot_is_repeated = true` in the link-time DAG summary: (1) runtime projection pushes the callee's active loop key segment onto the projected subtree's `InlineLoopKeyStack`; (2) caller code outside the `fill` block cannot reference `&id` declared inside it (**`E_LOOP_SCOPED_HANDLE`**; intra-iteration references and outward `@portal(to: &root)` remain legal).
    - **True slot delegation & anonymous default slot fallback**: `fill [inner] => slot [outer]` forwards an outer slot directly into an inner slot while preserving the inner slot's default fallback whenever the outer caller omits `outer` (an optional body supplies a custom fallback override). Both sides are strictly orthogonal: omitting `inner` targets the callee's unnamed default slot, and omitting `outer` exposes the component's unnamed default slot (`fill => slot` relays default->default; `fill accessories => slot` exposes callee's named `accessories` as the wrapper's default slot; `fill => slot trigger` exposes callee's default slot as named `trigger`; same-name forwarding uses `export slot X` / `export slot { X, Y }` or explicit `fill X => slot X`). Otherwise, omitting `NodeBody` or providing only `NodeHeadItem`/`Let`/`Provide`/`Consume` preserves the anonymous `slot`'s default fallback; explicit empty `Comp() {}`, `fill {}`, or `fill header {}` suppresses the corresponding fallback.
    - **Wired slots.** `slot viewport(wire: headless::ScrollArea::Viewport) { col }` declares the role on the slot. The selected single root inherits it through fills, fallbacks and relays. A matching explicit wire is redundant. Reject conflicting roles and incompatible roots. A fallback-local wire alone disappears when the fallback is replaced.
    - **Guarded fills.** `fill header when show { text("Title") }` evaluates a reactive Bool in caller scope before projection. The guard follows optional binders and precedes a body or `=> slot`. The runtime [`resolve_slot()`](../crates/fret-data/src/runtime/mount/ports.rs#L271-L332) follows up to 64 relays. An omitted or guard-false direct fill selects the nearest active explicit relay fallback. Only when none exists does resolution return `Absent` and use the slot declaration’s own fallback. An active fill or relay fallback resolves to `Empty` for an empty or declaration-only body and `Populated` for structural content. Both suppress the slot declaration’s fallback. A structural `if` counts even if its active branch paints nothing. `has_slot()` and `has_slot(header)` are true only when the final result is `Populated`.
    - **Bounded recursion (`@max_depth`) & `AppComponent` `let` DAG auto-split**: `@max_depth(N)` / `@max_depth(N, remaining as rem)` (`1 <= N <= 8`, `<= 32` SCC template clones) specializes recursive components top-down into `#0..N` clones (preserving `Survivor Map` stability across depth increases and broadcasting `@mod override` across all clones), constant-folding/pruning `rem` and emitting `E216` if any recursive call survives at depth `#N`. Pure `let` chains in `AppComponent` bodies auto-split into sequenced `<= 256`-op DAG segments (preserving the verifier's hard per-DAG ceiling while keeping `Skin`/`Mod` unsplit and hard-capped).
    - **Package-scoped `bus` namespaces**: `bus Name { extern ...; action ... }` (package-only `export(package) bus`, bare `export bus` -> `E109`, forbidden in Mod -> `E507`) groups host externs and actions under qualified `Name::member` `PlaceExpr` paths (writing `Name.member` emits a quick-fix to `Name::member`), flattening byte-identically into `0x0A` using derived `"<snake_case(Name)>.<member>"` keys unless overridden by explicit `= "key"` aliases (`E207` on collision).
  - `for ... key` requires non-null `RowKey | Int | u64 | String | DiscreteEnum` (duplicate runtime keys emit `W_DUPLICATE_LOOP_KEY` disambiguated by `(key, dup_ordinal)`).
  - **`Survivor Map` two-tier identity**: (1) explicit `&id` matches on `(ComponentInstanceId, InlineLoopKeyStack, HandleSymbol)` across parent restructures; (2) anonymous stateful nodes/components match on `(ComponentInstanceId, InlineLoopKeyStack, LexicalCallSiteOrdinal, CalleeOrTagId)` where **`LexicalCallSiteOrdinal` is strictly a compile-time static AST call-site index** (never a dynamic runtime branch counter), preventing `if` branch toggles from stealing focus or IME preedit state from sibling `TextInput`s.

---

## 6. Three Complete Zero-Drift Production Exemplars (100% Conformant to §1.3 EBNF and 4-Layer Precedence Lattice)

### Exemplar A: 3D Studio Workbench (Multi-Line `@theme` + `tokens T as st` + `theme for` + 4-Layer Precedence Selected/Hover/Error Preservation + `?.` + `if let` + `split_scope` + `flow`)

```fret
@fret(1)
import { InspectorModel, OutlinerAdapter, RowKey, SceneNode } from "./studio_types.fret"
export { Accordion, ScrubNumber, SplitPanel, TextInput } from "./controls/mod.fret"

export tokens StudioTokens as st {
    surface {
        base: Color = #12141a
        raised: Color = #1a1d26
        hover: Color = #222a38
    }
    accent {
        subtle: Color = #1f3354
        ink: Color = #dcebff
        danger: Color = #ef5350
    }
    text {
        primary: Color = #e6edf7
        secondary: Color = #9aa7bd
    }
    space {
        "2xs": Length = 2dp
        xs: Length = 4dp
        sm: Length = 8dp
        md: Length = 12dp
        lg: Length = 16dp
    }
    radius {
        sm: Length = 4dp
    }
    type {
        body_md: TextStyle = { font_family: "Inter", font_size: 0.875rem, font_weight: 400, line_height: 1.4x }
        kicker: TextStyle = { font_family: "JetBrains Mono", font_size: 0.75rem, font_weight: 500, line_height: 1.5x }
    }
}

export theme light for StudioTokens {
    surface {
        base = #f8fafc
        raised = #ffffff
        hover = #e2e8f0
    }
    text {
        primary = #0f172a
        secondary = #475569
    }
}

export(package) extern readonly scene_tree: OutlinerAdapter<SceneNode> = "studio.outliner"
export(package) extern inspector: InspectorModel = "studio.inspector"
export(package) extern readonly active_node: SceneNode? = "studio.active_node"
export(package) action select_node(id: RowKey) = "studio.select"

skin BaseRowSkin {
    radius: $st.radius.sm
    pad_x: $st.space.sm
    when .hover { bg: $st.surface.hover }
}

skin SelectableRowSkin(selected: Bool = false) {
    ...BaseRowSkin
    when selected {
        bg: $st.accent.subtle
        color: $st.accent.ink
        when .hover { bg: $st.accent.subtle } // flattens to selected && .hover (layer 3 last-write-wins), preserving selection tint on hover
    }
}

skin CompactRowSkin {
    pad_x: $st.space.xs
}

export component PropertyRow(label: String, inout value: Number) {
    row(w: 1fr, h: .fit, align_y: .center, gap: $st.space.sm) {
        text(label, w: .split_lead, truncate: true, color: $st.text.secondary)
        ScrubNumber(value <=> value, w: 1fr)
    }
}

export component StudioWorkbench(is_compact: Bool = false, is_light: Bool = false) {
    state pane_ratio: Ratio = 0.24
    state label_split: Ratio = 0.34
    state selected_id: RowKey? = null
    state material_open: Bool = true
    state clearcoat_open: Bool = true

    col &workspace(bg: $st.surface.base, text_style: $st.type.body_md, color: $st.text.primary, size: 1fr, gap: $st.space.sm)
        @theme(apply: is_light ? light : StudioTokens) {
        row &masthead(bg: $st.surface.raised, w: 1fr, h: clamp(44dp, .fit, 56dp), align_y: .center, gap: $st.space.lg, pad_x: $st.space.lg) {
            text(active_node?.material.name ?? "No Selection", truncate: true, w: 1fr)
            TextInput(value <=> inspector.material_name using .blur | .enter, w: 180dp)
        }

        SplitPanel &main_split(ratio <=> pane_ratio, w: 1fr, h: 1fr) {
            fill first {
                scroll_view &outliner(size: 1fr, pad: $st.space.xs, ensure_visible_key: selected_id) {
                    for node, _idx in @virtual(scene_tree, extent: 1.625rem, capacity: 48, overscan: 6) {
                        row(
                            skin: [SelectableRowSkin(selected: node.id == selected_id), is_compact ? CompactRowSkin : null],
                            w: 1fr,
                            h: 1.625rem,
                            align_y: .center,
                            pad_start: node.depth * 14dp,
                        ) {
                            when node.has_error { color: $st.accent.danger } // overrides text color only on error rows; healthy selected rows keep $st.accent.ink
                            on press => {
                                set selected_id = node.id
                                emit select_node(id: node.id)
                            }
                            text(node.name, truncate: true)
                        }
                    }
                }
            }

            fill second {
                scroll_view &inspector_scroll(size: 1fr, pad: $st.space.md) {
                    if let target = active_node {
                        col(w: 1fr, h: .fit, gap: $st.space.sm, split_scope: { ratio: label_split, min: 96dp, max: 220dp }) {
                            Accordion(title: target.name, open <=> material_open) {
                                PropertyRow(label: "Roughness", value <=> inspector.roughness)
                                Accordion(title: "Clearcoat", open <=> clearcoat_open) {
                                    PropertyRow(label: "Coat Weight", value <=> inspector.coat_weight)
                                }
                            }
                            flow &cards(dir: .row, w: 1fr, h: .fit, gap: $st.space.sm) @container(axis: .inline) {
                                when container.w < 460dp { dir: .col }
                                frame(w: 1fr, h: .fit, pad: $st.space.sm, bg: $st.surface.raised) { text("Draw Calls: 142") }
                                frame(w: 1fr, h: .fit, pad: $st.space.sm, bg: $st.surface.raised) { text("VRAM: 1.8 GB") }
                            }
                        }
                    } else {
                        frame(w: 1fr, h: .fit, align_x: .center, align_y: .center) {
                            text("Select a scene object", color: $st.text.secondary)
                        }
                    }
                }
            }
        }
    }
}
```

### Exemplar B: AAA RPG Polymorphic Inventory Slot (Single-Schema Alias `$GameTokens.*` + Nullable Discrete Skin Param + Canonical Pseudo-States + `@mod override` + Masked Lobby Code Entry)

```fret
@fret(1)
import { GameTokens } from "@fret_ui/game"

export enum Rarity {
    Common,
    Rare,
    Epic,
    Legendary,
}
export enum SlotState { Ready, Cooldown, Oom, Locked }

export struct TransferSlotItem {
    id: RowKey
    rarity: Rarity
    state: SlotState
    icon: AssetRef<Icon>
    stacks: Int
    hotkey: String
}

tokens SlotTokens as slot_ui {
    rarity {
        epic: Color = #aa75e6
        legendary: Color = #ffd166
        legendary_ink: Color = #0b0d12
    }
    radius {
        badge: Length = 3dp
    }
    font {
        badge: Length = 0.65rem
        hotkey: Length = 0.7rem
    }
}

export skin AbilitySlotSkin(rarity: Rarity? = .Common, state: SlotState = .Ready) {
    size: 64dp
    pad: 4dp
    bg: $GameTokens.panel
    radius: $GameTokens.radius
    border: { width: 1px, color: $GameTokens.outline }
    color: $GameTokens.ink
    font_family: $GameTokens.font
    cursor: .pointer

    when rarity == .Epic { border_color: $slot_ui.rarity.epic }
    when rarity == .Legendary { border_color: $slot_ui.rarity.legendary }
    when .hover && state != .Locked {
        bg: $GameTokens.band
        transform: { scale: 1.04 }
    }
    when .pressed && state != .Locked { transform: { scale: 0.98 } }
    when .focus_visible { outline: { width: 2dp, color: $GameTokens.accent } }
    when .dragging { opacity: 0.72 }

    part badge {
        pad_x: 4dp
        radius: $slot_ui.radius.badge
        font_size: $slot_ui.font.badge
        font_weight: 700
        when rarity == .Legendary { bg: $slot_ui.rarity.legendary; color: $slot_ui.rarity.legendary_ink }
    }
    part hotkey {
        font_size: $slot_ui.font.hotkey
        color: $GameTokens.muted
        when state == .Cooldown || state == .Oom { opacity: 0.35 }
        when .hover { color: $GameTokens.ink } // projects automatically from host stack .hover
    }
}

export component InventoryTransfer(
    slots: List<TransferSlotItem> = [],
    ...root: Props<Layout, Paint, A11y>,
) wraps headless::SlotTransfer {
    row &transfer(wrap: true, gap: 8dp, ...root, hit: .passthrough) as export part root: Skin<Paint> {
        for item in slots key item.id {
            stack(skin: AbilitySlotSkin(rarity: item.rarity, state: item.state))
                @wire(headless::SlotTransfer::Slot)
                as export part slot: Skin<Paint, Typography> {
                icon(item.icon, size: 36dp, anchor: .center)
                if item.stacks > 1 {
                    frame(anchor: .bottom_end) as export part badge: Skin<Paint, Typography> {
                        text(f"x{item.stacks}")
                    }
                }
                text(item.hotkey, anchor: .top_start) as export part hotkey: Skin<Typography>
            }
        }
    }
}

export component LobbyCodeInput(inout lobby_code: String) {
    row(align_y: .center, gap: 8dp) {
        text("Lobby:", color: $GameTokens.muted)
        text_input(value <=> lobby_code, secret: true, w: 140dp, a11y_label: "Lobby code")
    }
}
```

The Mod lives in a separate package targeting the App above (set [mod] target to "@phantom_rpg/hud" in its manifest). Its entry contains only the override.

```fret
@fret(1)
@mod override InventoryTransfer {
    part slot {
        bg: #171222
        when .hover { border: { color: #ff9f1c } } // per-field border desugaring; legal under Paint
    }
    part badge {
        bg: #ffd166
        color: #120d1a
    }
}
```

### Exemplar C: 120Hz Combat HUD (Root `theme_baseline` Coloring + `phase: .enter` Default `fill: .backwards` Zero-Flash + Detached Exiting Snapshot + `$env.hdr_headroom` + `ratio()`)

```fret
@fret(1)
import { GameTokens } from "@fret_ui/game"

tokens CombatIcons as combat {
    threat_arc: AssetRef<Icon> = "assets/threat_arc.png"
    cutin_title: Length = 2rem
}

component ProgressBar(value: Ratio, ...root: Props<Layout>) {
    row(...root) { frame(w: fr(value), h: 1fr) }
}

export enum HudPhase { Hidden, Intro, CutIn }
extern readonly phase: HudPhase = "hud.phase"
extern readonly threat_angle: Angle = "hud.threat_angle"
extern readonly ult_energy: Number = "hud.ult_energy"
extern readonly ult_energy_max: Number = "hud.ult_energy_max"
action ultimate() = "phantom.ultimate"

keyframes plate_in { from { opacity: 0 } to { opacity: 1.0 } }
keyframes plate_out { from { opacity: 1.0 } to { opacity: 0 } }

export component PhantomHud() {
    choreography hud_flow(phase) {
        from .Hidden | .Intro -> .CutIn {
            handoff: .overlap(40ms)
            cue("phantom/cutin", haptic: .heavy)
            &cutin { play plate_in duration: 160ms curve: .ease_out phase: .enter at 40ms }
        }
        from .CutIn -> .Hidden {
            handoff: .wait_exit
            &cutin { play plate_out duration: 80ms curve: .linear phase: .exit }
        }
    }

    hud_layer &root(safe_area: .title, color: $GameTokens.ink, font_family: $GameTokens.font)
        @input_seat(.hud)
        @portal_host(space: .local, clip: .panel, modal: .local) {
        row &compass_bar(anchor: .top, w: 1fr, h: 32dp, align_x: .center, align_y: .center) {
            text("N  000°  NE", font_size: $GameTokens.label_size, font_numeric: .tabular)
        }

        icon(
            $combat.threat_arc,
            size: 128dp,
            anchor: .center,
            transform: { rotate: threat_angle },
            a11y: .decorative,
        )

        col &ult_bar(anchor: .bottom_center, offset_block: -12dp, w: clamp(220dp, 18rem, 420dp), gap: 6dp) {
            ProgressBar(value: ult_energy_max > 0.0 ? ratio(ult_energy / ult_energy_max) : 0, w: 1fr, h: 8dp)
            rich_text(
                t("hud.hold", args: { ability: "Rift" }, inline: { key: input_prompt(ultimate, seat: .hud) }),
                w: 1fr,
                text_align: .center,
            )
        }

        if phase == .CutIn {
            frame &cutin(
                anchor: .center,
                pad_x: 32dp,
                pad_y: 16dp,
                bg: linear_rgba($env.hdr_headroom, 0.12, 0.04, 1.0),
            ) @portal(to: &root) {
                text("RIFT OPEN", font_size: $combat.cutin_title, font_weight: 800, line_height: 1.1x, letter_spacing: 0.08rem)
            }
        }
    }
}
```

---

## 7. `fret-core` Zero-`unsafe` / Zero-Panic Rust Core Blueprint (Verified Against `taffy 0.16.1`)

### 7.1 Pragmatic Performance Tiering, Zero-Alloc String Scratch Arena, and Taffy Encapsulation Guardrails

1. **Pragmatic Performance Tiering (Hard Invariants vs. Benchmark-Guided Budgets)**:
   - **Hard Invariants (Non-Negotiable)**: `#![forbid(unsafe_code)]`, zero runtime panics, zero `NaN`/`±Inf` entering Taffy or `DrawList`, hot-column SoA with pooled indices (never per-node `HashMap`/`String` or pointer forests that thrash L2/L3 cache), single-pass layout, `O(1)` single-node style matching, sensitive editor redaction, zero-trust `.fretb` verification, and **zero global allocator calls (`malloc`/`free`) on warmed steady-state frames**.
   - **Steady-State vs. Cold-Growth Allocation Boundary & `StrRef` Scratch Arena**: "Steady-state `0 B` heap allocation" means reusing preallocated capacity across hot frames—not forbidding heap-backed buffers. Dynamic strings produced by `OP_FORMAT` (`f"..."`) and `t(...)` never instantiate `std::string::String` inside `FlatExprDag` value slots:
     - Static literals live in `.fretb` `0x02 StringAndSymPool` (referenced as `8 B` `Copy` `StrRef`); host `extern` strings borrow `&str` directly;
     - Dynamic formatted strings write UTF-8 bytes via `core::fmt::Write` into `UiTree.frame_scratch_bytes: Vec<u8>` (cleared via `.clear()` at frame start without releasing capacity) and return a `Copy` `StrRef(offset: u32, len: u32)` (high bit selects ROM vs. frame scratch); text leaves compare against a reused `leaf.cached_text: Vec<u8>` buffer before reshaping.
     - Structural cold events—initial mount, first-time `if`/`for` peak expansion, user typing past initial `TextInput` buffer capacity, or loading a new `.fretb`/font atlas—may allocate normally.
   - **Benchmark-Guided Anti-Regression Budgets**: The `<= 8.35 MB` / `<= 8.60 MB` retained tree figures and `~200 KiB` SoA delta serve as structural anti-regression guardrails against accidental per-node bloat—not dogma requiring lossy bit-packing where clean lossless `f32` SoA columns improve maintainability and precision. Any tighter bit-packing is motivated by measured L2/L3 cache benchmarks.
2. **Taffy Decoupling, Encapsulation & 6-Probe Canary Suite**:
   - **Zero public Taffy leakage**: `.fret` syntax, `.fretb`/`.fretpak` binary ABI, and public Rust/C++/C99 host APIs (`fret-bindgen`, `ViewportMetrics`) expose **zero `taffy::*` types** (`ViewportMetrics.direction` uses Fret's thin `#[repr(u8)] pub enum Direction { Ltr = 0, Rtl = 1 }`).
   - **Normal semver dependency & stripped features**: root `Cargo.toml` declares a normal semver requirement (`taffy = "0.16"`, never an exact `=` pin) with `default-features = false, features = ["std", "flexbox", "grid", "calc"]` (excluding `taffy_tree` and `block_layout`). Taffy stays an internal layout backend inside `fret-core`; if upstream `taffy::Style` ever grows or changes, `UiTree` can implement Taffy's fine-grained style sub-traits directly over SoA columns or swap internal layout primitives without affecting `.fret`, `.fretb`, or host APIs.
   - **6-Probe Canary Suite (`crates/fret-core/tests/taffy_invariants_canary.rs`)**: runs in the native CI test matrix to guard the internal bridge assumptions across future Taffy upgrades (including 32/64-bit `CalcHandle` arithmetic checks):
     1. `CalcHandle` non-zero low-3-bit `0b000` encoding (`((tagged + 1) << 3)`) on both 64-bit and 32-bit `wasm32`;
     2. `available_space` pre-subtracts child `margin` before `compute_child_layout` (and `margin + border + padding` before `measure_function`), and `AvailableSpace::MaxContent.maybe_clamp` does not clamp upper bounds;
     3. `Cache::clear()` returns `ClearState::AlreadyEmpty` in `O(1)` and `CACHE_SIZE = 9` speculative probes never leave ghost `.split_lead` widths on `IS_SPLIT_SCOPE_ROOT`;
     4. Flexbox (`generate_anonymous_flex_items`) and Grid read child `style.size.width` prior to recursing into child layout;
     5. RTL relative offset applies `-inset.right` (`grid/alignment.rs`) and `Style.direction` does not auto-inherit;
     6. Dual-axis `derive_aspect_ratio_known_dimensions` suppresses reverse multiplication on `pb_auto_floor`, and 1×1 `Display::Grid` honors three-state static track slice stretching.

> **10,000-Node SoA Reference Accounting (`~199.8 KiB` Baseline)**:
> - `NodeTypographySlots` (`TextMetricsId(u32)` + `InkSlotId(u32)`; non-inheritable `truncate`/`max_lines`/`text_outline`/`text_shadow` isolated in `TextLeafPayload`): `8 B/node` = `78.1 KiB`;
> - `[CompactAxisSizing; 2]` (`4 B/axis` compact representation, or lossless SoA `[u8; 2]` + `[f32; 2]` at `97.6 KiB` where preferred): `78.1 KiB` (compact) / `97.6 KiB` (lossless);
> - `split_cache_slot: Vec<Option<NonZeroU32>>` (`4 B/node` = `39.1 KiB`) + pooled `split_cache_pool: Vec<[u32; 2]>` (`~2.0 KiB` for 256 spine nodes);
> - `ThemeScopePool` (`56 B/entry`, `1..8` scopes ≈ `0.5 KiB`) + `ComponentInstance.entry_theme_scope: ThemeScopeId(u16)` (`2 B/instance` ≈ `2.0 KiB`) + ROM `local_theme_idx: u8` (`0 B` RAM) = `~2.5 KiB` (`0 B/node`);
> - `NodeFlags(u32)` absorbs all 9 layout/theme/lifecycle bits + 11 typography override bits (`20/32 bits`, `0 B` overhead).

### 7.2 Core Blueprint

Projection accepts only `EffectiveParentTopology`. Resolve `Flow` to `Row` or `Col` before entering the kernel, skip transparent layout parents, and use `Stack` for the portal overlay plane. The enum below describes the resolved cases only.

```rust
use core::num::NonZeroU32;

// === 0. Zero-Panic Math Primitives (CSS min/val/max Order) + 32/64-Bit CalcHandle + Border-Box Resolution ===
#[inline]
pub fn css_clamp(min: f32, val: f32, max: f32) -> f32 {
    let lo = if min.is_nan() { 0.0 } else { min };
    let hi = if max.is_nan() { f32::INFINITY } else { max };
    if val.is_nan() {
        return lo;
    }
    val.min(hi).max(lo)
}

/// Shared deterministic Border-Box resolution for split_scope and @container:
/// Verified against taffy 0.16.1: inputs.available_space arriving at compute_child_layout
/// already has child margins subtracted, so never subtract margin twice.
#[inline]
pub fn resolve_definite_border_box(
    known_dim: Option<f32>,
    own_pref: Option<f32>,
    available_border_dim: f32,
    own_min: f32,
    own_max: f32,
) -> f32 {
    let resolved = match known_dim {
        Some(k) if k.is_finite() => k,
        _ => {
            let base = own_pref.filter(|p| p.is_finite()).unwrap_or(available_border_dim);
            css_clamp(own_min, base, own_max)
        }
    };
    if resolved.is_finite() {
        resolved.max(0.0)
    } else if own_min.is_finite() {
        own_min.max(0.0)
    } else {
        0.0
    }
}

/// Entry hook for compute_child_layout (prior to @container / split_scope evaluation and taffy::compute_cached_layout):
/// Verified against taffy 0.16.1: compute_grid_layout does not propagate known_dimensions or available_space
/// across aspect_ratio, and locking only derived_px when hitting pb_auto_floor causes Taffy's built-in
/// maybe_apply_aspect_ratio to back-multiply and blow out the parent.
/// Locking both (Some(ext_px), Some(derived_px)) turns maybe_apply_aspect_ratio into a no-op and keeps
/// @container, split_scope, and Grid 100% single-pass consistent.
#[inline]
pub fn derive_aspect_ratio_known_dimensions(
    aspect_ratio: Option<f32>,
    ext_axis_is_x: bool,
    ext_is_pending_flex_main_fr: bool,
    own_pref_ext: Option<f32>,
    own_min_ext: f32,
    own_max_ext: f32,
    own_pb_ext: f32,
    own_pb_auto: f32,
    inputs: &mut taffy::LayoutInput,
) {
    let Some(r) = aspect_ratio.filter(|v| v.is_finite() && *v > 0.0) else { return; };
    let (known_ext, avail_ext, known_auto_is_some) = if ext_axis_is_x {
        (inputs.known_dimensions.width, inputs.available_space.width, inputs.known_dimensions.height.is_some())
    } else {
        (inputs.known_dimensions.height, inputs.available_space.height, inputs.known_dimensions.width.is_some())
    };
    if known_auto_is_some {
        return;
    }
    let avail_def = match avail_ext {
        taffy::AvailableSpace::Definite(v) if v.is_finite() => Some(v),
        _ => None,
    };
    let has_definite_ext_basis = known_ext.is_some()
        || (!ext_is_pending_flex_main_fr && (own_pref_ext.is_some() || avail_def.is_some()));
    if !has_definite_ext_basis {
        return;
    }
    let pb_ext_floor = if own_pb_ext.is_finite() { own_pb_ext.max(0.0) } else { 0.0 };
    let pb_auto_floor = if own_pb_auto.is_finite() { own_pb_auto.max(0.0) } else { 0.0 };
    let ext_px = resolve_definite_border_box(
        known_ext,
        own_pref_ext,
        avail_def.unwrap_or(f32::INFINITY),
        own_min_ext,
        own_max_ext,
    ).max(pb_ext_floor);
    let derived_px = (if ext_axis_is_x { ext_px / r } else { ext_px * r }).max(pb_auto_floor);
    if !ext_px.is_finite() || !derived_px.is_finite() {
        return;
    }
    if ext_axis_is_x {
        inputs.known_dimensions.width = Some(ext_px);
        inputs.known_dimensions.height = Some(derived_px);
    } else {
        inputs.known_dimensions.height = Some(ext_px);
        inputs.known_dimensions.width = Some(derived_px);
    }
}

/// Static/dynamic CalcPool handle encoding (aligned with 27-bit CALC_POOL_INDEX_MASK):
/// bit 0 marks dynamic slot; shifting left by 3 keeps all values in 0x8..=0x8000_0000
/// (strictly fits low 32 bits, non-zero, low 3 bits == 0b000), satisfying taffy 0.16.1
/// CompactLength::calc assertions on both 64-bit native and 32-bit wasm32 without truncation.
pub const CALC_POOL_INDEX_MASK: u32 = 0x07FF_FFFF;

#[inline]
pub fn encode_calc_handle(calc_pool_id: u32, is_dynamic_slot: bool) -> taffy::CalcHandle {
    let tagged = ((calc_pool_id & CALC_POOL_INDEX_MASK) << 1) | (is_dynamic_slot as u32);
    taffy::CalcHandle::from_bits(((tagged as u64) + 1) << 3)
}

#[inline]
pub fn decode_calc_handle(handle: taffy::CalcHandle) -> (bool, usize) {
    let tagged = ((handle.to_bits() >> 3).saturating_sub(1)) as u32;
    ((tagged & 1) != 0, (tagged >> 1) as usize)
}

/// Global Border-Box MaxContent clamping at compute_child_layout entry:
/// Preserves CSS min-wins (max_px.max(min_px)) and assumes incoming already excludes child margin.
#[inline]
pub fn clamp_child_available_space(
    incoming: taffy::AvailableSpace,
    resolved_min_border_px: Option<f32>,
    resolved_max_border_px: Option<f32>,
) -> taffy::AvailableSpace {
    let Some(max_px) = resolved_max_border_px.filter(|v| v.is_finite()) else {
        return incoming;
    };
    let min_px = resolved_min_border_px.filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0);
    let cap = max_px.max(min_px).max(0.0);
    match incoming {
        taffy::AvailableSpace::MaxContent => taffy::AvailableSpace::Definite(cap),
        taffy::AvailableSpace::Definite(av) if av > cap => taffy::AvailableSpace::Definite(cap),
        other => other,
    }
}

// === 1. Public Direction (Zero Taffy Leakage), ViewportMetrics, StrRef Scratch Handle, Token/Theme Pools ===
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    #[default]
    Ltr = 0,
    Rtl = 1,
}

impl Direction {
    #[inline]
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    #[inline]
    pub(crate) const fn to_taffy(self) -> taffy::Direction {
        match self {
            Self::Ltr => taffy::Direction::Ltr,
            Self::Rtl => taffy::Direction::Rtl,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportMetrics {
    pub size: [f32; 2],
    pub safe_area: Edges<f32>,
    pub direction: Direction, // Public Fret enum (zero taffy::* leakage); mirrors into read-only $view.is_rtl
    pub root_font_size: f32,  // default 16.0
    pub hud_scale: f32,       // UI density scale (desktop default 1.0, 1dp = hud_scale px)
    pub text_a11y_scale: f32, // WCAG text scale (default 1.0, 1rem = root_font_size * hud_scale * text_a11y_scale)
}

/// 8 B Copy string handle for zero-allocation steady-state FlatExprDag evaluation:
/// bit 31 of offset selects frame_scratch_bytes (1) vs read-only .fretb 0x02 StringAndSymPool (0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StrRef {
    pub tagged_offset: u32,
    pub byte_len: u32,
}

impl StrRef {
    pub const SCRATCH_BIT: u32 = 1 << 31;
    pub const OFFSET_MASK: u32 = !Self::SCRATCH_BIT;

    #[inline] pub const fn from_rom(offset: u32, byte_len: u32) -> Self {
        Self { tagged_offset: offset & Self::OFFSET_MASK, byte_len }
    }
    #[inline] pub const fn from_scratch(offset: u32, byte_len: u32) -> Self {
        Self { tagged_offset: Self::SCRATCH_BIT | (offset & Self::OFFSET_MASK), byte_len }
    }
    #[inline] pub const fn is_scratch(self) -> bool { (self.tagged_offset & Self::SCRATCH_BIT) != 0 }
    #[inline] pub const fn byte_offset(self) -> usize { (self.tagged_offset & Self::OFFSET_MASK) as usize }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenSchemaId(pub u8); // 0 = $view (9 dynamic slots), 1 = $env (9 dynamic slots), 2..=255 = user schemas
pub const VIEW_TOKEN_SCHEMA: TokenSchemaId = TokenSchemaId(0);
pub const ENV_TOKEN_SCHEMA: TokenSchemaId = TokenSchemaId(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenSlotId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThemeContextId(pub u16);

/// 0 B/node @theme indirection handle (u16 capacity 65,535 > 10,000 node limit):
/// Reclaimed only after all phase: .exit tracks finish on IS_EXITING_SNAPSHOT subtrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThemeScopeId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubListHead {
    pub head: Option<NonZeroU32>, // intrusive (prev, next) links embedded inside DynamicInkEntry / DynamicGradientEntry / AnimTrackEntry
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeScopeEntry {
    pub ctx: ThemeContextId,
    pub parent: Option<ThemeScopeId>,
    pub overridden_schemas: [u64; 4], // user schemas 2..=255, bit 1 caches contrast
    pub theme_baseline: NodeTypographySlots, // 8 B captured after host resolves own typography; Popover .reset copies directly
    pub paint_dynamic_subs: SubListHead,     // exclusive dynamic/composite Paint slots, dynamic gradients & active $Token motion
    // LAYOUT/METRICS invalidation walks lexical ownership subtree (penetrating @portal) via monotonic sticky NodeFlags::SUBTREE_USES_THEME_GEOM
}

impl ThemeScopeEntry {
    pub const fn is_high_contrast(&self) -> bool {
        self.overridden_schemas[0] & 2 != 0
    }

    #[inline]
    pub const fn overrides_schema(&self, schema: TokenSchemaId) -> bool {
        schema.0 >= 2 && (self.overridden_schemas[(schema.0 >> 6) as usize] & (1u64 << (schema.0 & 63))) != 0
    }

    #[inline]
    pub const fn masks_all(&self, changed: &[u64; 4]) -> bool {
        (self.overridden_schemas[0] & !3 & changed[0]) == changed[0]
            && (self.overridden_schemas[1] & changed[1]) == changed[1]
            && (self.overridden_schemas[2] & changed[2]) == changed[2]
            && (self.overridden_schemas[3] & changed[3]) == changed[3]
    }
}

#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawTokenSlot(pub [u32; 4]);

impl RawTokenSlot {
    #[inline] pub const fn color_rgba(self) -> [f32; 4] {
        [f32::from_bits(self.0[0]), f32::from_bits(self.0[1]), f32::from_bits(self.0[2]), f32::from_bits(self.0[3])]
    }
    #[inline] pub const fn length_parts(self) -> (u32, u32) { (self.0[0], self.0[1]) }
    #[inline] pub const fn scalar_f32(self) -> f32 { f32::from_bits(self.0[0]) }
    #[inline] pub const fn font_family_id(self) -> u32 { self.0[0] }
    #[inline] pub const fn flag_bool(self) -> bool { self.0[0] != 0 }
}

// === 2. CompactAxisSizing + EffectiveParentTopology + Three-State Static Track Slices + Orthogonal Projection ===
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompactAxisSizing(pub u32);

impl CompactAxisSizing {
    pub const TAG_AUTO: u8 = 0;
    pub const TAG_FIT: u8 = 1;
    pub const TAG_SPLIT_LEAD: u8 = 2;
    pub const TAG_PX: u8 = 3;
    pub const TAG_DP: u8 = 4;
    pub const TAG_REM: u8 = 5;
    pub const TAG_PERCENT: u8 = 6;
    pub const TAG_FR: u8 = 7;
    pub const TAG_FLEX_FIT: u8 = 8;
    pub const TAG_TOKEN: u8 = 9;
    pub const TAG_POOL: u8 = 10;
    pub const POOL_DYNAMIC_BIT: u32 = 1 << 27;
    pub const POOL_INDEX_MASK: u32 = 0x07FF_FFFF;

    #[inline]
    pub fn pack_f28(tag: u8, val: f32) -> Self {
        let clean = if val.is_finite() && val > 0.0 { val } else { 0.0 };
        Self(((tag as u32) << 28) | ((clean.to_bits() >> 3) & 0x0FFF_FFFF))
    }

    #[inline]
    pub const fn unpack_f28(self) -> f32 {
        f32::from_bits((self.0 & 0x0FFF_FFFF) << 3)
    }

    #[inline]
    pub const fn from_token(schema: TokenSchemaId, slot: TokenSlotId) -> Self {
        Self(((Self::TAG_TOKEN as u32) << 28) | ((schema.0 as u32) << 16) | (slot.0 as u32))
    }

    #[inline]
    pub const fn from_pool(pool_idx: u32, is_dynamic_slot: bool) -> Self {
        let dyn_bit = if is_dynamic_slot { Self::POOL_DYNAMIC_BIT } else { 0 };
        Self(((Self::TAG_POOL as u32) << 28) | dyn_bit | (pool_idx & Self::POOL_INDEX_MASK))
    }

    #[inline]
    pub const fn tag(self) -> u8 {
        (self.0 >> 28) as u8
    }

    #[inline]
    pub const fn pool_slot(self) -> (bool, usize) {
        ((self.0 & Self::POOL_DYNAMIC_BIT) != 0, (self.0 & Self::POOL_INDEX_MASK) as usize)
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
// Projection receives the resolved parent. Collapse flow before entering this kernel.
pub enum EffectiveParentTopology {
    #[default]
    Frame = 0, // 1x1 Display::Grid (<= 1 flow child; justify/align_content locked Stretch)
    Row = 1,   // row / scroll_view(.x)
    Col = 2,   // col / scroll_view(.y)
    Grid = 4,  // grid / scroll_view(.both)
    Stack = 5, // stack / hud_layer / @portal_host overlay plane (1x1 Display::Grid; Stretch)
    GridLanes = 6, // grid_lanes, masonry track packing
}

pub const AUTO_TRACK_SLICE: &[taffy::TrackSizingFunction] = &[taffy::TrackSizingFunction {
    min: taffy::MinTrackSizingFunction::auto(),
    max: taffy::MaxTrackSizingFunction::auto(),
}];
pub const CLAMPED_FIT_TRACK_SLICE: &[taffy::TrackSizingFunction] = &[taffy::TrackSizingFunction {
    min: taffy::MinTrackSizingFunction::length(0.0),
    max: taffy::MaxTrackSizingFunction::auto(),
}];
pub const FR1_TRACK_SLICE: &[taffy::TrackSizingFunction] = &[taffy::TrackSizingFunction {
    min: taffy::MinTrackSizingFunction::length(0.0),
    max: taffy::MaxTrackSizingFunction::fr(1.0),
}];

/// Register-level logical sizing enum unpacked in O(1) from SoA columns + SizingClampPool + ThemeScopePool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AxisSizing {
    Auto,
    Length(Length),
    Fit,
    Fr(f32),
    SplitLead,
    ClampFr { min: Length, fr: f32, max: Option<Length> },
    BoundedFit { min: Length, max: Option<Length> },
    ShrinkableFit { min: Length },
    ClampLength { min: Length, pref: Length, max: Length },
    FlexFit(f32),
}

#[inline]
pub fn single_cell_track(
    sizing: AxisSizing,
    parent_axis_is_extrinsic: bool,
    stretched_by_parent_or_self: bool,
    derived_extrinsic_by_aspect_ratio: bool,
) -> &'static [taffy::TrackSizingFunction] {
    match sizing {
        AxisSizing::SplitLead => FR1_TRACK_SLICE,
        AxisSizing::Auto if derived_extrinsic_by_aspect_ratio => FR1_TRACK_SLICE,
        AxisSizing::Length(l) => {
            if !parent_axis_is_extrinsic && l.has_percent() { CLAMPED_FIT_TRACK_SLICE } else { FR1_TRACK_SLICE }
        }
        AxisSizing::ClampLength { min, pref, max } => {
            if !parent_axis_is_extrinsic && (min.has_percent() || pref.has_percent() || max.has_percent()) {
                CLAMPED_FIT_TRACK_SLICE
            } else {
                FR1_TRACK_SLICE
            }
        }
        AxisSizing::Fr(_) | AxisSizing::ClampFr { .. } => {
            if parent_axis_is_extrinsic { FR1_TRACK_SLICE } else { CLAMPED_FIT_TRACK_SLICE }
        }
        AxisSizing::Auto if stretched_by_parent_or_self => {
            if parent_axis_is_extrinsic { FR1_TRACK_SLICE } else { CLAMPED_FIT_TRACK_SLICE }
        }
        AxisSizing::Auto | AxisSizing::Fit | AxisSizing::FlexFit(_) | AxisSizing::BoundedFit { max: None, .. } => {
            AUTO_TRACK_SLICE
        }
        AxisSizing::ShrinkableFit { .. } | AxisSizing::BoundedFit { max: Some(_), .. } => CLAMPED_FIT_TRACK_SLICE,
    }
}

pub fn project_node_axes_to_taffy(
    node_direction: Direction,
    sizing_x: AxisSizing,
    sizing_y: AxisSizing,
    aspect_ratio: Option<f32>,
    derived_x_by_aspect_ratio: bool,
    derived_y_by_aspect_ratio: bool,
    effective_parent: EffectiveParentTopology,
    parent_x_is_stretch: bool,
    parent_y_is_stretch: bool,
    explicit_self_align_x: Option<taffy::AlignSelf>,
    explicit_self_align_y: Option<taffy::AlignSelf>,
    split_lead_px: Option<f32>,
    resolve_len: impl Fn(Length) -> taffy::Dimension,
    out: &mut taffy::Style,
) {
    out.direction = node_direction.to_taffy();
    out.aspect_ratio = aspect_ratio.filter(|r| r.is_finite() && *r > 0.0);
    out.flex_grow = 0.0;
    out.flex_shrink = 0.0;
    out.flex_basis = taffy::Dimension::AUTO;
    out.justify_self = explicit_self_align_x;
    out.align_self = match effective_parent {
        EffectiveParentTopology::Col => explicit_self_align_x,
        _ => explicit_self_align_y,
    };
    project_axis_to_taffy(true, sizing_x, derived_x_by_aspect_ratio, effective_parent, parent_x_is_stretch, explicit_self_align_x, split_lead_px, &resolve_len, out);
    project_axis_to_taffy(false, sizing_y, derived_y_by_aspect_ratio, effective_parent, parent_y_is_stretch, explicit_self_align_y, None, &resolve_len, out);
}

pub fn project_axis_to_taffy(
    axis_is_x: bool,
    sizing: AxisSizing,
    derived_extrinsic_by_aspect_ratio: bool,
    effective_parent: EffectiveParentTopology,
    parent_axis_is_stretch: bool,
    explicit_self_align: Option<taffy::AlignSelf>,
    split_lead_px: Option<f32>,
    resolve_len: impl Fn(Length) -> taffy::Dimension,
    out: &mut taffy::Style,
) {
    let is_flex_main = matches!(
        (effective_parent, axis_is_x),
        (EffectiveParentTopology::Row, true) | (EffectiveParentTopology::Col, false)
    );
    let is_grid_like_x = axis_is_x
        && matches!(effective_parent, EffectiveParentTopology::Frame | EffectiveParentTopology::Stack | EffectiveParentTopology::Grid | EffectiveParentTopology::GridLanes);

    let set_dim = |s: &mut taffy::Style, min: taffy::Dimension, sz: taffy::Dimension, max: taffy::Dimension| {
        if axis_is_x {
            s.min_size.width = min; s.size.width = sz; s.max_size.width = max;
        } else {
            s.min_size.height = min; s.size.height = sz; s.max_size.height = max;
        }
    };
    let set_orth_align = |s: &mut taffy::Style, align: taffy::AlignSelf| {
        if is_grid_like_x { s.justify_self = Some(align); } else { s.align_self = Some(align); }
    };
    let protect_hug_from_stretch = |s: &mut taffy::Style| {
        if !is_flex_main && parent_axis_is_stretch && explicit_self_align.is_none() {
            set_orth_align(s, taffy::AlignSelf::Start);
        }
    };

    match sizing {
        AxisSizing::Auto => {
            let is_stretched_auto = !is_flex_main
                && (explicit_self_align == Some(taffy::AlignSelf::Stretch)
                    || (parent_axis_is_stretch && explicit_self_align.is_none()));
            if is_stretched_auto {
                set_dim(out, taffy::Dimension::length(0.0), taffy::Dimension::AUTO, taffy::Dimension::AUTO);
                set_orth_align(out, taffy::AlignSelf::Stretch);
            } else if derived_extrinsic_by_aspect_ratio {
                // Blocks CSS Flexbox §4.5 automatic minimum size from breaking aspect_ratio & Extrinsic contract
                set_dim(out, taffy::Dimension::length(0.0), taffy::Dimension::AUTO, taffy::Dimension::AUTO);
            } else {
                set_dim(out, taffy::Dimension::AUTO, taffy::Dimension::AUTO, taffy::Dimension::AUTO);
            }
        }
        AxisSizing::Length(l) => {
            set_dim(out, taffy::Dimension::AUTO, resolve_len(l), taffy::Dimension::AUTO);
        }
        AxisSizing::Fit => {
            set_dim(out, taffy::Dimension::AUTO, taffy::Dimension::AUTO, taffy::Dimension::AUTO);
            if !is_flex_main { protect_hug_from_stretch(out); }
        }
        AxisSizing::BoundedFit { min, max } => {
            let max_d = max.map(&resolve_len).unwrap_or(taffy::Dimension::AUTO);
            set_dim(out, resolve_len(min), taffy::Dimension::AUTO, max_d);
            if !is_flex_main { protect_hug_from_stretch(out); }
        }
        AxisSizing::SplitLead => {
            let w = split_lead_px.filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0);
            set_dim(out, taffy::Dimension::AUTO, taffy::Dimension::length(w), taffy::Dimension::AUTO);
        }
        AxisSizing::Fr(n) => {
            let safe_n = if n.is_finite() && n > 0.0 { n } else { 0.0 };
            set_dim(out, taffy::Dimension::length(0.0), taffy::Dimension::AUTO, taffy::Dimension::AUTO);
            if is_flex_main {
                out.flex_grow = safe_n; out.flex_shrink = 1.0; out.flex_basis = taffy::Dimension::length(0.0);
            } else {
                set_orth_align(out, taffy::AlignSelf::Stretch);
            }
        }
        AxisSizing::ClampFr { min, fr, max } => {
            let safe_fr = if fr.is_finite() && fr > 0.0 { fr } else { 0.0 };
            let max_d = max.map(&resolve_len).unwrap_or(taffy::Dimension::AUTO);
            set_dim(out, resolve_len(min), taffy::Dimension::AUTO, max_d);
            if is_flex_main {
                out.flex_grow = safe_fr; out.flex_shrink = 1.0; out.flex_basis = taffy::Dimension::length(0.0);
            } else {
                set_orth_align(out, taffy::AlignSelf::Stretch);
            }
        }
        AxisSizing::ShrinkableFit { min } => {
            if is_flex_main {
                set_dim(out, resolve_len(min), taffy::Dimension::AUTO, taffy::Dimension::AUTO);
                out.flex_shrink = 1.0;
            } else {
                set_dim(out, resolve_len(min), taffy::Dimension::AUTO, taffy::Dimension::percent(1.0));
                protect_hug_from_stretch(out);
            }
        }
        AxisSizing::ClampLength { min, pref, max } => {
            set_dim(out, resolve_len(min), resolve_len(pref), resolve_len(max));
        }
        AxisSizing::FlexFit(n) => {
            let safe_n = if n.is_finite() && n > 0.0 { n } else { 0.0 };
            set_dim(out, taffy::Dimension::AUTO, taffy::Dimension::AUTO, taffy::Dimension::AUTO);
            if is_flex_main { out.flex_grow = safe_n; out.flex_shrink = 1.0; }
        }
    }
}

pub fn reproject_container_children_in_place(
    tree: &mut UiTree,
    container_node: NodeId,
    new_topology: EffectiveParentTopology,
    new_x_stretch: bool,
    new_y_stretch: bool,
) {
    let mut cur = tree.first_child(container_node);
    while let Some(node) = cur {
        if tree.is_display_none(node) || tree.is_exiting_snapshot(node) || tree.is_portal_root(node) {
            // Skip entire inactive/exiting/portal subtree
        } else if tree.is_display_contents(node) {
            if let Some(inner) = tree.first_child(node) {
                cur = Some(inner);
                continue;
            }
        } else {
            tree.reproject_child_axes(node, new_topology, new_x_stretch, new_y_stretch);
            let _ = tree.taffy_cache_mut(node).clear();
        }
        let mut climb = Some(node);
        cur = None;
        while let Some(n) = climb {
            if n == container_node { break; }
            if let Some(next) = tree.next_sibling(n) {
                cur = Some(next);
                break;
            }
            climb = tree.parent(n);
        }
    }
}

pub fn invalidate_container_subscribers(
    tree: &mut UiTree,
    container_host: NodeId,
    flipped_bits: u8,
) {
    let count = tree.container_subscriber_count(container_host);
    for i in 0..count {
        let sub = tree.container_subscriber_at(container_host, i);
        if (sub.watch_mask & flipped_bits) == 0 || tree.is_exiting_snapshot(sub.node) {
            continue;
        }
        if let Some((topo, x_str, y_str)) = tree.reevaluate_container_layout_style(sub.node) {
            reproject_container_children_in_place(tree, sub.node, topo, x_str, y_str);
        }
        let mut anc = Some(sub.node);
        while let Some(n) = anc {
            if !tree.is_display_contents(n) {
                let _ = tree.taffy_cache_mut(n).clear();
            }
            if n == container_host {
                break;
            }
            anc = tree.effective_physical_layout_parent(n);
        }
    }
}

#[inline]
pub fn clear_taffy_cache_to_root(tree: &mut UiTree, start: NodeId) {
    let mut anc = Some(start);
    while let Some(n) = anc {
        if !tree.is_display_contents(n)
            && matches!(tree.taffy_cache_mut(n).clear(), taffy::ClearState::AlreadyEmpty)
            && n != start
        {
            break;
        }
        anc = tree.effective_physical_layout_parent(n);
    }
}

pub fn finalize_child_placement(
    effective_parent: EffectiveParentTopology,
    parent_direction: Direction,
    offset_inline: Option<taffy::LengthPercentageAuto>,
    offset_block: Option<taffy::LengthPercentageAuto>,
    out: &mut taffy::Style,
) {
    if matches!(effective_parent, EffectiveParentTopology::Stack | EffectiveParentTopology::Frame) {
        out.grid_row = taffy::helpers::line(1);
        out.grid_column = taffy::helpers::line(1);
        out.position = taffy::Position::Static;
        out.inset = taffy::Rect::auto();
        if offset_inline.is_some() || offset_block.is_some() {
            out.position = taffy::Position::Relative;
            if let Some(ox) = offset_inline {
                // The inline inset follows the resolved parent direction.
                if parent_direction.is_rtl() { out.inset.right = ox; } else { out.inset.left = ox; }
            }
            if let Some(oy) = offset_block {
                out.inset.top = oy;
            }
        }
    }
}

// === 3. Zero-Panic split_scope Frame + Effective-Parent Pre-Pass Writeback + 9-Slot Anti-Ghosting ===
#[derive(Debug, Clone, Copy)]
pub struct SplitScopeFrame {
    pub x_split: f32,
    pub leaf_min: f32,
    pub delta_x: f32,
}

impl SplitScopeFrame {
    #[inline]
    pub fn resolve_content_box_width(
        known_border_w: Option<f32>,
        own_pref_w: Option<f32>,
        available_border_w: f32,
        own_min_w: f32,
        own_max_w: f32,
        own_pad_x: f32,
        own_border_x: f32,
        own_scrollbar_gutter_x: f32,
    ) -> f32 {
        let border_w = resolve_definite_border_box(known_border_w, own_pref_w, available_border_w, own_min_w, own_max_w);
        (border_w - own_pad_x - own_border_x - own_scrollbar_gutter_x).max(0.0)
    }

    #[inline]
    pub fn enter(w_content_box: f32, ratio: f32, min_split: f32, max_split: f32, min_field: f32, leaf_min: f32) -> Self {
        let w = if w_content_box.is_finite() { w_content_box.max(0.0) } else { 0.0 };
        let mf = if min_field.is_finite() { min_field.max(0.0) } else { 0.0 };
        let hi = css_clamp(0.0, max_split, (w - mf).max(0.0));
        let lo = css_clamp(0.0, min_split, hi);
        let x_split = css_clamp(lo, w * ratio, hi);
        Self { x_split, leaf_min: if leaf_min.is_finite() { leaf_min.max(0.0) } else { 0.0 }, delta_x: 0.0 }
    }

    #[inline]
    pub fn descend(self, child_margin_pad_border_start: f32) -> Self {
        let step = if child_margin_pad_border_start.is_finite() { child_margin_pad_border_start } else { 0.0 };
        Self { delta_x: self.delta_x + step, ..self }
    }

    #[inline]
    pub fn resolve_lead_width(self, prior_fixed_siblings_gaps_and_own_margin_start: f32) -> f32 {
        let off = if prior_fixed_siblings_gaps_and_own_margin_start.is_finite() {
            prior_fixed_siblings_gaps_and_own_margin_start
        } else {
            0.0
        };
        (self.x_split - (self.delta_x + off)).max(self.leaf_min)
    }
}

#[inline]
pub fn sync_child_split_cache(tree: &mut UiTree, node: NodeId, effective_frame: Option<SplitScopeFrame>) {
    let Some(frame) = effective_frame else { return; };
    if let Some(pool_slot) = tree.split_cache_slot(node) {
        let stamp = [(frame.x_split - frame.delta_x).to_bits(), frame.leaf_min.to_bits()];
        let cached = tree.split_cache_entry_mut(pool_slot);
        if *cached != stamp {
            let _ = tree.taffy_cache_mut(node).clear();
            *cached = stamp;
        }
    }
}

#[inline]
pub fn pre_resolve_direct_split_lead_children(
    tree: &mut UiTree,
    container_id: NodeId,
    container_topology: EffectiveParentTopology,
    container_content_frame: Option<SplitScopeFrame>,
) {
    let Some(frame) = container_content_frame else { return; };
    if !tree.flags(container_id).contains(NodeFlags::HAS_DIRECT_SPLIT_LEAD) {
        return;
    }
    let inline_gap = if container_topology == EffectiveParentTopology::Row { tree.resolved_fixed_inline_gap(container_id) } else { 0.0 };
    let mut prior_row_acc = 0.0f32;
    let mut prior_visible_count = 0u32;

    let mut cur = tree.first_child(container_id);
    while let Some(node) = cur {
        if tree.is_display_none(node) || tree.is_exiting_snapshot(node) || tree.is_portal_root(node) {
            // Skip entire inactive/exiting/portal subtree
        } else if tree.is_display_contents(node) {
            if let Some(inner) = tree.first_child(node) {
                cur = Some(inner);
                continue;
            }
        } else if tree.flags(node).contains(NodeFlags::IS_SPLIT_LEAD) {
            let lead_margin_start = tree.resolved_fixed_margin_start(node);
            let offset = if container_topology == EffectiveParentTopology::Row {
                prior_row_acc + (prior_visible_count as f32) * inline_gap + lead_margin_start
            } else {
                lead_margin_start
            };
            let target_dim = taffy::Dimension::length(frame.resolve_lead_width(offset));
            if tree.taffy_style(node).size.width != target_dim {
                tree.taffy_style_mut(node).size.width = target_dim;
                let _ = tree.taffy_cache_mut(node).clear();
            }
            if container_topology == EffectiveParentTopology::Row {
                return;
            }
        } else if container_topology == EffectiveParentTopology::Row {
            prior_row_acc += tree.resolved_fixed_outer_width(node);
            prior_visible_count += 1;
        }
        let mut climb = Some(node);
        cur = None;
        while let Some(n) = climb {
            if n == container_id { break; }
            if let Some(next) = tree.next_sibling(n) {
                cur = Some(next);
                break;
            }
            climb = tree.parent(n);
        }
    }
}

// === 4. 8 B/Node 11-Property Typography Inheritance + Four-State InkSlotId + 64-Bit Bloom Filter ===
const DYNAMIC_INK_BIT: u32      = 1 << 31;
const TOKEN_INK_BIT: u32        = 1 << 30;
const INK_TAG_MASK: u32         = DYNAMIC_INK_BIT | TOKEN_INK_BIT;
const GRADIENT_INK_BITS: u32    = DYNAMIC_INK_BIT | TOKEN_INK_BIT;
const GRADIENT_DYNAMIC_BIT: u32 = 1 << 29;
const GRADIENT_INDEX_MASK: u32  = 0x1FFF_FFFF;
const INK_INDEX_MASK: u32       = !INK_TAG_MASK;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricField<T> {
    Literal(T),
    Token(TokenSchemaId, TokenSlotId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextMetricsId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InkSlotId(pub u32);

impl InkSlotId {
    #[inline] pub const fn from_static_rgba(index: u32) -> Self { Self(index & INK_INDEX_MASK) }
    #[inline] pub const fn from_dynamic_slot(index: u32) -> Self { Self(DYNAMIC_INK_BIT | (index & INK_INDEX_MASK)) }
    #[inline] pub const fn from_token(schema: TokenSchemaId, slot: TokenSlotId) -> Self {
        Self(TOKEN_INK_BIT | ((schema.0 as u32) << 16) | (slot.0 as u32))
    }
    #[inline] pub const fn from_gradient(index: u32, is_dynamic_slot: bool) -> Self {
        let dyn_bit = if is_dynamic_slot { GRADIENT_DYNAMIC_BIT } else { 0 };
        Self(GRADIENT_INK_BITS | dyn_bit | (index & GRADIENT_INDEX_MASK))
    }
    #[inline] pub const fn is_dynamic(self) -> bool { (self.0 & INK_TAG_MASK) == DYNAMIC_INK_BIT }
    #[inline] pub const fn is_token(self) -> bool { (self.0 & INK_TAG_MASK) == TOKEN_INK_BIT }
    #[inline] pub const fn is_gradient(self) -> bool { (self.0 & INK_TAG_MASK) == GRADIENT_INK_BITS }
    #[inline] pub const fn gradient_slot(self) -> Option<(bool, usize)> {
        if self.is_gradient() {
            Some(((self.0 & GRADIENT_DYNAMIC_BIT) != 0, (self.0 & GRADIENT_INDEX_MASK) as usize))
        } else {
            None
        }
    }
    #[inline] pub const fn as_token(self) -> Option<(TokenSchemaId, TokenSlotId)> {
        if self.is_token() {
            Some((TokenSchemaId(((self.0 >> 16) & 0xFF) as u8), TokenSlotId((self.0 & 0xFFFF) as u16)))
        } else {
            None
        }
    }
    #[inline] pub const fn pool_index(self) -> usize { (self.0 & INK_INDEX_MASK) as usize }
    #[inline] pub const fn bloom_bit(self) -> u64 {
        if self.is_dynamic() { 1u64 << (self.pool_index() & 63) } else { 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeTypographySlots {
    pub metrics: TextMetricsId, // 4 B (10 inheritable metrics only; non-inheritable max_lines lives in TextLeafPayload)
    pub ink: InkSlotId,         // 4 B -> stored in ThemeScopeEntry.theme_baseline for 8 B Popover .reset copy
}
```

---

## 8. Normative Appendices: Deterministic Static Contracts and Companion Engineering Specs

### Appendix A: Built-In `@` Directive Signatures

| Directive | Legal Attachment Target | Required / Optional Arguments & Static Constraints |
| --- | --- | --- |
| `@virtual` | `ForSource` (direct child of viewport container) | Positional `adapter: VirtualAdapter<T>`; **1D/2D axis pairing (`E307_VIRTUAL_AXIS_OPTION_MISMATCH`)**: 1D viewports (`axis: .y \| .x`) forbid `row_extent`/`col_extent`/`frozen_rows`/`frozen_cols` (fixed-extent adapters require `extent`); 2D viewports (`axis: .both`) require `row_extent` + `col_extent` and forbid `extent`; optional `capacity`/`overscan`/`rows`/`cols`/`when`; 2D supports `for cell, (r, c)`; pooled items bypass `E309` 64-track limits. |
| `@container` | Any layout container node | `axis: .inline \| .block \| .size`; queried axis must prove **Extrinsic** (`E_UNBOUNDED_CONTAINER`); Border-Box two-phase evaluation; `<= 8` breakpoints; thresholds restricted to non-`%` `ConstExpr`/static `$Token`; forbids interactive pseudo-states (`E308`); self-queries forbid outer-box mutation (`E304`); does not cross `@portal` (`E306`); breakpoint flips invalidate subscribers in lexical preorder (never skipping `display: .none`). |
| `@scroll_scope` | Retained container node | No arguments. Accepts `@scroll_scope` or `@scroll_scope()` after the node head or inside its property list. The nearest scope strictly bounds host lookup: prefer an ancestor host within it, otherwise its first live visible host in preorder, skipping nested scopes, portals, and hidden hosts; never fall through to an outer host. |
| `@flip(...)` | Node attachment only | Required `duration: Duration`, finite and bounded to `0ms..=60000ms`. Optional `curve: CurveEnum` defaults to `.ease_out`, optional `mode: .redraw \| .scale` defaults to `.redraw`, and optional `key: String` must be a non-empty constant. Without `key` the node performs same-node layout FLIP. A key is hashed with a stable component-instance namespace, excluding loop iteration identity. At most one attachment is allowed. It conflicts with `enter`/`exit`/`keep`/`infinite` animation lifecycles and choreography. It is forbidden in `skin` and Mod injection. Reduced motion snaps to the destination. |
| `@portal_host` | Retained container node | `space: .local`, `clip: .panel \| .surface`, `modal: .local \| .surface`; maintains an out-of-flow 1×1 Overlay `Stack` Plane laid out in a single pass immediately after normal-flow children finish. |
| `@portal` | Retained overlay node | `to: Handle` (target must carry `@portal_host`, lie outside self subtree, and be acyclic -> **`E310_INVALID_PORTAL_TARGET`**). Uses `effective_parent = Stack` and inherits `ThemeScopeId(u16)`/`theme_baseline`/`direction`/`context` lexically while routing `clear_taffy_cache_to_root` via `@portal_host`. Acts as `typography_boundary: .reset` and a hard geometry barrier for `@container`/`split_scope` (`E306`). |
| `@anchor_to` | **Only nodes also carrying `@portal` (`E310` otherwise)** | Positional `target: Handle \| DomainAnchorExpr`. Forbids cross-loop/cross-repeated-`fill` handles (`E_LOOP_SCOPED_HANDLE`). Optional `placement`, `collision`, `gap`, `cross_offset`, `margin`, `size`, `fallback`, `limit_shift`, `hide_when_clipped`, `behind`, and `offscreen` follow the placement contract below. |
| `@attach_to` | Behavioral decorator node | Positional `target: Handle`; optional `route: .context \| .hover \| ...`; legal within the same loop / repeated `fill` iteration. |
| `@visual_from` | Retained child node | Positional `target: Handle` + 1 or more `PseudoState` channels (e.g., `.hover`, `.open`); explicitly subscribes to target node pseudo-states in the same component. |
| `@state_scope` | Retained node attachment or head | `@state_scope(panel)` binds `scope::panel.hover` for descendants in the same portal tree. Forbidden in Mods. |
| `@wire` | Retained node inside `wraps` or exported compound sub-part | Registered `namespace::Controller::Role` or built-in `headless::<Controller>::<Role>` across all 50 canonical built-in controllers (`0x0F ControllerWireTable`, `2 B` ROM `WireAttachment`, `0 B/node` RAM). Strictly separated from visual/Mod `as [export] part`. Forbidden in `skin` and `@mod` (`E507`). |
| `@item_group` | Retained container node | No arguments. Maintains structural `.first_item` (bit 22) and `.last_item` (bit 23) on direct visible flow children in `O(1)` with zero implicit negative margins or z-index mutations. Forbidden on leaf nodes (`E505`) and in `skin`/`@mod` (`E507`). |
| `@high_contrast` | Theme header | Bare, at most once. Contributes to `.high_contrast` through lexical theme selection. |
| `@max_depth` | Component header (`AppComponent` only) | Positional `N: UINT` (`1 <= N <= 8`, `<= 32` SCC clones); optional `remaining as rem` binds remaining depth `Int`. Constant-folded top-down `#0..N` clones preserve `Survivor Map` across depth increases, broadcast `@mod override` across all clones, and emit `E216` if an unpruned recursive call survives at `#N`. |
| `@theme` | Any retained node | `apply: ThemeExpr` (`ThemeRef`, `TokenDecl`, non-`container.*` `? :` / `match`, or `[ThemeExpr?]` list [left-to-right last wins]) and/or pure-static `patch: { ... }` (RHS restricted to `ConstExpr` and static user `$Token` with `TokenSchemaId >= 2`; forbids `state`/`extern`/`$view`/`$env`/params -> `E413`; deduplicated in `0x11 ThemePatchTable`, rejected in Mod -> `E507`). `0 B/node` indirection via `ThemeScopePool(u16)` + `LexicalScopeFrame`; `O(1)` token-only `PAINT` switch with unchanged contrast + monotonic sticky `SUBTREE_USES_THEME_GEOM` `0 B` cursor DFS for `LAYOUT`/`METRICS`; captures `8 B` `theme_baseline` after host resolves own typography. |
| `@transition` | Node, `skin`, `NodeWhenItem`, or `@mod` | **`prop: .V`** (atomic dedup/override key; discrete props emit `E212_NON_ANIMATABLE_PROP`; `.bg` interpolates `Color <-> Color` and snaps across `Gradient`), `duration: Duration`, optional `curve: CurveEnum` (default `.ease_out`); obeys `$env.prefers_reduced_motion`; premultiplied linear color interpolation; Mod requires `prop` in authorized `Skin<...>` and total duration `<= 2000ms`. |
| `@animation` | Node, `skin`, `NodeWhenItem`, or `@mod` | Required `frames: KeyframesRef` (pure static scope), `duration: Duration`, **`track: S`** (non-empty `ConstExpr` string atomic dedup/override key); optional `curve`, `delay`, `restart`, `iterations`, `direction`, `fill`, `phase` (`.enter` defaults `fill: .backwards`; `.exit` defaults `fill: .forwards`, enables exiting snapshot, forbids `Layout` -> `E212`), **`reduced_motion: .reduce \| .keep`** (default `.reduce`; `.keep` first-party only, forbidden in Mod); `Skin` and `@mod` forbid `Keyframes` with `Emit` (`E504`); Mod enforces `delay + duration * iterations <= 2000ms` (`.exit <= 500ms`), `iterations <= 16.0` (`<= 1.0` when `duration == 0`), concurrent tracks `<= 4`, no `.infinite`. |
| `@focus` | Retained node only (`NodeAttach` or `NodeHeadItem`; forbidden in `skin`/`@mod` -> `E505`) | Parenthesized named args: `up`/`down`/`left`/`right: Handle \| .auto \| .block`, `unavailable: .auto \| .block`, `scope: ScopeEnum`, **`remember: Bool = false`** (restores last focused descendant via `Survivor Map`), `request: Int`; focusing auto-scrolls into enclosing `scroll_view`. |
| `@input_seat` | Retained container node only (forbidden in `skin`/`@mod`) | Positional `seat: SeatEnum` (e.g., `.hud`). |
| `@material` | Retained paint node, `skin`, or `@mod` with `Composite` | Positional `mat: Material`; optional `params: Record` (64 B-aligned static reflection schema; `Composite` capability; single material slot per node/part). |
| `@shortcut` | Inside `keymap` blocks only (forbidden in `skin`/`@mod`) | Positional `chord: S`, `action: ActionRef`; optional `route`, `allow_in_text_input: Bool`. |
| `@bounded` | Eager inner `for` only | `max: Int` (static positive upper bound checked before unrolling). |
| `@deprecated` | All contract declarations (including `Out`/`Computed`/`SkinParam`) and `PartSpec`/`ExportPartFwd` (supports `[ NL ]`) | Required `note: S`; optional `since: S`, `replace_with: S`. |
| `@story` | Catalog preview entry documents only | Positional `id: S`; stripped from release builds and `fret-bindgen` closure. |

*(Top-level `@mod override` is a declaration header. `skin` and `@mod override` permit only `@transition`, `Emit`-free `@animation`, and authorized `@material`. Other directives emit `E505`.)*

#### Anchored placement options

- `placement` sets the preferred logical side and alignment. `collision` accepts
  `.none`, `.flip`, `.shift`, or `.flip_shift`. `fallback` overrides the flip
  strategy with `.none`, `.flip` (opposite side only), or `.best_fit` (all sides).
  `limit_shift: Bool` limits an enabled shift so the popup stays attached to the reference.
- `gap: Length` moves the popup outward along the resolved side.
  `cross_offset: Length` moves it toward the end of that side, with inline
  offsets following RTL. `margin: Length` insets the collision boundary and
  clamps negative values to zero.
- `size` accepts `.intrinsic`, `.match_anchor_width`, `.min_anchor_width`,
  `.fit_main`, `.fit_cross`, or `.fit_available` (both fit axes). Use a list
  such as `[.match_anchor_width, .fit_main]` to combine distinct flags. The two
  anchor width modes are mutually exclusive, and `.intrinsic` stands alone.
  Matching a known anchor width can use one measurement. Minimum width and
  available-space caps may remeasure once after resolving placement.
- `hide_when_clipped` accepts `.keep`, `.report`, `.suspend`, or `.retire`.
  `.report` exposes clipping in placement status, `.suspend` preserves the
  opening while hiding it, and `.retire` closes it. A declarative portal
  defaults to `.suspend`. A controller-owned portal inherits its controller's
  presentation policy for omitted fields.
- 3D world projection accepts `behind: .hide | .clamp` (default `.hide`) and
  `offscreen: .visible | .hide | .clamp_rect | .clamp_ellipse` (default `.visible`).

### Appendix B: Standard Prelude Bounded `O(1)` Zero-Panic Pure Functions

- **Named Prelude enums & typed headless controller enums**: `AnchorSide`, `AnchorAlign`, `Placement`, `Orientation`, and `ColorScheme` (`.light`, `.dark`) are globally available in component and controller signatures alongside the closed headless controller keyword enums (`Activation`, `Visibility`, `Collision`, `ValueUnit`, `Pattern`, `SelectionFallback`, `KeepLifecycle`, `IndicatorSpace`, `CueHaptic`, `SwipeDirection`, `SelectionMode`, `CollisionDetection`, `Displacement`, `Presentation`). Legacy string literals on built-in headless controller enum props are rejected with **`E205`**. Controller geometry such as gaps, offsets, and margins uses `Length` with units (for example `8dp`). Counts and indices remain integral.
- **Channel & slot presence**: **`is_provided(ch) -> Bool`** (accepts any `inout` parameter or `consume [inout]` binding; returns `Bool` for channel presence; narrows unbacked reads via standard `(when_true, when_false)` boolean flow facts) and **`has_slot()` / `has_slot(slot_name) -> Bool`** (`AppComponent`-only; validates that the enclosing component declares the default or named slot directly or via `fill ... => slot ...`; returns `true` only for a final `Populated` result after resolving up to 64 relays, including any selected relay fallback (§5); lowered to `OP_HAS_SLOT = 0x25`).
- **Polymorphic math, clamping & ratio conversion**:
  - **`min(a, b)`**, **`max(a, b)`**, **`clamp(min, val, max)`** (CSS visual order across `T ∈ { Int, Number, Ratio, NonPercentLength, Angle, Duration }` and `Size`; zero-panic `css_clamp` with `min`-wins; wrong order emits **`E215_INVALID_CLAMP_ORDER`**);
  - **`abs(x)`** (`{ Int, Number, NonPercentLength, Angle, Duration }`), `round(x)`, `floor(x)`, `ceil(x)`;
  - **`lerp(a, b, t)`** (`a, b: T ∈ { Number, NonPercentLength, Angle, Duration }`, `t: Number` accepting `Ratio` via widening), **`inverse_lerp(a, b, v) -> Number`**, **`remap(v, in_lo, in_hi, out_lo, out_hi) -> OutT`** (degenerate ranges trigger single-slot `Fault`, zero `NaN`);
  - **`ratio(x: Number) -> Ratio`** (clamps `[0.0, 1.0]`, `NaN` triggers single-slot `Fault`; rejects non-zero int or out-of-range constant args) and `len(xs)`.
  - `sin(angle)` and `cos(angle)` return `Number` and accept an `Angle` or a numeric value in radians. `atan2(y, x)` takes two numeric values and returns `Angle`.
  - **`sqrt(x: Number) -> Number`** returns the non-negative square root. A provably negative operand emits **`E205`**. A negative runtime value faults the affected binding. Unselected short-circuit branches do not evaluate the call.
  - **`hypot(x: Number, y: Number) -> Number`** returns the Euclidean length of a two-dimensional vector. All five scalar functions take positional operands. Numeric inputs accept `Int`, `Number` and `Ratio`. Unwrap nullable inputs first. Non-finite results fault the affected binding.
- **Color space & zero-offscreen gradients (HDR anti-`NaN` + premultiplied linear interpolation)**:
  - `linear_rgba(r, g, b, a)`, `srgba(r, g, b, a)`, `oklch(l, c, h)`, `with_alpha(c, a)`, `mix_color(a, b, t)` (finite non-negative RGB, Alpha clamped `[0.0, 1.0]`; Mod clamps SDR `[0.0, 1.0]` by default);
  - **`linear_gradient(angle: Angle, stops: List<(Color, Ratio)>) -> Gradient`**, **`radial_gradient(stops: List<(Color, Ratio)>, center?: (Ratio, Ratio)) -> Gradient`**, **`conic_gradient(stops: List<(Color, Ratio)>, from?: Angle, center?: (Ratio, Ratio)) -> Gradient`** (`2..=8` stops bounded statically and at runtime, indexed via `InkSlotId` `0b11` + `PaintPayloadBuffer` SSBO).
- **Inline rich text, localization & input prompts**:
  - **`rich(spans: List<RichSpan>) -> RichText`** and **`span(text: String, font_family?, font_size?, font_weight?, font_style?, font_numeric?, letter_spacing?, lang?, color?) -> RichSpan`** (shares Parley inline pipeline with `t(...)`, uses `InkSlotId` as Parley `Brush`, marks `SUBTREE_USES_THEME_GEOM` on metrics/font token spans, rejects nullable `String?`);
  - **`t(key, args?, inline?)`**, `input_prompt(action, seat?)`.
- **Keyed lookup**. `lookup(table, key)` accepts `KeyedTable<K, V>` or `KeyedTable<K, V>?` and returns `V?`. A null table or absent key produces `null`. The key must exactly match a non-null `Int`, `U64` (`u64` or `RowKey`), `String` or unit enum. Invalid types emit `E205`. The host supplies the index. Lookups take expected constant time in the number of entries and are available in components, skins and Mod overrides. Mods may import exported read-only tables only from public host paths. Inside `@virtual`, `virtual_linear_lookup` warns on `find_key` and `contains`.
- **Bounded `AppComponent` lookups (`OP_BOUNDED_LOOKUP = 0x26`, `<= 256` elements)**: **`find_key(list, field, key) -> Elem?`** and **`contains(list, key) -> Bool`** are `AppComponent`-only (`E611` in `AppSkin` and `E610` in Mods), require a non-null discrete key, and evaluate in bounded linear scan capped at `256` elements (lists with `len > 256` return a single-slot VM `Fault`). Headless `Combobox` additionally projects an `O(1)` read-only **`selected_labels: List<String?>?`** output to avoid nested DOM loops over selected tags.
- **Layout & tracks**: `repeat(n, track)` (`1..=64` -> `E309`), `minmax(min: TrackMin, max: TrackMax)` (forbids `minmax(1fr, ...)`), `fit_content(len: NonPercentLength)`, `flex_fit(n)` (Flex main axis only -> `E302`, clamps `< 0`/non-finite to `0.0`), `fr(n)` (clamps `< 0`/non-finite to `0.0`), `pct(n)` (`pct(50.0) == 50%`).

### Appendix C: Four Scalar Tiers and Dimensional Type Algebra

| Operation | Result Type | Rules & Static Rejections |
| --- | --- | --- |
| `Int` / `Ratio` / `Number` / `u64` | Four scalar tiers | `Int` (`i64`) and `Ratio` (`[0.0, 1.0]`) implicitly promote one way to `Number` (`f64`) in arithmetic, Prelude functions, and dimensional scaling. Every integer in the closed range `[-2^53, 2^53]` (`-9_007_199_254_740_992..=9_007_199_254_740_992`) is exact. Outside that range conversion rounds to the nearest representable IEEE-754 `f64`, with ties to even. `int_to_number_precision_loss` warns on promoted integer literals outside this range. Use `RowKey` for object and item IDs, `Int` for exact counts and currency minor units, and `Number` for continuous quantities and scales. `u64` never implicitly converts to float. **`Number` never implicitly converts back to `Ratio`**. |
| `Length ± Length` | `Length` | Same-unit folds directly; cross-unit (`100% - 24dp`) promotes to bounded linear `CalcLength` (`CalcPool` via `encode_calc_handle`). |
| `Length < <= > >= == != Length` | `Bool` | **Statically forbids `%` lengths in comparisons (`E205`)**; non-`%` lengths compare after converting to logical pixels via `ViewportMetrics`. |
| `Length * Number` / `Number * Length` / `Length / Number` | `Length` | Scalar scaling (naturally supports `Length * Ratio` & `Length * Int`); divide-by-zero yields single-slot `Fault` (zero panic, zero `NaN`). |
| `Length / Length` | `Number` | Statically commensurable units only (`dp / dp`, `px / px`; rejects `% / dp`); wrap with `ratio(...)` for `Ratio` ports. |
| `Angle ± Angle` / `Angle * Number` / `Angle / Angle` | `Angle` / `Angle` / `Number` | `deg`/`rad`/`turn` normalize to radians. |
| `Duration ± Duration` / `Duration * Number` / `Duration / Duration` | `Duration` / `Duration` / `Number` | `ms`/`s` normalize to milliseconds. |
| `Ratio` vs `N%` bidirectional disambiguation | Nominal `[0.0, 1.0]` | `Ratio` accepts `0`, `0.0..=1.0`, `0%..=100%`, `Ratio` exprs, and `ratio(x)` (rejects bare integer `1` and bare `Number`); `N%` resolves to `Length::Percent(N)` or `Ratio(N / 100.0)` by expected type, else emits **`E214_AMBIGUOUS_PERCENT_LITERAL`**. |
| **Statically forbidden** | Compile error `E205` | `Length * Length`, `dp + ms`, `Length + Number` (non-0), `RatioScale + px`, `Size ± Length`, implicit `u64` → float, `%` `Length` comparison, `<= 0.0` `aspect_ratio`, `<= 0` `max_lines`. |

### Appendix D: Companion Engineering Specifications
1. **[Package Manifest, Binary Container ABI, and Mod Evolution Specification](fret-pkg-abi-spec.md)** (**Frozen `v1.0-final`**): defines exact lowercase `fret.toml` / `fret.lock` (on-disk case check `E_MANIFEST_CASE_MISMATCH` / `E601`), acyclic imports (`E_CYCLIC_IMPORT` / `E602`), `role = "library | app | mod"` (`E507`), `[exports]` / `[fonts]` / `[assets]` / `[i18n]` / `[lints]`, 48 B `.fretpak` header, 80 B `.fretb` header with 17 strictly-ascending section kinds (`0x01..=0x11`, including App-only `0x0F ControllerWireTable`, `0x10 StateScopeTable`, and `0x11 ThemePatchTable`), `u32` `PseudoStateMask`, `RomCornerRadiusMode`, 3-operand `OP_LOAD_PSEUDO_STATE`, cross-package non-exhaustive `enum` (`E213`), `0x04 TypeTable` non-recursive acyclicity, `0x0D FlatExprDag` verifier, 12-pool watermark relocation, `MountProfile` / `AdmissionLimits` & `ModRuntimeLedger`, `@mod` stale-part soft degradation (`W_MOD_STALE_PART` / `W601`) vs. whole-package Fail-Closed rollback, and `E601`–`E616` / `W601`–`W603`.
   The `.fretb` header carries a structured `abi_fingerprint` at `48..64` and a BLAKE3-128 digest at `64..80`. The optional 64 B Ed25519 signature covers the 96 B message `DOMAIN_ED25519 || header[0..80]`. Before decoding sections, the loader checks compatibility against the wire tables, built-in schema, ISA version and semantic version. `E609` covers both `BindingOrVersionMismatch` and `IncompatibleAbiFingerprint`. Only the latter permits rebuilding a stale image from canonical source.
2. **Tooling & Human/AI Collaboration Specification (`fret-tooling-rfc`, Non-Blocking)**: covers headless `fret preview --mock-extern --trace-actions --screenshot`, 4-quadrant CI geometry matrix (default / `2.0x text_scale` / `.rtl` / pseudo-l10n 1.4x), LAN data-only hot-reload bridge `fret watch --remote`, `fret i18n check/extract`, `fret migrate --to=N`, single-binary `fret mcp` + `fret skill --print`, canonical `fret fmt` attribute ordering, and JSON Quick-Fix protocol.
