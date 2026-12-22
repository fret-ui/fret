import {params, readAsset, showError} from './player.js';

const gallery = new URL('../demos/gallery/', import.meta.url);
export const storyManifest = () => readAsset(new URL('manifest.json', gallery), 'json');
export const storyFile = (path) => readAsset(new URL(path, gallery));

// The player compiles one module without a package filesystem. Expand only
// this story's literal Fluent calls. Padding keeps diagnostic byte offsets stable.
export function playable(source, messages) {
  return source.replace(/\/\/[^\n]*|"(?:\\.|[^"\\])*"|\bt\("(trip-[a-z-]+)"\)/g, (token, id) => {
    if (!id || !Object.hasOwn(messages, id)) return token;
    return JSON.stringify(messages[id]).padEnd(token.length);
  });
}

export function highlight(code, source, numbered = true) {
  const token = /\/\/.*|"(?:\\.|[^"\\])*"|#[\da-fA-F]{3,8}\b|\b\d+(?:\.\d+)?(?:rem|dp|px|ms|fr|x|%)?|@[\w_]+|\$[.\w]+|\b(?:export|component|skin|tokens|theme|for|when|as|part|wraps|state|event|on|set|let|mut|use|fn|pub|impl|if|else|true|false|return|const|struct|enum)\b/g;
  const lines = source.split('\n').map((line) => {
    const row = document.createElement('span');
    if (numbered) row.className = 'source-line';
    let offset = 0;
    for (const match of line.matchAll(token)) {
      const value = match[0];
      const span = document.createElement('span');
      span.className = value.startsWith('//') ? 'token-comment' : /^["#\d]/.test(value) ? 'code-lit' : 'code-keyword';
      span.textContent = value;
      row.append(line.slice(offset, match.index), span);
      offset = match.index + value.length;
    }
    row.append(line.slice(offset), '\n');
    return row;
  });
  code.replaceChildren(...lines);
  if (numbered) code.scrollTop = code.scrollLeft = 0;
}

export function sidebar(stories, choose, status) {
  const search = document.querySelector('#story-search');
  const groups = document.querySelector('#story-groups');
  const explorer = document.querySelector('#explorer');
  const toggle = document.querySelector('#explorer-toggle');
  const compact = matchMedia('(max-width: 860px)');
  const expand = (open) => {
    explorer.hidden = !open;
    toggle.setAttribute('aria-expanded', open);
  };
  toggle.addEventListener('click', () => expand(explorer.hidden));
  compact.addEventListener('change', () => expand(!compact.matches));
  expand(!compact.matches);
  const categories = new Map();
  for (const story of stories) {
    if (!categories.has(story.category)) {
      const group = document.createElement('div');
      const heading = document.createElement('h2');
      heading.textContent = story.category;
      group.append(heading);
      groups.append(group);
      categories.set(story.category, group);
    }
    const button = document.createElement('button');
    button.className = 'story-button';
    button.textContent = story.title;
    button.dataset.story = story.id;
    button.addEventListener('click', async () => {
      if (compact.matches) expand(false);
      try { await choose(story); } catch (error) { showError(status, error); }
    });
    categories.get(story.category).append(button);
  }
  search.addEventListener('input', () => {
    const query = search.value.trim().toLowerCase();
    for (const group of categories.values()) {
      for (const button of group.querySelectorAll('button')) {
        const terms = [group.firstChild.textContent, button.textContent, button.dataset.story];
        button.hidden = !terms.join(' ').toLowerCase().includes(query);
      }
      group.hidden = !group.querySelector('button:not([hidden])');
    }
    document.querySelector('#no-matches').hidden = !!groups.querySelector('button:not([hidden])');
  });
}

export const companions = ['host.rs', 'story.toml', 'stories/locales/en.ftl'];

export function previewParams(url, {theme, rtl}, width) {
  for (const key of ['theme', 'dir', 'width']) url.searchParams.delete(key);
  if (theme !== 'dark') url.searchParams.set('theme', theme);
  if (rtl) url.searchParams.set('dir', 'rtl');
  if (Number(width)) url.searchParams.set('width', width);
}

export function bindViewport(select) {
  if (['390', '768'].includes(params.get('width'))) select.value = params.get('width');
  const surface = document.querySelector('#surface');
  const area = surface.parentElement;
  const size = document.querySelector('#dimensions');
  let transition;
  const resize = () => {
    const inset = area.clientWidth < 500 ? 24 : 48;
    const available = Math.max(1, area.clientWidth - inset);
    const width = Number(select.value) || available;
    const scale = Math.min(1, available / width);
    const height = Math.round(Math.max(1, area.clientHeight - inset) / scale);
    surface.style.setProperty('--left', Math.round((area.clientWidth - width * scale) / 2) + 'px');
    surface.style.setProperty('--top', inset / 2 + 'px');
    surface.style.width = width + 'px';
    surface.style.height = height + 'px';
    surface.style.setProperty('--scale', scale);
    size.textContent = `${width} × ${height}`;
  };
  select.addEventListener('change', () => {
    surface.classList.add('switching');
    clearTimeout(transition);
    transition = setTimeout(() => surface.classList.remove('switching'), 220);
    resize();
  });
  new ResizeObserver(resize).observe(area);
  resize();
}
