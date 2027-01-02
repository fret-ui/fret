import {
  PlayerView,
  bindCommandPalette,
  bindCustomizerPopover,
  bindPreferences,
  formatFrameTime,
  params,
  routeMode,
  showError,
} from '../../assets/player.js';
import {bindViewport, companions, sidebar, playable, previewParams, storyFile, storyManifest} from '../../assets/stories.js';

const byId = (id) => document.getElementById(id);
const status = byId('player-status');
const tabs = [...document.querySelectorAll('#source-tabs [role=tab]')];
const viewTabs = [
  {button: byId('view-tab-preview'), panel: byId('panel-preview'), key: 'preview'},
  {button: byId('view-tab-code'), panel: byId('panel-code'), key: 'code'},
  {button: byId('view-tab-perf'), panel: byId('panel-perf'), key: 'perf'},
];
const code = byId('source-code');
const copy = byId('copy-source');
const github = 'https://github.com/fret-ui/fret/blob/main/site/demos/gallery/';
const files = new Map();
const number = new Intl.NumberFormat('en', {maximumFractionDigits: 1});
let activeTab = 0;
let activeInspectorView = 'preview';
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

function selectInspectorView(key, focusTab = false) {
  activeInspectorView = key;
  viewTabs.forEach((tab) => {
    const active = tab.key === key;
    if (tab.button) {
      tab.button.setAttribute('aria-selected', String(active));
      tab.button.tabIndex = active ? 0 : -1;
      if (active && focusTab) tab.button.focus();
    }
    if (tab.panel) {
      tab.panel.hidden = !active;
      tab.panel.setAttribute('aria-hidden', String(!active));
      tab.panel.classList.toggle('is-active', active);
    }
  });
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
  viewTabs.forEach((tab, index) => {
    tab.button?.addEventListener('click', () => selectInspectorView(tab.key));
    tab.button?.addEventListener('keydown', (event) => {
      const next = {
        ArrowLeft: (index - 1 + viewTabs.length) % viewTabs.length,
        ArrowRight: (index + 1) % viewTabs.length,
        Home: 0,
        End: viewTabs.length - 1,
      }[event.key];
      if (next == null) return;
      event.preventDefault();
      selectInspectorView(viewTabs[next].key, true);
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

function buildBentoOverview(stories, onPick) {
  const grid = byId('bento-grid');
  if (!grid) return;
  byId('kpi-stories').textContent = String(stories.length);
  grid.replaceChildren(...stories.map((story, index) => {
    const card = document.createElement('article');
    card.className = index < 2 ? 'bento-card bento-featured' : 'bento-card';
    const media = document.createElement('div');
    media.className = 'bento-thumb';
    const img = document.createElement('img');
    img.src = `./previews/${story.id}.png`;
    img.alt = story.title;
    img.loading = 'lazy';
    media.append(img);

    const body = document.createElement('div');
    body.className = 'bento-body';
    const meta = document.createElement('div');
    meta.className = 'bento-meta';
    const cat = document.createElement('span');
    cat.className = 'bento-badge';
    cat.textContent = story.category;
    const slug = document.createElement('code');
    slug.textContent = `${story.id}.fret`;
    meta.append(cat, slug);

    const heading = document.createElement('h3');
    heading.textContent = story.title;
    const hint = document.createElement('p');
    hint.textContent = story.hint;

    const actions = document.createElement('div');
    actions.className = 'bento-actions';
    const open = document.createElement('button');
    open.type = 'button';
    open.className = 'btn btn-sm btn-primary';
    open.textContent = 'Inspect live';
    open.addEventListener('click', () => onPick(story));
    const play = document.createElement('a');
    play.className = 'btn btn-sm';
    play.href = `../playground/?story=${encodeURIComponent(story.id)}`;
    play.textContent = 'Playground ↗';
    actions.append(open, play);

    body.append(meta, heading, hint, actions);
    card.append(media, body);
    return card;
  }));
}

async function main() {
  if (!routeMode('gallery')) return;
  bindCustomizerPopover();
  let view;
  let playerPromise = null;
  let activeStory = null;
  let lastStory = null;
  let generation = 0;
  let inOverview = !params.has('story');
  const width = byId('story-width');
  const overviewSection = byId('gallery-overview');
  const inspectorSection = byId('gallery-inspector');
  const modeOverviewBtn = byId('mode-overview');
  const modeStoryBtn = byId('mode-story');
  const navBentoBtn = byId('nav-bento');

  const syncSidebarPressed = () => {
    for (const button of document.querySelectorAll('[data-story]')) {
      button.setAttribute('aria-pressed', String(!inOverview && activeStory != null && button.dataset.story === activeStory.id));
    }
  };

  const setOverviewMode = (showOverview) => {
    inOverview = showOverview;
    overviewSection.hidden = !showOverview;
    inspectorSection.hidden = showOverview;
    modeOverviewBtn.setAttribute('aria-pressed', String(showOverview));
    modeStoryBtn.setAttribute('aria-pressed', String(!showOverview));
    navBentoBtn.setAttribute('aria-pressed', String(showOverview));
    if (showOverview) {
      activeStory = null;
      const url = new URL(location.href);
      if (url.searchParams.has('story')) {
        url.searchParams.delete('story');
        history.replaceState(null, '', url);
      }
      syncSidebarPressed();
    } else {
      view?.measure();
      selectInspectorView(activeInspectorView);
      syncSidebarPressed();
    }
  };

  const updateEditLink = () => {
    const target = activeStory ?? lastStory;
    if (!target) return;
    const edit = new URL('../playground/', location.href);
    edit.searchParams.set('story', target.id);
    previewParams(edit, syncTheme.state(), width.value);
    byId('story-edit').href = '../playground/' + edit.search;
  };
  const syncUrlPreferences = (state) => {
    const url = new URL(location.href);
    previewParams(url, state, width.value);
    if (activeStory && !inOverview) url.searchParams.set('story', activeStory.id);
    else url.searchParams.delete('story');
    history.replaceState(null, '', url);
  };
  const syncTheme = bindPreferences((theme, rtl, scale, density, userInitiated) => {
    document.documentElement.dataset.previewTheme = theme;
    document.documentElement.dataset.density = density;
    view?.player.preferences(theme, rtl);
    try {
      view?.player.set_text_scale?.(scale);
    } catch (error) {
      showError(status, error);
    }
    try {
      view?.player.set_density?.(density);
    } catch (error) {
      showError(status, error);
    }
    const themeLabel = theme === 'hc' ? 'High Contrast' : theme === 'pine' ? 'Pine' : theme === 'light' ? 'Light' : 'Dark';
    const densityLabel = density === 'compact' ? 'Compact' : density === 'comfortable' ? 'Comfy' : 'Regular';
    const envKpi = byId('kpi-env');
    if (envKpi) envKpi.textContent = `${themeLabel} · ${densityLabel} · ${scale}× · ${rtl ? 'RTL' : 'LTR'}`;
    if (userInitiated) syncUrlPreferences({theme, rtl, scale, density});
    updateEditLink();
  });
  const {stories, messages, highlighted} = await storyManifest();
  bindViewport(width);
  width.addEventListener('change', () => {
    syncUrlPreferences(syncTheme.state());
    updateEditLink();
  });
  byId('story-reset').addEventListener('click', () => {
    try { mount(); } catch (error) { showError(status, error); }
  });
  const mount = () => {
    const story = files.get('tab-story');
    if (!view || !story) return;
    const result = view.loadFresh ? view.loadFresh(playable(story.text, messages)) : view.loadSource(playable(story.text, messages));
    if (result.diagnostics.length) throw new Error(result.diagnostics[0].message);
    syncTheme(false);
  };
  const ensurePlayer = () => {
    if (playerPromise) return playerPromise;
    playerPromise = PlayerView.load('gallery', (sample) => {
      const {
        cpu,
        bytes,
        repainted,
        wakeParked,
        drawCommands,
        glyphCount,
        liveNodes,
        drawCalls,
        psoSwitches,
      } = sample;
      const frameText = formatFrameTime(sample);
      byId('fps').textContent = frameText;
      byId('perf-fps').textContent = frameText;
      byId('perf-cpu').textContent = `${number.format(cpu)} µs`;
      if (!repainted) {
        byId('perf-alloc').textContent = `${number.format(bytes)} B`;
        byId('kpi-alloc').textContent = `${number.format(bytes)} B`;
      }
      byId('perf-draws').textContent = drawCalls == null ? '—' : number.format(drawCalls);
      byId('perf-cmds').textContent = drawCommands == null ? '—' : number.format(drawCommands);
      byId('perf-glyphs').textContent = glyphCount == null ? '—' : number.format(glyphCount);
      byId('perf-nodes').textContent = liveNodes == null ? '—' : number.format(liveNodes);
      byId('perf-psos').textContent = psoSwitches == null ? '—' : number.format(psoSwitches);
      const wakeText = wakeParked ? 'WakeDemand::Parked' : 'Active';
      byId('perf-wake-badge').textContent = wakeText;
      byId('perf-wake-badge').dataset.parked = String(Boolean(wakeParked));
      byId('gallery-wake').textContent = wakeParked ? 'Parked' : 'Active';
      byId('gallery-wake').dataset.parked = String(Boolean(wakeParked));
      byId('kpi-wake').textContent = wakeParked ? 'Parked' : 'Active';
    }).then((loaded) => {
      view = loaded;
      if (view) {
        if (activeStory && !inOverview) mount();
      } else {
        byId('gallery-fallback').hidden = false;
        byId('backend-name').textContent = 'Static';
        byId('fps').hidden = true;
        status.textContent = 'Static story preview';
        byId('player-placeholder').querySelector('p').hidden = true;
      }
      return view;
    }).catch((error) => {
      playerPromise = null;
      throw error;
    });
    return playerPromise;
  };
  const choose = async (story, openInspector = true) => {
    const current = ++generation;
    const playerLoad = ensurePlayer();
    let text;
    try {
      text = await storyFile(story.source);
    } catch (error) {
      if (current !== generation) return;
      throw error;
    }
    if (current !== generation) return;
    activeStory = story;
    lastStory = story;
    files.set('tab-story', {path: story.source, text, html: highlighted[story.source]});
    selectTab(0);
    byId('story-title').textContent = story.title;
    byId('gallery-fallback').src = './previews/' + story.id + '.png';
    byId('gallery-fallback').alt = story.title;
    byId('story-hint').textContent = story.hint;
    updateEditLink();
    if (openInspector) {
      const url = new URL(location.href);
      previewParams(url, syncTheme.state(), width.value);
      url.searchParams.set('story', story.id);
      history.replaceState(null, '', url);
      setOverviewMode(false);
    } else {
      syncSidebarPressed();
    }
    await playerLoad;
    if (current !== generation) return;
    if (view) mount();
  };
  const openInspector = () => {
    if (activeStory) {
      setOverviewMode(false);
      return;
    }
    choose(lastStory ?? stories[0], true).catch((error) => showError(status, error));
  };
  companions.forEach((path, i) => files.set(tabs[i + 1].id, {path, html: highlighted[path]}));
  sidebar(stories, (story) => choose(story, true), status);
  buildBentoOverview(stories, (story) => {
    choose(story, true).catch((error) => showError(status, error));
  });
  bindCommandPalette(
    () => [
      {id: '__overview__', title: 'Bento Overview', category: 'View', hint: 'All stories grid'},
      ...stories,
    ],
    (item) => {
      if (item.id === '__overview__') {
        setOverviewMode(true);
        return;
      }
      choose(item, true).catch((error) => showError(status, error));
    },
  );
  modeOverviewBtn.addEventListener('click', () => setOverviewMode(true));
  modeStoryBtn.addEventListener('click', openInspector);
  navBentoBtn.addEventListener('click', () => setOverviewMode(true));
  byId('overview-open-active').addEventListener('click', openInspector);
  bindViewer();
  setOverviewMode(inOverview);

  if (!inOverview) {
    const requested = stories.find((story) => story.id === params.get('story')) ?? stories[0];
    await choose(requested, true).catch((error) => showError(status, error));
  }
}

main().catch((error) => {
  showError(status, error);
  byId('gallery-fallback').hidden = false;
  byId('player-placeholder').querySelector('p').textContent = 'The player could not start.';
});
