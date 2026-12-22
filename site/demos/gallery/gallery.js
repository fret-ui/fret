import {PlayerView, bindPreferences, params, routeMode, showError} from '../../assets/player.js';
import {playable, storyFile, storyManifest} from '../../assets/stories.js';

const byId = (id) => document.getElementById(id);
const status = byId('player-status');
const tabs = [...document.querySelectorAll('[role=tab]')];
const code = byId('source-code');
const copy = byId('copy-source');
const github = 'https://github.com/fret-ui/fret/blob/main/site/demos/gallery/';
const files = new Map();
let activeTab = 0;
let copyTimer;

function highlight(source) {
  const token = /\/\/.*|"(?:\\.|[^"\\])*"|#[\da-fA-F]{3,8}\b|\b\d+(?:\.\d+)?(?:rem|dp|px|ms|fr|x|%)?|@[\w_]+|\$[.\w]+|\b(?:export|component|skin|tokens|theme|for|when|as|part|wraps|state|event|on|set|let|mut|use|fn|pub|impl|if|else|true|false|return|const|struct|enum)\b/g;
  const lines = source.trimEnd().split('\n').map((line) => {
    const row = document.createElement('span');
    row.className = 'source-line';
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
  code.scrollTop = code.scrollLeft = 0;
}

function selectTab(index) {
  activeTab = index;
  tabs.forEach((tab, i) => {
    tab.tabIndex = i === index ? 0 : -1;
    tab.setAttribute('aria-selected', String(i === index));
  });
  const {path, text} = files.get(tabs[index].id);
  code.setAttribute('aria-labelledby', tabs[index].id);
  byId('story-source').href = github + path;
  copy.textContent = 'Copy';
  highlight(text);
}

function bindViewer() {
  tabs.forEach((tab, index) => {
    tab.addEventListener('click', () => selectTab(index));
    tab.addEventListener('keydown', (event) => {
      const next = {ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: tabs.length - 1}[event.key];
      if (next == null) return;
      event.preventDefault();
      selectTab((next + tabs.length) % tabs.length);
      tabs[activeTab].focus();
    });
  });
  copy.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(files.get(tabs[activeTab].id).text);
      copy.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(code);
      copy.textContent = 'Selected · copy manually';
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => { copy.textContent = 'Copy'; }, 1800);
  });
}

function sidebar(stories, choose) {
  const search = byId('story-search');
  const groups = byId('story-groups');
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
    button.addEventListener('click', () => choose(story).catch((error) => showError(status, error)));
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
    byId('no-matches').hidden = !!groups.querySelector('button:not([hidden])');
  });
}

async function main() {
  if (!routeMode('gallery')) return;
  let view;
  let activeStory;
  let generation = 0;
  const updateEditLink = () => {
    if (!activeStory) return;
    const {theme, rtl} = syncTheme.state();
    const edit = new URL('../playground/', location.href);
    edit.searchParams.set('story', activeStory.id);
    if (theme !== 'dark') edit.searchParams.set('theme', theme);
    if (rtl) edit.searchParams.set('dir', 'rtl');
    byId('story-edit').href = '../playground/' + edit.search;
  };
  const syncTheme = bindPreferences((theme, rtl) => {
    view?.player.preferences(theme, rtl);
    updateEditLink();
  });
  const {stories, messages} = await storyManifest();
  const width = byId('story-width');
  width.addEventListener('change', () => { byId('surface').style.maxWidth = width.value; });
  byId('story-reset').addEventListener('click', () => location.reload());
  const mount = () => {
    const story = files.get('tab-story');
    if (!view || !story) return;
    const result = view.loadSource(playable(story.text, messages), false);
    if (result.diagnostics.length) throw new Error(result.diagnostics[0].message);
    syncTheme();
  };
  const choose = async (story) => {
    const current = ++generation;
    let text;
    try {
      text = await storyFile(story.source);
    } catch (error) {
      if (current !== generation) return;
      throw error;
    }
    if (current !== generation) return;
    activeStory = story;
    files.set('tab-story', {path: story.source, text});
    selectTab(0);
    byId('story-title').textContent = story.title;
    byId('gallery-fallback').src = './previews/' + story.id + '.png';
    byId('gallery-fallback').alt = story.title;
    byId('story-hint').textContent = story.hint;
    updateEditLink();
    const url = new URL(location.href);
    url.searchParams.set('story', story.id);
    history.replaceState(null, '', url);
    for (const button of document.querySelectorAll('[data-story]')) {
      button.setAttribute('aria-pressed', String(button.dataset.story === story.id));
    }
    mount();
  };
  await Promise.all(['host.rs', 'story.toml', 'stories/locales/en.ftl'].map(async (path, i) => {
    files.set(tabs[i + 1].id, {path, text: await storyFile(path)});
  }));
  sidebar(stories, choose);
  bindViewer();
  const initialStory = choose(stories.find((story) => story.id === params.get('story')) ?? stories[0])
    .catch((error) => showError(status, error));
  view = await PlayerView.load('gallery', ({fps}) => {
    if (fps) byId('fps').textContent = fps + ' FPS';
  });
  await initialStory;
  if (view) mount();
  else {
    byId('gallery-fallback').hidden = false;
    status.textContent = 'Static story preview';
    byId('player-placeholder').querySelector('p').textContent = 'Live interaction requires a WASM build. Source and editing are available below.';
  }
}

main().catch((error) => {
  showError(status, error);
  byId('gallery-fallback').hidden = false;
  byId('player-placeholder').querySelector('p').textContent = 'The player could not start.';
});
