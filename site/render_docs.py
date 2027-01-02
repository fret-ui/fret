"""Render the Markdown subset used in Fret's published documentation."""
from __future__ import annotations

import posixpath
import re
from html import escape, unescape
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit

from highlight import highlight

GITHUB = 'https://github.com/fret-ui/fret'
PRIMARY_LINKS = (
    ('Overview', ''), ('Components', 'components/'), ('Showcases', 'demos/'),
    ('Playground', 'demos/playground/'), ('Docs', 'docs/'),
    ('API Docs', 'https://docs.rs/fret'), ('GitHub', GITHUB),
)
INLINE = re.compile(
    r'(?P<code>`+)(?P<literal>.+?)(?P=code)|(?P<image>!?)\[(?P<label>(?:[^\]`]|`[^`]*`)+)\]\((?P<url>[^)\s]+)\)'
    r'|\*\*(?P<strong>.+?)\*\*|(?<!\w)\*(?P<em>[^*\s](?:[^*]*?[^*\s])?)\*(?!\w)|<(?P<auto>https?://[^>]+)>'
)
HEADING = re.compile(r'^(#{1,6})\s+(.+)')
ITEM = re.compile(r'^( *)([-*+]|\d+\.) +(.*)')
DIVIDER = re.compile(r'^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)+\|?\s*$')
FENCE = re.compile(r'^ *(`{3,}|~{3,})(.*)')
ANCHOR = re.compile(r'<a id="([\w-]+)"></a>')
def code_block(info: str, text: str) -> str:
    lang = re.split(r'[,\s]', info.strip())[0] or 'text'
    return (f'<div class="example"><div>{escape(lang)}<button type="button">Copy</button></div>'
            f'<pre tabindex="0"><code class="language-{escape(lang)}">{highlight(text, lang)}</code></pre></div>')


def cells(line: str) -> list[str]:
    # A pipe inside a code span or escaped in prose is part of the cell.
    line = line.strip().strip('|')
    starts = [0]
    for match in re.finditer(r'`[^`]*`|\\\||\|', line):
        if match[0] == '|':
            starts.append(match.end())
    return [line[a:b - 1].strip().replace(r'\|', '|') for a, b in zip(starts, starts[1:] + [len(line) + 1])]


class Document:
    def __init__(self, root: Path, origin: str, name: str, published: dict[str, str]):
        self.root, self.origin, self.name, self.published = root, origin, name, published
        self.headings = []
        self.ids = set()

    def link(self, url: str, image: bool) -> str:
        parts = urlsplit(url)
        if parts.scheme or parts.netloc:
            if parts.scheme not in ('https', 'http', 'mailto'):
                raise ValueError(f'Unsupported link in {self.origin}: {url}')
            return url
        if not parts.path:
            return url
        repo_path = posixpath.normpath(posixpath.join(posixpath.dirname(self.origin), parts.path))
        target = self.published.get(repo_path)
        if target:
            path = posixpath.relpath(target[:-3] + '.html', posixpath.dirname(self.name))
        elif repo_path.startswith('docs/media/'):
            path = posixpath.relpath(repo_path[5:], 'docs/' + posixpath.dirname(self.name))
        else:
            source = self.root / repo_path
            if repo_path.startswith(('../', '/')) or not source.exists():
                raise ValueError(f'Missing link in {self.origin}: {url}')
            kind = 'tree' if source.is_dir() else 'raw' if image else 'blob'
            path = f'{GITHUB}/{kind}/main/{repo_path}'
        return parts._replace(path=path).geturl()

    def inline(self, text: str) -> str:
        result, last = [], 0
        for m in INLINE.finditer(text):
            result.append(escape(text[last:m.start()]))
            last = m.end()
            if m['code']:
                result.append(f'<code>{escape(m["literal"])}</code>')
            elif m['strong']:
                result.append(f'<strong>{self.inline(m["strong"])}</strong>')
            elif m['em']:
                result.append(f'<em>{self.inline(m["em"])}</em>')
            else:
                url = escape(self.link(m['url'] or m['auto'], bool(m['image'])))
                if m['image']:
                    result.append(f'<img src="{url}" alt="{escape(m["label"])}">')
                else:
                    result.append(f'<a href="{url}">{self.inline(m["label"] or m["auto"])}</a>')
        return ''.join(result) + escape(text[last:])

    def heading(self, level: int, text: str) -> str:
        label = self.inline(text)
        plain = unescape(re.sub('<[^>]+>', '', label))
        base = re.sub(r'[^\w -]', '', plain.lower()).replace(' ', '-') or 'section'
        slug, n = base, 0
        while slug in self.ids:
            n += 1
            slug = f'{base}-{n}'
        self.ids.add(slug)
        self.headings.append((level, slug, plain))
        return f'<h{level} id="{slug}">{label}</h{level}>'

    def blocks(self, lines: list[str]) -> str:
        result, paragraph = [], []

        def flush():
            if paragraph:
                result.append('<p>' + self.inline(' '.join(paragraph)) + '</p>')
                paragraph.clear()

        i = 0
        while i < len(lines):
            line = lines[i].strip()
            i += 1
            if not line:
                flush()
            elif fence := FENCE.match(line):
                flush()
                start = i
                while i < len(lines) and lines[i].strip() != fence[1]:
                    i += 1
                if i == len(lines):
                    raise ValueError(f'Unclosed code fence in {self.name}')
                result.append(code_block(fence[2], '\n'.join(lines[start:i])))
                i += 1
            elif heading := HEADING.match(line):
                flush()
                result.append(self.heading(len(heading[1]), heading[2]))
            elif anchor := ANCHOR.fullmatch(line):
                flush()
                self.ids.add(anchor[1])
                result.append(line)
            elif line in ('---', '***', '<details>', '</details>'):
                flush()
                result.append(line if line.startswith('<') else '<hr>')
            elif summary := re.fullmatch('<summary>(.*)</summary>', line):
                flush()
                result.append('<summary>' + self.inline(summary[1]) + '</summary>')
            elif line.startswith('<!--') and line.endswith('-->'):
                flush()
            elif line.startswith('>'):
                flush()
                quote = [line[1:].lstrip()]
                while i < len(lines) and lines[i].lstrip().startswith('>'):
                    quote.append(lines[i].lstrip()[1:].lstrip())
                    i += 1
                alert = re.fullmatch(r'\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]', quote[0])
                if alert:
                    quote[0] = '**' + alert[1].title() + '**'
                    quote.insert(1, '')
                kind = alert[1].lower() if alert else 'quote'
                result.append(f'<blockquote class="{kind}">{self.blocks(quote)}</blockquote>')
            elif '|' in line and i < len(lines) and DIVIDER.fullmatch(lines[i]):
                flush()
                i += 1
                header = ''.join(f'<th>{self.inline(c)}</th>' for c in cells(line))
                result.append(f'<div class="table-wrap" tabindex="0"><table><thead><tr>{header}</tr></thead><tbody>')
                while i < len(lines) and '|' in lines[i]:
                    row = ''.join(f'<td>{self.inline(c)}</td>' for c in cells(lines[i]))
                    result.append(f'<tr>{row}</tr>')
                    i += 1
                result.append('</tbody></table></div>')
            elif first := ITEM.match(lines[i - 1]):
                flush()
                tag = 'ol' if first[2].endswith('.') else 'ul'
                start = f' start="{int(first[2][:-1])}"' if tag == 'ol' else ''
                result.append(f'<{tag}{start}>')
                i -= 1
                while i < len(lines) and (item := ITEM.match(lines[i])) and item[1] == first[1] and (
                        item[2].endswith('.') == (tag == 'ol')):
                    body = [item[3]]
                    i += 1
                    while i < len(lines) and (not lines[i].strip() or lines[i].startswith(item[1] + ' ')):
                        body.append(lines[i][item.start(3):] if lines[i].startswith(' ' * item.start(3)) else lines[i].lstrip())
                        i += 1
                    result.append('<li>' + self.blocks(body) + '</li>')
                result.append(f'</{tag}>')
            else:
                paragraph.append(line)
        flush()
        return '\n'.join(result)


class SearchText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []

    def handle_endtag(self, tag):
        if tag in ('p', 'li', 'td', 'th', 'pre', 'summary', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6'):
            self.parts.append(' ')

    def handle_data(self, text):
        self.parts.append(text)


def search_entry(name, title, section, headings, body):
    text = SearchText()
    text.feed(body)
    excerpt = ' '.join(''.join(text.parts).split())
    if len(excerpt) > 520:
        excerpt = excerpt[:520].rsplit(' ', 1)[0] + '…'
    return dict(title=title, section=section, path=name,
                headings=[['#' + slug, label] for _, slug, label in headings], excerpt=excerpt)


def primary_nav(root, current):
    links = []
    for label, path in PRIMARY_LINKS:
        active = ' aria-current="page"' if label == current else ''
        href = path if path.startswith('https://') else root + path
        links.append(f'<a{active} href="{href}">{label}</a>')
    return '<nav class="nav-links" aria-label="Primary">' + ''.join(links) + '</nav>'


def doc_section(name, sections):
    for section, entries in sections:
        for _, path in entries:
            if path == name or (path.endswith('/README.md') and name.startswith(path.rsplit('/', 1)[0] + '/')):
                return section
    return 'Documentation'


def layout(name, title, body, headings, sections, origin=None):
    prefix = '../' * name.count('/')
    root = prefix + '../'
    group = doc_section(name, sections)
    nav = []
    for section, entries in sections:
        nav.append(f'<h2>{escape(section)}</h2>')
        for label, path in entries:
            active = path == name or (path in ('adr/README.md', 'plans/README.md') and name.startswith(path.split('/')[0] + '/'))
            current = ' aria-current="page"' if path == name else ' aria-current="location"' if active else ''
            nav.append(f'<a{current} href="{prefix}{path[:-3]}.html">{escape(label)}</a>')
    toc = ''.join(f'<a class="level-{level}" href="#{key}">{escape(label)}</a>'
                  for level, key, label in headings if level in (2, 3))
    tools = (f'<a href="{posixpath.basename(name)}">View raw .md</a>'
             f'<a href="{GITHUB}/edit/main/{origin}">Edit on GitHub ↗</a>' if origin else
             f'<a href="{root}llms.txt">llms.txt</a><a href="{root}llms-full.txt">llms-full.txt</a>')
    return f'''<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{escape(title)} · Fret Docs</title>
  <link rel="icon" href="{root}assets/favicon.svg">
  <script>(function(){{var t=null;try{{t=localStorage.getItem('fret-site-theme');}}catch(e){{}}if(t!=='dark'&&t!=='light'){{t=window.matchMedia&&window.matchMedia('(prefers-color-scheme:dark)').matches?'dark':'light';}}document.documentElement.dataset.theme=t;}})();</script>
  <link rel="stylesheet" href="{root}assets/style.css">
  <link rel="stylesheet" href="{root}assets/docs.css">
  <script src="{root}assets/theme.js" defer></script>
  <script type="module" src="{root}assets/docs.js"></script>
</head>
<body class="docs">
  <a class="skip-link" href="#main">Skip to content</a>
  <header class="site-header"><div class="nav-bar wrap">
    <a class="brand" href="{root}"><img src="{root}assets/fret-icon.svg" width="24" height="24" alt=""><span>Fret</span></a>
    {primary_nav(root, 'Docs')}
    <div class="nav-actions">
      <button class="search-trigger" type="button" aria-haspopup="dialog" aria-controls="docs-search"
        aria-keyshortcuts="Control+k Meta+k /" hidden>Search docs… <kbd aria-hidden="true">Ctrl K</kbd></button>
      <button class="theme-toggle" type="button" aria-label="Toggle color theme" title="Toggle color theme">
        <svg class="icon-moon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12.79A9 9 0 1 1 11.21 3a7 7 0 0 0 9.79 9.79Z"></path></svg>
        <svg class="icon-sun" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="4"></circle><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"></path></svg>
      </button>
    </div>
  </div></header>
  <div class="docs-layout wrap">
    <details class="sidebar" open><summary>Browse docs</summary>
      <nav aria-label="Documentation">{''.join(nav)}</nav>
    </details>
    <main id="main"><div class="doc-meta"><span>{escape(group)}</span>{tools}</div>{body}</main>
    <details class="outline" open><summary>On This Page</summary><nav aria-label="On This Page">{toc}</nav></details>
  </div>
  <dialog class="docs-search" id="docs-search" aria-labelledby="search-title" data-index="{prefix}search-index.json">
    <div class="search-bar">
      <label for="search-input" id="search-title" class="visually-hidden">Search documentation</label>
      <input id="search-input" type="search" role="combobox" aria-autocomplete="list" aria-expanded="false"
        aria-controls="search-results" placeholder="Search docs…" autocomplete="off" autofocus>
      <button class="search-close" type="button" aria-label="Close search">Esc</button>
    </div>
    <p class="search-status" role="status"></p>
    <ul class="search-results" id="search-results" role="listbox" aria-label="Results"></ul>
  </dialog>
</body>
</html>
'''


def render_page(root, docs, origin, name, published, sections):
    doc = Document(root, origin, name, published)
    lines = (docs / name).read_text(encoding='utf-8').splitlines()
    if not lines[0].startswith('# '):
        lines.insert(0, '# ' + (Path(name).parent.name if name.endswith('/prompt.md') else Path(name).stem))
    body = doc.blocks(lines)
    title = doc.headings[0][2]
    path = name[:-3] + '.html'
    page = layout(name, title, body, doc.headings, sections, origin)
    (docs / path).write_text(page, encoding='utf-8')
    return search_entry(path, title, doc_section(name, sections), doc.headings, body)


def render_index(docs, sections):
    body = ['''<h1 id="fret-for-rust-developers">Fret documentation, <em>for engines and tools.</em></h1>
<p>Build a game HUD, a studio workbench, or a desktop tool with Fret’s hostless retained UI engine.
Write your first component in the browser or embed the renderer directly in your own frame loop.</p>
<div class="quick"><a class="btn btn-primary" href="why-fret.html">Start with Fret →</a>
<a class="btn" href="../demos/playground/">Open playground ↗</a></div><div class="pillars">''']
    headings = [(1, 'fret-for-rust-developers', 'Fret documentation, for engines and tools.')]
    for title, entries in sections:
        key = re.sub('[^a-z]+', '-', title.lower())
        headings.append((2, key, title))
        body.append(f'<section><h2 id="{key}">{escape(title)}</h2>')
        body.extend(f'<a href="{path[:-3]}.html">{escape(label)}</a>' for label, path in entries)
        body.append('</section>')
    body.append('</div>')
    body = ''.join(body)
    page = layout('index.html', 'Documentation', body, headings, sections)
    (docs / 'index.html').write_text(page, encoding='utf-8')
    return search_entry('index.html', 'Fret documentation, for engines and tools.', 'Documentation', headings, body)
