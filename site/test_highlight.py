"""Exercise the portable lexer, optional Tree-sitter backends and editor parity."""

import re
import unittest
from html import unescape
from pathlib import Path

from highlight import EDITOR_QUERY, QUERIES, SCOPES, fret_vocabulary, highlight, tree_sitter_backend
from verify_site import verify_highlight

SAMPLES = {
    "fret": r'''@fret(1)
@story("scopes")
/// 中文 العربية עברית 👋
/* outer /* nested */ comment */
import "./widgets.fret" as widgets
export tokens Palette as ui { paper: Color = #111822 }
export theme dark for Palette { paper = #09090b }
const limit: Int = 3
fn double(value: Int) -> Int = value + value
component CastButton(label: String, value: Int?) wraps headless::Button {
    event press()
    col(@scroll_scope, gap: 2dp) @flip(duration: 160ms) {
        row(bg: $ui.paper, isolation: true, overflow: .clip) as export part trigger: Skin<Paint> {
            on press => emit self::press()
            text(f"a {{ {double(limit)} \n 中文 👋 <>&\" }}")
            text(r#"raw <>& 👋"#)
        }
        text_input(secret: true)
        CastButton &rift(label: "Cast", value: null)
    }
}
''',
    "rust": r'''//! 中文 العربية עברית 👋
#[derive(Debug)]
pub fn scene<'a>(name: &'a str) -> Vec<String> {
    let json = r##"{"raw":"<&> 👋"}"##;
    let quoted = "a\n\"";
    /* outer /* nested */ comment */
    vec![name.to_owned(), json.to_owned(), format!("{quoted}: {}", 42u64)]
}
''',
    "toml": '''[[package.entry]] # an entry
file.path = "<&> 中文 👋"
active = true
amount = +42.0
published = 2024-07-08T12:00:00Z
notes = """中文 👋
[not.a.table] # still a string"""
''',
    "ftl": '''# Fluent strings
-trip = Atlas
route = Take { -trip } to { $city } · 中文 👋
menu = { $count ->
    [one] { NUMBER($count) } stop
   *[other] { NUMBER($count) } stops <>&"
}
    .label = Go
''',
    "wgsl": '''// Shader
@group(0) @binding(1) var<uniform> strength: f32;
@fragment fn shade() -> @location(0) vec4f { return vec4f(0.5 * strength); }
/* nested /* comment */ works */
''',
    "json": '{"name": "中文 العربية 👋 <>&\\\"", "ok": true, "units": -1.4e2, "nothing": null}\r\n',
    "bash": r'''# Build and inspect
if test -f "$file"; then
  cargo --quiet test | head -n 3
  printf '%s\n' "<&> 中文 👋" "$file" $name
fi
''',
    "pwsh": '''# Build and inspect
if ($env:NAME -eq 'Atlas') {
  Write-Host -NoNewline "<&> 中文 👋"
  $count = 3
}
''',
    "ebnf": '''(* a list *)
List ::= "[" [Item { "," Item }] "]" | "<&> 中文 👋"
''',
    "python": '''# inspect
from pathlib import Path
print(Path("<&> 中文 👋"), 42)
''',
}


def strip_html_tags(markup):
    return unescape(re.sub(r'<[^>]+>', '', markup))


def scopes(markup):
    return set(re.findall(r'class="tok-([\w-]+)"', markup))


class HighlightTest(unittest.TestCase):
    def test_stdlib_round_trip_and_scope_diversity(self):
        for language, source in {**SAMPLES, "sh": SAMPLES["bash"], "powershell": SAMPLES["pwsh"]}.items():
            with self.subTest(language=language):
                for numbered in (False, True):
                    markup = highlight(source, language, use_tree_sitter=False, numbered=numbered)
                    self.assertEqual(strip_html_tags(markup), source)
                    self.assertGreaterEqual(len(scopes(markup)), 4)
                    self.assertLessEqual(scopes(markup), SCOPES)
                    errors = []
                    verify_highlight(markup, source, language, errors)
                    self.assertEqual(errors, [])

    def test_fret_roles_and_format_interpolation(self):
        markup = highlight(SAMPLES["fret"], "fret")
        self.assertEqual(scopes(markup), SCOPES)
        for kind, value in [('attribute', '@scroll_scope'), ('attribute', '@flip'), ('tag', 'CastButton'),
                            ('tag-builtin', 'row'), ('type-builtin', 'String'), ('variable-param', 'label'),
                            ('property', 'secret'), ('property', 'isolation'), ('handle', '&amp;rift'), ('constant', 'clip'),
                            ('function', 'double'), ('namespace', 'ui'), ('escape', '{{')]:
            with self.subTest(kind=kind, value=value):
                self.assertIn(f'<span class="tok-{kind}">{value}</span>', markup)
        nested = 'f"Outer {wrap(f"Inner {item}", { width: 4dp })} tail"'
        self.assertEqual(strip_html_tags(highlight(nested, "fret")), nested)

    def test_rust_raw_strings_lifetimes_macros_and_attributes(self):
        markup = highlight(SAMPLES["rust"], "rust", use_tree_sitter=False)
        self.assertIn('<span class="tok-variable-param">&#x27;a</span>', markup)
        self.assertIn('<span class="tok-function">vec</span>', markup)
        self.assertIn('<span class="tok-attribute">derive</span>', markup)
        self.assertIn('<span class="tok-string">r##&quot;{&quot;raw&quot;:&quot;&lt;&amp;&gt; 👋&quot;}&quot;##</span>', markup)

    def test_optional_tree_sitter_queries(self):
        installed = [language for language in QUERIES if tree_sitter_backend(language)]
        if not installed:
            self.skipTest('optional Tree-sitter grammars are unavailable')
        for language in installed:
            with self.subTest(language=language):
                markup = highlight(SAMPLES[language], language)
                self.assertEqual(strip_html_tags(markup), SAMPLES[language])
                self.assertGreaterEqual(len(scopes(markup)), 4)
        if 'rust' in installed:
            self.assertIn('<span class="tok-variable-param">name</span>', highlight(SAMPLES['rust'], 'rust'))

    def test_scope_vocabulary_matches_live_editor_and_zed(self):
        editors = EDITOR_QUERY.parents[2]
        root = editors.parent
        syntax = (root / 'kits/fret-editor-core/src/syntax.rs').read_text(encoding='utf-8')
        match = re.search(r'fn keyword\(s: &str\) -> bool \{(.*?)\n\}', syntax, re.S)
        self.assertIsNotNone(match, 'fret-editor-core keyword table missing')
        _, _, expected_keywords = fret_vocabulary()
        editor_keywords = set(re.findall(r'"(\w+)"', match[1]))
        self.assertSetEqual(editor_keywords, expected_keywords | {'false', 'null', 'true'}, 'KEYWORDS')
        for name in ('highlights', 'indents', 'brackets', 'outline'):
            canonical = EDITOR_QUERY.with_name(name + '.scm')
            zed = editors / 'zed/languages/fret' / canonical.name
            self.assertEqual(canonical.read_bytes(), zed.read_bytes(), name)

    def test_dark_code_contrast(self):
        def luminance(hex_color):
            rgb = [int(hex_color[i:i + 2], 16) / 255 for i in (0, 2, 4)]
            linear = [x / 12.92 if x <= .04045 else ((x + .055) / 1.055) ** 2.4 for x in rgb]
            return sum(weight * x for weight, x in zip((.2126, .7152, .0722), linear))

        css = Path(__file__).with_name('assets').joinpath('style.css').read_text(encoding='utf-8')
        colors = dict(re.findall(r'\.tok-([\w-]+) \{ color: #([a-f\d]{6}); \}', css))
        self.assertEqual(colors.keys(), SCOPES)
        surface = luminance(re.search(r'--bg-code: #([a-f\d]{6});', css)[1])
        for name, ink in colors.items():
            self.assertGreaterEqual((luminance(ink) + .05) / (surface + .05), 4.5, name)
