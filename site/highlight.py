"""Build-time highlighting with the same semantic scopes as the live editor."""

from __future__ import annotations

import re
from functools import lru_cache
from html import escape
from importlib import import_module
from keyword import iskeyword
from pathlib import Path
from typing import NamedTuple


class Span(NamedTuple):
    start: int
    end: int
    scope: str


SCOPES = frozenset("""
    comment doc-comment keyword attribute tag-builtin tag type-builtin type constant-builtin
    constant function namespace property handle token-query variable-param string escape number
    color operator punctuation
""".split())
LANGUAGES = {"rs": "rust", "sh": "bash", "shell": "bash", "zsh": "bash", "powershell": "pwsh"}
EDITOR_QUERY = Path(__file__).resolve().parents[1] / "editors/tree-sitter-fret/queries/highlights.scm"


@lru_cache(maxsize=1)
def fret_vocabulary() -> tuple[frozenset[str], frozenset[str], frozenset[str]]:
    query = EDITOR_QUERY.read_text(encoding="utf-8")

    def words(pattern: str) -> frozenset[str]:
        return frozenset(word for block in re.findall(pattern, query) for word in re.findall(r'"(\w+)"', block))

    return (words(r'\(#any-of\? @tag\.builtin\s+([^)]*)\)'),
            words(r'\(#any-of\? @type\.builtin\s+([^)]*)\)'),
            words(r'(?m)^\[([^\]]+)\] @keyword$'))


def lexer(**rules: str) -> re.Pattern:
    return re.compile("|".join(f"(?P<{name}>{rule})" for name, rule in rules.items()), re.MULTILINE)


WORD = r'[^\W\d]\w*'
NUM = r'(?:0[xob][0-9a-fA-F_]+|\d[\d_]*(?:\.(?!\.)[\d_]+)?(?:[eE][+-]?[\d_]+)?)'
DOUBLE = r'"(?:\\[\s\S]|[^"\\])*(?:"|\Z)'
SINGLE = r"'(?:\\[\s\S]|[^'\\])*(?:'|\Z)"
TRIPLE = r'"""(?:\\[\s\S]|(?!""")[\s\S])*(?:"{3,5}|\Z)'
PUNCT = r'[{}()\[\],.;:]'
OPS = r'::|->|=>|\.\.\.|\.\.=|\.\.|&&|\|\||[<>+*/%=&|!^-]=?|[?~]'
ESCAPE = r'\\(?:u\{[\da-fA-F]+\}|u[\da-fA-F]{4}|x[\da-fA-F]{2}|[^\n])'
ESCAPES = re.compile(ESCAPE)
BLOCK_DELIMITER = re.compile(r'/\*|\*/')

FRET = lexer(doc_comment=r'///[^\r\n]*', comment=r'//[^\r\n]*', block=r'/\*',
             attribute=r'@(?:fret\(\d+\)|[a-z_]\w*)', raw=r'r(?P<hashes>#+)"', format_open=r'f"',
             string=DOUBLE, color=r'\#(?:[\da-fA-F]{8}|[\da-fA-F]{6}|[\da-fA-F]{4}|[\da-fA-F]{3})\b',
             number=NUM + r'(?:[a-z]\w*|%(?!\w))?', word=WORD, handle=r'&[a-z_]\w*', query=r'\$',
             operator=r'<=>\??|\?\.|\?\?|' + OPS, punctuation=PUNCT)
RUST = lexer(doc_comment=r'//[/!][^\r\n]*', comment=r'//[^\r\n]*', block=r'/\*',
             raw=r'(?:b|c)?r(?P<hashes>\#*)"', string=r'(?:b|c)?' + DOUBLE + r"|b?'(?:" + ESCAPE + r"|[^'\\\n])'",
             variable_param=r"'" + WORD, attribute=r'\#!?(?=\[)', number=NUM + r'(?:[uif](?:size|\d+))?',
             word=WORD, operator=OPS, punctuation=PUNCT)
TOML = lexer(comment=r'\#[^\r\n]*', raw_literal=r"'''[\s\S]*?(?:'{3,5}|\Z)|'[^'\r\n]*(?:'|$)",
             string=TRIPLE + '|' + DOUBLE,
             number=r'(?:\d{4}-\d\d-\d\d(?:[Tt ]\d\d:\d\d:\d\d(?:\.\d+)?(?:[Zz]|[+-]\d\d:\d\d)?)?|\d\d:\d\d:\d\d(?:\.\d+)?|[+-]?' + NUM + ')',
             word=r'[\w-]+', operator=r'=', punctuation=PUNCT)
JSON = lexer(string=DOUBLE, number=r'-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?', word=WORD, punctuation=PUNCT)
WGSL = lexer(comment=r'//[^\r\n]*', block=r'/\*', attribute=r'@' + WORD, number=NUM + r'[fhiu]?',
             word=WORD, operator=OPS, punctuation=PUNCT)
BASH = lexer(comment=r'(?<![^\s;|&(])\#[^\r\n]*', string=DOUBLE + r'|\$?' + SINGLE + r'|\x60[^\x60]*\x60',
             variable_param=r'\$(?:\{[^}\n]*\}|[\w!?@*#-]+)', attribute=r'(?<!\S)--?[a-zA-Z][\w-]*',
             number=r'\b\d+\b', word=r'[\w][\w./-]*', operator=r'\$\(|<<-?|>>|[=\n]|' + OPS, punctuation=PUNCT)
PWSH = lexer(comment=r'<\#[\s\S]*?(?:\#>|\Z)|\#[^\r\n]*',
             string=r'@(?:"\r?\n[\s\S]*?^"@|\x27\r?\n[\s\S]*?^\x27@)|"(?:\x60[\s\S]|[^"\x60])*"|\x27(?:\x27\x27|[^\x27])*\x27',
             variable_param=r'\$(?:\{[^}\n]*\}|[\w:]+)', attribute=r'(?<!\S)-[a-zA-Z][\w-]*',
             number=NUM, word=r'[\w][\w-]*', operator=r'\$\(|[=\n]|' + OPS, punctuation=PUNCT)
EBNF = lexer(comment=r'\(\*[\s\S]*?(?:\*\)|\Z)|//[^\r\n]*', string=DOUBLE + '|' + SINGLE,
             word=WORD, number=r'\d+', operator=r'::=|\.\.\.|[=|*+?~:-]', punctuation=PUNCT)
PYTHON = lexer(comment=r'\#[^\r\n]*', string=TRIPLE + '|' + DOUBLE + r"|'''[\s\S]*?(?:'''|\Z)|" + SINGLE,
               number=NUM, word=WORD, operator=OPS, punctuation=PUNCT)
FTL = lexer(comment=r'^[ \t]*\#{1,3}[^\r\n]*', property=r'^(?:-?[a-zA-Z][\w-]*|[ \t]+\.[\w-]+)(?=[ \t]*=)',
            placeable=r'\{', operator=r'(?<=\s)=')
FLUENT = lexer(variable_param=r'\$[\w-]+', string=DOUBLE, number=r'-?' + NUM, word=r'[\w-]+',
               operator=r'->|[*=]', punctuation=PUNCT)
LEXERS = dict(fret=FRET, rust=RUST, toml=TOML, json=JSON, wgsl=WGSL, bash=BASH, pwsh=PWSH,
              ebnf=EBNF, python=PYTHON)
KEYWORDS = {
    "rust": frozenset("as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while yield".split()),
    "wgsl": frozenset("alias break case const const_assert continue continuing default diagnostic discard else enable fn for if let loop override requires return struct switch var while".split()),
    "bash": frozenset("if then elif else fi for in do done case esac while until function select export local set source return".split()),
    "pwsh": frozenset("begin break catch class continue data do dynamicparam else elseif end enum exit filter finally for foreach function if in param process return switch throw trap try until using while".split()),
}
RUST_TYPES = frozenset("bool char str u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 String Vec Option Result Box Self".split())
WGSL_TYPE = re.compile(r'(?:vec[234][fiuh]?|mat[234]x[234][fh]?|[fiu](?:16|32)|bool|array|atomic|ptr|sampler\w*|texture_\w+)$')


def block_end(source: str, start: int) -> int:
    depth = 1
    for token in BLOCK_DELIMITER.finditer(source, start + 2):
        depth += 1 if token[0] == "/*" else -1
        if not depth:
            return token.end()
    return len(source)


def lexemes(source: str, language: str, cursor: int = 0):
    pattern = LEXERS[language]
    while match := pattern.search(source, cursor):
        start, cursor, scope = match.start(), match.end(), match.lastgroup.replace("_", "-")
        if scope == "block":
            cursor = block_end(source, start)
            scope = "doc-comment" if language == "rust" and source[start + 2:start + 3] in ("*", "!") else "comment"
        elif scope == "raw":
            close = '"' + match["hashes"]
            end = source.find(close, cursor)
            cursor = len(source) if end == -1 else end + len(close)
            scope = "raw-literal"
        yield Span(start, cursor, scope)


def escaped(source: str, token: Span, pattern: re.Pattern = ESCAPES):
    previous = token.start
    for match in pattern.finditer(source, token.start, token.end):
        if previous < match.start():
            yield Span(previous, match.start(), "string")
        yield Span(match.start(), match.end(), "escape")
        previous = match.end()
    if previous < token.end:
        yield Span(previous, token.end, "string")


FORMAT_EVENT = re.compile(ESCAPE + r'|\{\{|\}\}|["{}\n]')


def format_tokens(source: str, start: int):
    cursor = start + 2
    while event := FORMAT_EVENT.search(source, cursor):
        value = event[0]
        if value in ('"', '\n'):
            end = event.end() if value == '"' else event.start()
            if start < end:
                yield Span(start, end, "format-text")
            return
        if start < event.start():
            yield Span(start, event.start(), "format-text")
        cursor = event.end()
        if value == "{":
            yield Span(event.start(), cursor, "interpolation")
            for token in fret_lexemes(source, cursor, interpolation=True):
                yield token
                cursor = token.end
        else:
            yield Span(event.start(), cursor, "escape" if value != "}" else "format-text")
        start = cursor
    if start < len(source):
        yield Span(start, len(source), "format-text")


def fret_lexemes(source: str, cursor: int = 0, interpolation: bool = False):
    depth = 0
    while cursor < len(source):
        for token in lexemes(source, "fret", cursor):
            if token.scope == "format-open":
                cursor = token.end
                for part in format_tokens(source, token.start):
                    yield part
                    cursor = part.end
                break
            value = source[token.start:token.end]
            if interpolation and token.scope == "punctuation":
                if value == "}" and depth == 0:
                    yield token._replace(scope="interpolation")
                    return
                depth += (value == "{") - (value == "}")
            yield token
        else:
            return


def fret_spans(source: str):
    tags, types, keywords = fret_vocabulary()
    tokens = list(fret_lexemes(source))
    words = [source[t.start:t.end] for t in tokens]
    braces = []
    groups = []
    declaration = ""
    query = False
    for i, token in enumerate(tokens):
        word = words[i]
        before = words[i - 1] if i else ""
        after = words[i + 1] if i + 1 < len(words) else ""
        gap = source[tokens[i - 1].end:token.start] if i else ""
        line_start = not i or "\n" in gap or before in ("{", "}", ";")
        context = braces[-1] if braces else ""
        scope = token.scope
        if scope == "query":
            query = True
        elif gap or word not in (".", "::", "[", "]") and scope not in ("word", "string", "raw-literal"):
            query = False
        if query:
            scope = "namespace" if token.scope == "word" and before in ("$", "::") and after in (".", "[", "::") else "token-query"
        elif scope == "word":
            if word in ("true", "false", "null"):
                scope = "constant-builtin"
            elif after == "::":
                scope = "namespace"
            elif before == "." and i > 1 and (tokens[i - 2].scope in ("operator", "interpolation")
                    or words[i - 2] in ("if", "when", "using", "(", "[", ",", ":", "{")
                    or bool(source[tokens[i - 2].end:tokens[i - 1].start])):
                scope = "constant"
            elif before in (".", "?."):
                scope = "property"
            elif before in ("fn", "action", "event", "on", "emit") or (before == "::" and after == "(" and not word[0].isupper()):
                scope = "function"
            elif before == "const" or before == "::" and word[0].isupper() or context == "enum" and word[0].isupper():
                scope = "constant"
            elif before == "as" and declaration in ("tokens", "import"):
                scope = "namespace"
            elif before == "part" or (context in ("tokens", "theme") and after in ("{", "=")):
                scope = "property"
            elif after in (":", "<=>", "<=>?") and not (line_start and word in keywords):
                scope = "variable-param" if groups and declaration in ("component", "fn", "skin") else "property"
            elif before == "component":
                scope = "tag"
            elif word in tags and (after == "(" or not groups and line_start):
                scope = "tag-builtin"
            elif word in keywords:
                scope = "keyword"
                if word in ("component", "enum", "struct", "tokens", "theme", "skin", "fn", "import"):
                    declaration = word
            elif word in types:
                scope = "type-builtin"
            elif context == "component" and not groups and (line_start or after.startswith("&")):
                scope = "tag"
            elif word[0].isupper() or before == "theme":
                scope = "type"
            elif after == "(":
                scope = "function"
        elif scope == "punctuation":
            if word in ("(", "["):
                groups.append(word)
            elif word in (")", "]") and groups:
                groups.pop()
            elif word == "{" and not groups:
                braces.append(declaration or context)
                declaration = ""
            elif word == "}" and not groups and braces:
                braces.pop()
        elif scope in ("raw-literal", "format-text"):
            yield token._replace(scope="string")
            continue
        elif scope == "interpolation":
            scope = "punctuation"
        if scope == "string":
            yield from escaped(source, token)
        elif scope in SCOPES:
            yield token._replace(scope=scope)


def fluent_spans(source: str):
    cursor = 0
    while match := FTL.search(source, cursor):
        cursor = match.end()
        if match.lastgroup != "placeable":
            yield Span(match.start(), cursor, match.lastgroup)
            continue
        yield Span(match.start(), cursor, "punctuation")
        depth = 1
        for token in FLUENT.finditer(source, cursor):
            cursor = token.end()
            scope = token.lastgroup.replace("_", "-")
            if scope == "word":
                scope = "function" if source[cursor:].lstrip().startswith("(") else "constant"
            yield Span(token.start(), cursor, scope)
            if scope == "punctuation":
                depth += (token[0] == "{") - (token[0] == "}")
                if not depth:
                    break


def fallback(source: str, language: str):
    if language == "fret":
        yield from fret_spans(source)
        return
    if language == "ftl":
        yield from fluent_spans(source)
        return
    if language not in LEXERS:
        return
    keywords = KEYWORDS.get(language, ())
    tokens = list(lexemes(source, language))
    words = [source[t.start:t.end] for t in tokens]
    table = False
    command = True
    shell = language in ("bash", "pwsh")
    for i, token in enumerate(tokens):
        word = words[i]
        before = words[i - 1] if i else ""
        after = words[i + 1] if i + 1 < len(words) else ""
        gap = source[tokens[i - 1].end:token.start] if i else ""
        scope = token.scope
        if language == "toml" and word in ("[", "]"):
            if word == "[" and (not i or "\n" in gap):
                table = True
            elif word == "]":
                table = False
        if word == "\n":
            command = True
            continue
        if language == "toml" and table and scope in ("word", "string", "raw-literal", "number"):
            scope = "namespace"
        elif language in ("json", "toml") and scope in ("word", "string", "raw-literal", "number") and after == (":" if language == "json" else "="):
            scope = "property"
        elif scope == "raw-literal":
            scope = "string"
        elif scope == "string" and not shell:
            yield from escaped(source, token)
            continue
        elif scope == "word":
            if word in ("true", "false", "null", "inf", "nan") and language in ("rust", "wgsl", "toml", "json"):
                scope = "constant-builtin"
            elif word in keywords or language == "python" and iskeyword(word):
                scope = "keyword"
                command = word in ("do", "then", "else", "elif", "if")
            elif language == "rust" and (word in RUST_TYPES or word[0].isupper()):
                scope = "type-builtin" if word in RUST_TYPES else "type"
            elif language == "wgsl" and WGSL_TYPE.fullmatch(word):
                scope = "type-builtin"
            elif language == "rust" and before == "[" and i >= 2 and words[i - 2] in ("#", "#!"):
                scope = "attribute"
            elif language in ("rust", "wgsl", "python") and (after in ("(", "!") or before in ("fn", "def")):
                scope = "function"
            elif language == "rust" and (after == "::" or before in ("use", "mod")):
                scope = "namespace"
            elif language in ("rust", "wgsl") and after == ":":
                scope = "property"
            elif shell and after == "=":
                scope = "variable-param"
            elif shell and command:
                scope = "function"
                command = False
            elif language == "ebnf":
                scope = "property" if after == "::=" or after == "=" else "type"
        elif shell and word in (";", "|", "&&", "||", "$("):
            command = True
        if scope in SCOPES:
            yield token._replace(scope=scope)


# The AST supplies roles for real language constructs. Lexical spans also
# handle incomplete examples, escapes, and punctuation.
QUERIES = {
    "rust": """
        (function_item name: (identifier) @function)
        (call_expression function: (identifier) @function)
        (call_expression function: (field_expression field: (field_identifier) @function))
        (macro_invocation macro: (identifier) @function)
        (attribute (identifier) @attribute)
        (parameter pattern: (identifier) @variable-param)
        (primitive_type) @type-builtin
        (const_item name: (identifier) @constant)
        (field_identifier) @property
    """,
    "toml": """
        (comment) @comment
        (pair . [(bare_key) (quoted_key) (dotted_key)] @property)
        (table . [(bare_key) (quoted_key) (dotted_key)] @namespace)
        (table_array_element . [(bare_key) (quoted_key) (dotted_key)] @namespace)
    """,
    "json": """
        (pair key: (string) @property)
        [(true) (false) (null)] @constant-builtin
        (number) @number
    """,
    "bash": """
        (command_name) @function
        (variable_name) @variable-param
        (function_definition name: (word) @function)
        (comment) @comment
    """,
}


@lru_cache(maxsize=None)
def tree_sitter_backend(language: str):
    if language not in QUERIES:
        return None
    try:
        from tree_sitter import Language, Parser, Query, QueryCursor
        grammar = import_module("tree_sitter_" + language)
    except ImportError:
        return None
    syntax = Language(grammar.language())
    return Parser(syntax), Query(syntax, QUERIES[language]), QueryCursor


def apply_query(source: str, spans: list[Span], backend) -> list[Span]:
    parser, query, cursor = backend
    tree = parser.parse(source.encode("utf-8"))
    offsets = {0: 0}
    byte = 0
    for index, ch in enumerate(source, 1):
        byte += len(ch.encode("utf-8"))
        offsets[byte] = index
    matches = cursor(query).matches(tree.root_node)
    captures = {}
    for _, match in matches:
        for scope, nodes in match.items():
            for node in nodes:
                captures.setdefault((offsets[node.start_byte], offsets[node.end_byte]), scope)
    merged = {(span.start, span.end): span.scope for span in spans}
    for (start, end), scope in sorted(captures.items()):
        if start < end and ((start, end) in merged or not any(a < end and start < b for a, b in merged)):
            merged[start, end] = scope
    return [Span(a, b, scope) for (a, b), scope in sorted(merged.items())]


def highlight(source: str, language: str, *, use_tree_sitter: bool = True, numbered: bool = False) -> str:
    """Return escaped HTML containing only text and semantic token spans."""
    language = LANGUAGES.get(language, language)
    tokens = list(fallback(source, language))
    if use_tree_sitter and (backend := tree_sitter_backend(language)) is not None:
        tokens = apply_query(source, tokens, backend)
    html = ['<span class="source-line">'] if numbered else []

    def append(text, scope=None):
        lines = text.split('\n') if numbered else [text]
        for i, line in enumerate(lines):
            if i:
                html.append('</span>\n<span class="source-line">')
            if line:
                value = escape(line).replace('\r', '&#13;')
                html.append(f'<span class="tok-{scope}">{value}</span>' if scope else value)

    previous = 0
    for start, end, scope in tokens:
        append(source[previous:start])
        append(source[start:end], scope)
        previous = end
    append(source[previous:])
    if numbered:
        html.append('</span>')
    return "".join(html)
