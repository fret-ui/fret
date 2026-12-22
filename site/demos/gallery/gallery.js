import {PlayerView, bindPreferences, params, routeMode, showError} from '../../assets/player.js';
import {bindViewport, companions, sidebar, playable, previewParams, storyFile, storyManifest} from '../../assets/stories.js';

const byId = (id) => document.getElementById(id);
const status = byId('player-status');
const tabs = [...document.querySelectorAll('[role=tab]')];
const code = byId('source-code');
const copy = byId('copy-source');
const github = 'https://github.com/fret-ui/fret/blob/main/site/demos/gallery/';
const files = new Map();
let activeTab = 0;
let copyTimer;

function selectTab(index) {
  activeTab = index;
  tabs.forEach((tab, i) => {
    tab.tabIndex = i === index ? 0 : -1;
    tab.setAttribute('aria-selected', String(i === index));
  });
  const {path, html} = files.get(tabs[index].id);
  code.setAttribute('aria-labelledby', tabs[index].id);
  byId('story-source').href = github + path;
  copy.textContent = 'Copy';
  code.innerHTML = html;
  code.scrollTo(0, 0);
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
      await navigator.clipboard.writeText(code.textContent);
      copy.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(code);
      copy.textContent = 'Selected · copy manually';
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => { copy.textContent = 'Copy'; }, 1800);
  });
}

async function main() {
  if (!routeMode('gallery')) return;
  let view;
  let activeStory;
  let generation = 0;
  const width = byId('story-width');
  const updateEditLink = () => {
    if (!activeStory) return;
    const edit = new URL('../playground/', location.href);
    edit.searchParams.set('story', activeStory.id);
    previewParams(edit, syncTheme.state(), width.value);
    byId('story-edit').href = '../playground/' + edit.search;
  };
  const syncTheme = bindPreferences((theme, rtl) => {
    view?.player.preferences(theme, rtl);
    updateEditLink();
  });
  const {stories, messages, highlighted} = await storyManifest();
  bindViewport(width);
  width.addEventListener('change', updateEditLink);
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
    files.set('tab-story', {path: story.source, text, html: highlighted[story.source]});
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
  companions.forEach((path, i) => files.set(tabs[i + 1].id, {path, html: highlighted[path]}));
  sidebar(stories, choose, status);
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
    byId('backend-name').textContent = 'Static';
    byId('fps').hidden = true;
    status.textContent = 'Static story preview';
    byId('player-placeholder').querySelector('p').hidden = true;
  }
}

main().catch((error) => {
  showError(status, error);
  byId('gallery-fallback').hidden = false;
  byId('player-placeholder').querySelector('p').textContent = 'The player could not start.';
});
