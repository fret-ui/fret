import {
  PlayerView,
  bindPreferences,
  formatFrameTime,
  params,
  readAsset,
  showError,
} from '../assets/player.js';
import {CATALOG, KIT_META} from './catalog.js';

const byId = (id) => document.getElementById(id);
const GITHUB_BASE = 'https://github.com/fret-ui/fret/blob/main/';
const numberFmt = new Intl.NumberFormat('en', {maximumFractionDigits: 1});
const encoder = new TextEncoder();

// ---------------------------------------------------------------------------
// Lightweight client-side syntax highlighter fallback (uses style.css --tok-*)
// ---------------------------------------------------------------------------

const FRET_KEYWORDS = new Set([
  'import', 'export', 'from', 'as', 'component', 'wraps', 'tokens', 'theme', 'for',
  'skin', 'state', 'computed', 'const', 'let', 'fn', 'struct', 'enum', 'event',
  'action', 'extern', 'readonly', 'inout', 'out', 'slot', 'fill', 'part', 'override',
  'on', 'emit', 'set', 'when', 'else', 'if', 'match', 'in', 'using', 'key',
  'keyframes', 'context',
]);
const FRET_TAGS = new Set([
  'col', 'row', 'stack', 'frame', 'flow', 'grid', 'text', 'text_input', 'image',
  'scroll_view', 'canvas', 'spacer', 'portal', 'nine_slice', 'rich_text', 'icon',
  'button',
]);
const FRET_TYPES = new Set([
  'String', 'Bool', 'Int', 'Number', 'Color', 'Length', 'Duration', 'Ratio',
  'Angle', 'Size', 'RowKey', 'List', 'Props', 'Skin', 'AssetRef', 'Image',
  'Icon', 'Cue', 'RichText', 'u64', 'f32', 'i64',
]);
const RUST_KEYWORDS = new Set([
  'use', 'pub', 'fn', 'let', 'mut', 'struct', 'enum', 'impl', 'for', 'in', 'if',
  'else', 'match', 'return', 'const', 'static', 'mod', 'type', 'where', 'async',
  'await', 'move', 'ref', 'as', 'self', 'Self', 'true', 'false',
]);
const RUST_TYPES = new Set([
  'String', 'Vec', 'Option', 'Result', 'Box', 'Arc', 'bool', 'usize', 'u32', 'u64',
  'i32', 'i64', 'f32', 'f64', 'str', 'Self',
]);

function escapeHtml(text) {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function highlightClient(source, lang) {
  const tokenRe = /\/\/\/[^\n]*|\/\/[^\n]*|"(?:\\.|[^"\\])*"|@[a-z_]\w*(?:\(\d+\))?|#[0-9a-fA-F]{3,8}\b|\$[A-Za-z_][\w.:]*|\b\d+(?:\.\d+)?(?:dp|px|rem|em|vw|vh|ms|deg|%|u64|f32)?\b|\b[A-Za-z_]\w*\b|::|<=>|=>|->|\.\.\./g;
  let out = '';
  let last = 0;
  for (const match of source.matchAll(tokenRe)) {
    const idx = match.index;
    const tok = match[0];
    if (idx > last) out += escapeHtml(source.slice(last, idx));
    let scope = null;
    if (tok.startsWith('///')) scope = 'doc-comment';
    else if (tok.startsWith('//')) scope = 'comment';
    else if (tok.startsWith('"')) scope = 'string';
    else if (tok.startsWith('@')) scope = 'attribute';
    else if (tok.startsWith('#')) scope = 'color';
    else if (tok.startsWith('$')) scope = 'token-query';
    else if (/^\d/.test(tok)) scope = 'number';
    else if (tok === '::' || tok === '<=>' || tok === '=>' || tok === '->' || tok === '...') scope = 'operator';
    else if (lang === 'rust') {
      if (tok === 'true' || tok === 'false') scope = 'constant-builtin';
      else if (RUST_KEYWORDS.has(tok)) scope = 'keyword';
      else if (RUST_TYPES.has(tok)) scope = 'type-builtin';
      else if (/^[A-Z]/.test(tok)) scope = 'type';
    } else {
      if (tok === 'true' || tok === 'false' || tok === 'null') scope = 'constant-builtin';
      else if (FRET_KEYWORDS.has(tok)) scope = 'keyword';
      else if (FRET_TAGS.has(tok)) scope = 'tag-builtin';
      else if (FRET_TYPES.has(tok)) scope = 'type-builtin';
      else if (/^[A-Z]/.test(tok)) scope = 'type';
    }
    out += scope ? `<span class="tok-${scope}">${escapeHtml(tok)}</span>` : escapeHtml(tok);
    last = idx + tok.length;
  }
  if (last < source.length) out += escapeHtml(source.slice(last));
  return out;
}

// ---------------------------------------------------------------------------
// Playground URL encoder (matches site/demos/playground/playground.js #code=)
// ---------------------------------------------------------------------------

async function buildPlaygroundHref(source, prefs, width) {
  const url = new URL('../demos/playground/', location.href);
  if (prefs.theme !== 'dark') url.searchParams.set('theme', prefs.theme);
  if (prefs.density && prefs.density !== 'regular') url.searchParams.set('density', prefs.density);
  if (prefs.rtl) url.searchParams.set('dir', 'rtl');
  if (prefs.scale && prefs.scale !== 1) url.searchParams.set('scale', String(prefs.scale));
  if (Number(width)) url.searchParams.set('width', String(width));
  if (source && typeof CompressionStream === 'function') {
    try {
      const bytes = encoder.encode(source);
      const stream = new Blob([bytes]).stream().pipeThrough(new CompressionStream('deflate-raw'));
      const compressed = new Uint8Array(await new Response(stream).arrayBuffer());
      let binary = '';
      for (let i = 0; i < compressed.length; i += 8192) {
        binary += String.fromCharCode(...compressed.subarray(i, i + 8192));
      }
      const b64 = btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
      url.hash = `code=${b64}`;
    } catch {
      // Fallback to plain playground URL
    }
  }
  return url.href;
}

// ---------------------------------------------------------------------------
// Main Controller
// ---------------------------------------------------------------------------

async function main() {
  const sidebar = byId('comp-sidebar');
  const sidebarToggle = byId('sidebar-toggle');
  const sidebarBackdrop = byId('sidebar-backdrop');
  const sidebarList = byId('sidebar-list');
  const sidebarEmpty = byId('sidebar-empty');
  const searchInput = byId('comp-search');
  const navAllBtn = byId('nav-all-components');
  const kitTabs = [...document.querySelectorAll('[data-kit-filter]')];
  const widthButtons = [...document.querySelectorAll('[data-width-choice]')];
  const codeTabs = [...document.querySelectorAll('[data-code-tab]')];
  const codePanel = byId('code-panel');
  const codeBody = byId('code-body');
  const copyBtn = byId('copy-code');
  const directoryView = byId('directory-view');
  const componentView = byId('component-view');
  const tocAside = byId('comp-toc');
  const tocLinks = byId('toc-links');
  const statusEl = byId('player-status');
  const playgroundLink = byId('open-playground');

  let apiRef = null;
  let activeKit = 'all';
  let activeComp = null;
  let activeCodeTab = 'usage';
  let activeWidth = Number(params.get('width')) || 0;
  if (![0, 390, 768, 1280].includes(activeWidth)) activeWidth = 0;
  let inDirectory = params.get('view') === 'all';
  let view = null;
  let playerPromise = null;
  let loadGen = 0;
  let currentPreviewSource = '';
  let copyTimer = null;
  const previewCache = new Map();

  // Load auto-extracted API reference JSON (optional graceful fallback)
  const apiRefPromise = readAsset(new URL('./api-reference.json', import.meta.url), 'json')
    .then((data) => {
      apiRef = data;
      const exportedEl = byId('stat-exported');
      if (exportedEl && data?.summary?.total) {
        exportedEl.textContent = String(data.summary.total);
      }
      if (activeComp && !inDirectory) renderApiReference(activeComp);
      return data;
    })
    .catch(() => null);

  // Mobile drawer toggle
  const setDrawerOpen = (open) => {
    sidebar.classList.toggle('is-open', open);
    sidebarBackdrop.hidden = !open;
    sidebarToggle?.setAttribute('aria-expanded', String(open));
  };
  sidebarToggle?.addEventListener('click', () => setDrawerOpen(!sidebar.classList.contains('is-open')));
  sidebarBackdrop?.addEventListener('click', () => setDrawerOpen(false));
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && sidebar.classList.contains('is-open')) {
      setDrawerOpen(false);
    }
    if (event.key === '/' && document.activeElement !== searchInput &&
        !['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement?.tagName || '')) {
      event.preventDefault();
      searchInput.focus();
      searchInput.select();
    }
  });

  // Viewport width resizing
  const surface = byId('surface');
  const stageWrap = byId('stage-canvas-wrap');
  const dimsEl = byId('dimensions');
  const resizeStage = () => {
    if (!stageWrap || !surface) return;
    const inset = stageWrap.clientWidth < 520 ? 16 : 28;
    const availW = Math.max(1, stageWrap.clientWidth - inset);
    const availH = Math.max(1, stageWrap.clientHeight - inset);
    const targetW = activeWidth || availW;
    const scale = Math.min(1, availW / targetW);
    const targetH = Math.round(availH / scale);
    surface.style.setProperty('--left', `${Math.round((stageWrap.clientWidth - targetW * scale) / 2)}px`);
    surface.style.setProperty('--top', `${Math.round(inset / 2)}px`);
    surface.style.width = `${targetW}px`;
    surface.style.height = `${targetH}px`;
    surface.style.setProperty('--scale', String(scale));
    dimsEl.textContent = `${Math.round(targetW)} × ${targetH}`;
    view?.measure();
  };
  new ResizeObserver(resizeStage).observe(stageWrap);

  const syncWidthButtons = () => {
    for (const btn of widthButtons) {
      btn.setAttribute('aria-pressed', String(Number(btn.dataset.widthChoice) === activeWidth));
    }
  };
  for (const btn of widthButtons) {
    btn.addEventListener('click', () => {
      activeWidth = Number(btn.dataset.widthChoice) || 0;
      syncWidthButtons();
      surface.classList.add('switching');
      setTimeout(() => surface.classList.remove('switching'), 200);
      resizeStage();
      syncUrl();
      refreshPlaygroundLink();
    });
  }
  syncWidthButtons();

  // Preferences (Theme, Density, RTL, Text Scale)
  const syncUrl = (push = false) => {
    const url = new URL(location.href);
    const state = syncTheme ? syncTheme.state() : {theme: 'dark', rtl: false, scale: 1, density: 'regular'};
    if (inDirectory) {
      url.searchParams.delete('c');
      url.searchParams.set('view', 'all');
    } else if (activeComp) {
      url.searchParams.delete('view');
      url.searchParams.set('c', activeComp.id);
    }
    for (const k of ['theme', 'density', 'dir', 'scale', 'width']) url.searchParams.delete(k);
    if (state.theme !== 'dark') url.searchParams.set('theme', state.theme);
    if (state.density !== 'regular') url.searchParams.set('density', state.density);
    if (state.rtl) url.searchParams.set('dir', 'rtl');
    if (state.scale !== 1) url.searchParams.set('scale', String(state.scale));
    if (activeWidth) url.searchParams.set('width', String(activeWidth));
    if (push && url.href !== location.href) {
      history.pushState(null, '', url);
    } else {
      history.replaceState(null, '', url);
    }
  };

  let syncTheme;
  const refreshPlaygroundLink = async () => {
    if (!playgroundLink) return;
    const state = syncTheme ? syncTheme.state() : {theme: 'dark', rtl: false, scale: 1, density: 'regular'};
    playgroundLink.href = await buildPlaygroundHref(currentPreviewSource, state, activeWidth);
  };

  syncTheme = bindPreferences((theme, rtl, scale, density, userInitiated) => {
    document.documentElement.dataset.previewTheme = theme;
    document.documentElement.dataset.density = density;
    view?.player.preferences(theme, rtl);
    try { view?.player.set_text_scale?.(scale); } catch (err) { showError(statusEl, err); }
    try { view?.player.set_density?.(density); } catch (err) { showError(statusEl, err); }
    if (userInitiated) {
      syncUrl();
      refreshPlaygroundLink();
    }
  });

  const placeholderEl = byId('player-placeholder');
  const placeholderMsg = byId('placeholder-message');
  const placeholderTrack = byId('placeholder-progress-track');
  const placeholderFill = byId('placeholder-progress');
  const placeholderMeta = byId('placeholder-meta');

  const setPlaceholderProgress = ({ratio, label, detail}) => {
    if (!placeholderEl) return;
    placeholderEl.dataset.error = 'false';
    if (placeholderMsg && label) placeholderMsg.textContent = label;
    if (placeholderTrack) {
      placeholderTrack.hidden = false;
      placeholderTrack.setAttribute('aria-valuenow', String(Math.round((ratio || 0) * 100)));
    }
    if (placeholderFill) placeholderFill.style.width = `${Math.max(4, Math.min(100, Math.round((ratio || 0) * 100)))}%`;
    if (placeholderMeta) placeholderMeta.textContent = detail || '';
  };

  const showPlaceholderError = (err) => {
    const msg = err?.message || String(err);
    showError(statusEl, err);
    if (!placeholderEl) return;
    placeholderEl.hidden = false;
    placeholderEl.dataset.error = 'true';
    if (placeholderMsg) placeholderMsg.textContent = `Preview failed to mount: ${msg}`;
    if (placeholderTrack) placeholderTrack.hidden = true;
    if (placeholderMeta) placeholderMeta.textContent = '';
  };

  // Player initialization
  const ensurePlayer = () => {
    if (playerPromise) return playerPromise;
    playerPromise = PlayerView.load('gallery', (sample) => {
      const telEl = byId('tel-fps');
      if (telEl) telEl.textContent = formatFrameTime(sample);
    }, setPlaceholderProgress).then((loaded) => {
      view = loaded;
      if (!view) {
        byId('backend-name').textContent = 'Static build';
        byId('tel-fps').textContent = '—';
        if (placeholderTrack) placeholderTrack.hidden = true;
        if (placeholderMeta) placeholderMeta.textContent = '';
        if (placeholderMsg) {
          placeholderMsg.textContent =
            'Live WebGPU / Canvas2D previews activate in WASM site builds (--with-wasm). Inspect code snippets and API reference below.';
        }
        statusEl.textContent = 'Static preview mode (build with --with-wasm for live canvas)';
      }
      return view;
    }).catch((err) => {
      playerPromise = null;
      showPlaceholderError(err);
      return null;
    });
    return playerPromise;
  };

  const fetchPreviewSource = async (comp) => {
    if (previewCache.has(comp.id)) return previewCache.get(comp.id);
    const file = comp.id.replaceAll('-', '_');
    const src = await readAsset(new URL(`./previews/${file}.fret`, import.meta.url));
    previewCache.set(comp.id, src);
    return src;
  };

  const mountCurrentPreview = async (comp) => {
    const gen = ++loadGen;
    const playerTask = ensurePlayer();
    let src = '';
    try {
      src = await fetchPreviewSource(comp);
    } catch (err) {
      if (gen !== loadGen) return;
      showError(statusEl, err);
      return;
    }
    if (gen !== loadGen) return;
    currentPreviewSource = src;
    if (activeCodeTab === 'preview') renderCodeTab();
    refreshPlaygroundLink();

    const loadedView = await playerTask;
    if (gen !== loadGen || !loadedView || inDirectory) return;
    await loadedView.ensureCjkFont?.(src);
    if (gen !== loadGen || inDirectory) return;
    resizeStage();
    const res = loadedView.loadFresh ? loadedView.loadFresh(src) : loadedView.loadSource(src);
    if (res.diagnostics.length) {
      showPlaceholderError(new Error(res.diagnostics[0].message));
    } else {
      if (placeholderEl && loadedView.active) placeholderEl.hidden = true;
      syncTheme(false);
    }
  };

  byId('comp-reset')?.addEventListener('click', () => {
    if (activeComp) mountCurrentPreview(activeComp);
  });

  // -------------------------------------------------------------------------
  // Sidebar & Directory Rendering
  // -------------------------------------------------------------------------

  const matchesFilter = (comp, query) => {
    if (activeKit !== 'all' && comp.kit !== activeKit) return false;
    if (!query) return true;
    const haystack = [
      comp.title,
      comp.shortTitle,
      comp.id,
      comp.kit,
      comp.summary,
      ...(comp.components || []),
      ...(comp.aliases || []),
    ].join(' ').toLowerCase();
    return haystack.includes(query);
  };

  const renderSidebar = () => {
    const query = searchInput.value.trim().toLowerCase();
    const kitsToRender = activeKit === 'all' ? ['app', 'studio', 'game'] : [activeKit];
    const groups = [];
    let matchCount = 0;

    for (const kit of kitsToRender) {
      const items = CATALOG.filter((c) => c.kit === kit && matchesFilter(c, query));
      if (!items.length) continue;
      matchCount += items.length;

      const group = document.createElement('div');
      group.className = 'sidebar-group';
      const head = document.createElement('div');
      head.className = 'sidebar-group-head';
      head.innerHTML = `<span>${KIT_META[kit].label}</span><span>${items.length}</span>`;
      group.append(head);

      for (const comp of items) {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'sidebar-item';
        btn.dataset.compId = comp.id;
        if (!inDirectory && activeComp?.id === comp.id) btn.setAttribute('aria-current', 'page');
        const label = document.createElement('span');
        label.textContent = comp.shortTitle;
        const count = document.createElement('span');
        count.className = 'sidebar-item-count';
        count.textContent = String(comp.components.length);
        btn.append(label, count);
        btn.addEventListener('click', () => {
          selectComponent(comp.id);
          setDrawerOpen(false);
        });
        group.append(btn);
      }
      groups.push(group);
    }

    sidebarList.replaceChildren(...groups);
    sidebarEmpty.hidden = matchCount > 0;
    navAllBtn.setAttribute('aria-pressed', String(inDirectory));
  };

  const renderDirectory = () => {
    const container = byId('directory-groups');
    const blocks = ['app', 'studio', 'game'].map((kit) => {
      const meta = KIT_META[kit];
      const items = CATALOG.filter((c) => c.kit === kit);
      const section = document.createElement('section');
      const head = document.createElement('div');
      head.className = 'dir-group-head';
      head.innerHTML = `<h2>${meta.label} (${items.length})</h2><code>${meta.pkg}</code>`;
      const grid = document.createElement('div');
      grid.className = 'dir-grid';

      for (const comp of items) {
        const card = document.createElement('button');
        card.type = 'button';
        card.className = 'dir-card';
        const top = document.createElement('div');
        top.className = 'dir-card-top';
        const title = document.createElement('h3');
        title.textContent = comp.title;
        const badge = document.createElement('span');
        badge.className = 'sidebar-count-pill';
        badge.textContent = `${comp.components.length} symbols`;
        top.append(title, badge);

        const desc = document.createElement('p');
        desc.textContent = comp.summary;

        const symWrap = document.createElement('div');
        symWrap.className = 'dir-card-symbols';
        for (const name of comp.components.slice(0, 5)) {
          const pill = document.createElement('span');
          pill.textContent = name;
          symWrap.append(pill);
        }
        if (comp.components.length > 5) {
          const more = document.createElement('span');
          more.textContent = `+${comp.components.length - 5}`;
          symWrap.append(more);
        }

        card.append(top, desc, symWrap);
        card.addEventListener('click', () => selectComponent(comp.id));
        grid.append(card);
      }

      section.append(head, grid);
      return section;
    });
    container.replaceChildren(...blocks);
  };

  // -------------------------------------------------------------------------
  // Code Tabs Rendering
  // -------------------------------------------------------------------------

  const getCodeForTab = (tab) => {
    if (!activeComp) return {text: '', lang: 'fret'};
    if (tab === 'usage') return {text: activeComp.usage, lang: 'fret'};
    if (tab === 'skin') return {text: activeComp.skin, lang: 'fret'};
    if (tab === 'host') return {text: activeComp.host, lang: 'rust'};
    return {text: currentPreviewSource || '// Loading preview source…', lang: 'fret'};
  };

  const renderCodeTab = () => {
    for (const btn of codeTabs) {
      const selected = btn.dataset.codeTab === activeCodeTab;
      btn.setAttribute('aria-selected', String(selected));
      btn.tabIndex = selected ? 0 : -1;
      if (selected) codePanel.setAttribute('aria-labelledby', btn.id);
    }
    const {text, lang} = getCodeForTab(activeCodeTab);
    codeBody.innerHTML = highlightClient(text, lang);
    codePanel.scrollTo(0, 0);
  };

  codeTabs.forEach((btn, idx) => {
    btn.addEventListener('click', () => {
      activeCodeTab = btn.dataset.codeTab;
      renderCodeTab();
    });
    btn.addEventListener('keydown', (event) => {
      const next = {
        ArrowLeft: (idx - 1 + codeTabs.length) % codeTabs.length,
        ArrowRight: (idx + 1) % codeTabs.length,
        Home: 0,
        End: codeTabs.length - 1,
      }[event.key];
      if (next == null) return;
      event.preventDefault();
      activeCodeTab = codeTabs[next].dataset.codeTab;
      renderCodeTab();
      codeTabs[next].focus();
    });
  });

  copyBtn.addEventListener('click', async () => {
    const {text} = getCodeForTab(activeCodeTab);
    try {
      await navigator.clipboard.writeText(text);
      copyBtn.textContent = 'Copied';
    } catch {
      window.getSelection()?.selectAllChildren(codeBody);
      copyBtn.textContent = 'Selected';
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => { copyBtn.textContent = 'Copy'; }, 1600);
  });

  // -------------------------------------------------------------------------
  // Accessibility & API Reference Rendering
  // -------------------------------------------------------------------------

  const renderA11y = (comp) => {
    const host = byId('a11y-content');
    const keysHtml = (comp.keyboard || [])
      .map(([key, desc]) => `<li><kbd>${escapeHtml(key)}</kbd><span>${escapeHtml(desc)}</span></li>`)
      .join('');
    const notesHtml = (comp.a11y || [])
      .map((note) => `<li>${escapeHtml(note)}</li>`)
      .join('');
    host.innerHTML = `
      <div class="a11y-pane">
        <h3>Keyboard Interactions</h3>
        <ul class="key-list">${keysHtml}</ul>
      </div>
      <div class="a11y-pane">
        <h3>Semantics &amp; Accessibility</h3>
        <ul class="a11y-notes">${notesHtml}</ul>
      </div>
    `;
  };

  const renderApiReference = (comp) => {
    const container = byId('api-tables');
    const metaEl = byId('api-meta');
    if (!apiRef?.components) {
      metaEl.textContent = 'Run build_site.py or extract_api.py to generate api-reference.json';
      container.innerHTML = '<div class="api-card"><p class="api-doc">API reference metadata (<code>api-reference.json</code>) is generated automatically at build time by <code>site/extract_api.py</code>.</p></div>';
      return;
    }

    const cards = [];
    let foundCount = 0;
    for (const symName of comp.components) {
      const entry = apiRef.components[`${comp.kit}:${symName}`];
      if (!entry) continue;
      foundCount += 1;

      const card = document.createElement('section');
      card.className = 'api-card';
      card.id = `api-${symName.toLowerCase()}`;

      // Header
      const head = document.createElement('div');
      head.className = 'api-card-head';
      const titleWrap = document.createElement('div');
      titleWrap.className = 'api-card-title';
      const h3 = document.createElement('h3');
      h3.textContent = `${entry.name}${entry.generics || ''}`;
      titleWrap.append(h3);
      if (entry.wraps) {
        const wraps = document.createElement('span');
        wraps.className = 'api-wraps-pill';
        wraps.textContent = `wraps ${entry.wraps}`;
        titleWrap.append(wraps);
      }
      const srcLink = document.createElement('a');
      srcLink.className = 'api-src-link';
      srcLink.href = `${GITHUB_BASE}${entry.source}#L${entry.line}`;
      srcLink.textContent = `${entry.source.split('/').pop()}:${entry.line} ↗`;
      head.append(titleWrap, srcLink);
      card.append(head);

      if (entry.doc) {
        const docP = document.createElement('p');
        docP.className = 'api-doc';
        docP.textContent = entry.doc;
        card.append(docP);
      }

      // Props table
      if (entry.props?.length) {
        const block = document.createElement('div');
        block.className = 'api-subblock';
        block.innerHTML = `<div class="api-subhead"><h4>Props (${entry.props.length})</h4></div>`;
        const wrap = document.createElement('div');
        wrap.className = 'api-table-wrap';
        const table = document.createElement('table');
        table.className = 'api-table';
        table.innerHTML = '<thead><tr><th>Prop</th><th>Type</th><th>Default</th></tr></thead>';
        const tbody = document.createElement('tbody');
        const initialLimit = 10;

        entry.props.forEach((prop, idx) => {
          const tr = document.createElement('tr');
          if (idx >= initialLimit) tr.hidden = true;
          const badges = [];
          if (prop.inout === 'optional') badges.push('<span class="prop-badge">inout?</span>');
          else if (prop.inout) badges.push('<span class="prop-badge">inout</span>');
          if (prop.spread) badges.push('<span class="prop-badge prop-badge-spread">...spread</span>');
          tr.innerHTML = `
            <td><code>${escapeHtml(prop.name)}</code>${badges.join('')}</td>
            <td><code>${escapeHtml(prop.type || '—')}</code></td>
            <td><code>${escapeHtml(prop.default == null ? 'required' : prop.default)}</code></td>
          `;
          tbody.append(tr);
        });
        table.append(tbody);
        wrap.append(table);
        block.append(wrap);

        if (entry.props.length > initialLimit) {
          const toggle = document.createElement('button');
          toggle.type = 'button';
          toggle.className = 'api-expand-btn';
          toggle.textContent = `Show all ${entry.props.length} props`;
          let expanded = false;
          toggle.addEventListener('click', () => {
            expanded = !expanded;
            [...tbody.children].forEach((row, i) => {
              if (i >= initialLimit) row.hidden = !expanded;
            });
            toggle.textContent = expanded ? 'Show fewer props' : `Show all ${entry.props.length} props`;
          });
          block.append(toggle);
        }
        card.append(block);
      }

      // Events table
      if (entry.events?.length) {
        const block = document.createElement('div');
        block.className = 'api-subblock';
        const rows = entry.events
          .map((ev) => `<tr><td><code>on ${escapeHtml(ev.name)}</code></td><td><code>${escapeHtml(ev.signature)}</code></td></tr>`)
          .join('');
        block.innerHTML = `
          <div class="api-subhead"><h4>Events (${entry.events.length})</h4></div>
          <div class="api-table-wrap">
            <table class="api-table">
              <thead><tr><th>Event</th><th>Payload</th></tr></thead>
              <tbody>${rows}</tbody>
            </table>
          </div>
        `;
        card.append(block);
      }

      // Slots pills
      if (entry.slots?.length) {
        const block = document.createElement('div');
        block.className = 'api-subblock';
        const pills = entry.slots.map((s) => `<code>${escapeHtml(s)}</code>`).join('');
        block.innerHTML = `
          <div class="api-subhead"><h4>Slots (${entry.slots.length})</h4></div>
          <div class="slot-pills">${pills}</div>
        `;
        card.append(block);
      }

      // Themeable Parts
      if (entry.parts?.length) {
        const block = document.createElement('div');
        block.className = 'api-subblock';
        const rows = entry.parts
          .map((part) => `<tr><td><code>${escapeHtml(part.name)}</code></td><td><code>${escapeHtml(part.skin)}</code></td></tr>`)
          .join('');
        block.innerHTML = `
          <div class="api-subhead"><h4>Themeable Parts (${entry.parts.length})</h4></div>
          <div class="api-table-wrap">
            <table class="api-table">
              <thead><tr><th>Exported Part</th><th>Skin Contract</th></tr></thead>
              <tbody>${rows}</tbody>
            </table>
          </div>
        `;
        card.append(block);
      }

      cards.push(card);
    }

    metaEl.textContent = `${foundCount} documented symbols · auto-extracted from ${KIT_META[comp.kit].pkg}`;
    container.replaceChildren(...cards);
  };

  const renderToc = (comp) => {
    const links = [
      {href: '#preview', label: 'Live Preview', sub: false},
      {href: '#usage', label: 'How to Use', sub: false},
      {href: '#accessibility', label: 'Keyboard & Accessibility', sub: false},
      {href: '#api', label: 'API Reference', sub: false},
      ...comp.components.map((sym) => ({
        href: `#api-${sym.toLowerCase()}`,
        label: sym,
        sub: true,
      })),
    ];
    tocLinks.replaceChildren(...links.map((item) => {
      const a = document.createElement('a');
      a.href = item.href;
      a.textContent = item.label;
      if (item.sub) a.className = 'toc-sub';
      return a;
    }));
  };

  const renderPager = (comp) => {
    const idx = CATALOG.findIndex((c) => c.id === comp.id);
    const prev = idx > 0 ? CATALOG[idx - 1] : null;
    const next = idx >= 0 && idx < CATALOG.length - 1 ? CATALOG[idx + 1] : null;
    const prevEl = byId('pager-prev');
    const nextEl = byId('pager-next');

    prevEl.hidden = !prev;
    if (prev) {
      prevEl.href = `./?c=${encodeURIComponent(prev.id)}`;
      byId('pager-prev-title').textContent = prev.title;
      prevEl.onclick = (e) => { e.preventDefault(); selectComponent(prev.id); };
    }
    nextEl.hidden = !next;
    if (next) {
      nextEl.href = `./?c=${encodeURIComponent(next.id)}`;
      byId('pager-next-title').textContent = next.title;
      nextEl.onclick = (e) => { e.preventDefault(); selectComponent(next.id); };
    }
  };

  // -------------------------------------------------------------------------
  // Navigation State Transitions
  // -------------------------------------------------------------------------

  const showDirectory = ({push = true} = {}) => {
    inDirectory = true;
    directoryView.hidden = false;
    componentView.hidden = true;
    tocAside.hidden = true;
    document.title = 'All Components · Fret';
    renderSidebar();
    syncUrl(push);
    window.scrollTo({top: 0, behavior: 'instant'});
  };

  const syncThemeToolbarForKit = (kit) => {
    const lightBtn = document.querySelector('[data-theme-choice="light"]');
    const pineBtn = document.querySelector('[data-theme-choice="pine"]');
    const densityGroup = byId('toolbar-density');
    if (densityGroup) densityGroup.hidden = kit === 'game';
    if (kit === 'game') {
      if (lightBtn) lightBtn.textContent = 'Parchment';
      if (pineBtn) pineBtn.hidden = true;
      if (syncTheme && syncTheme.state().theme === 'pine') {
        syncTheme.setTheme('dark', false);
      }
    } else if (kit === 'studio') {
      if (lightBtn) lightBtn.textContent = 'Light';
      if (pineBtn) {
        pineBtn.hidden = false;
        pineBtn.textContent = 'Slate';
      }
    } else {
      if (lightBtn) lightBtn.textContent = 'Light';
      if (pineBtn) {
        pineBtn.hidden = false;
        pineBtn.textContent = 'Pine';
      }
    }
  };

  const selectComponent = (id, {push = true} = {}) => {
    const comp = CATALOG.find((c) => c.id === id) || CATALOG[0];
    inDirectory = false;
    activeComp = comp;
    directoryView.hidden = true;
    componentView.hidden = false;
    tocAside.hidden = false;

    const meta = KIT_META[comp.kit];
    document.title = `${comp.title} · Components · Fret`;
    byId('comp-kit-label').textContent = meta.label;
    byId('comp-pkg-name').textContent = meta.pkg;
    byId('comp-title').textContent = comp.title;
    byId('comp-summary').textContent = comp.summary;
    byId('cc0-credit').hidden = comp.kit !== 'game';
    syncThemeToolbarForKit(comp.kit);

    const strip = byId('comp-symbol-strip');
    strip.replaceChildren(...comp.components.map((sym) => {
      const a = document.createElement('a');
      a.className = 'symbol-pill';
      a.href = `#api-${sym.toLowerCase()}`;
      a.textContent = sym;
      return a;
    }));

    activeCodeTab = 'usage';
    renderCodeTab();
    renderA11y(comp);
    renderApiReference(comp);
    renderToc(comp);
    renderPager(comp);
    renderSidebar();
    syncUrl(push);
    mountCurrentPreview(comp);
    window.scrollTo({top: 0, behavior: 'instant'});
  };

  // Wire filters & overview triggers
  navAllBtn.addEventListener('click', () => {
    showDirectory();
    setDrawerOpen(false);
  });
  byId('crumb-all')?.addEventListener('click', () => showDirectory());

  const selectKitTab = (tab, {focus = false} = {}) => {
    activeKit = tab.dataset.kitFilter;
    for (const t of kitTabs) {
      const selected = t === tab;
      t.setAttribute('aria-selected', String(selected));
      t.tabIndex = selected ? 0 : -1;
    }
    renderSidebar();
    if (focus) tab.focus();
  };

  kitTabs.forEach((tab, idx) => {
    tab.tabIndex = tab.getAttribute('aria-selected') === 'true' ? 0 : -1;
    tab.addEventListener('click', () => selectKitTab(tab));
    tab.addEventListener('keydown', (event) => {
      const next = {
        ArrowLeft: (idx - 1 + kitTabs.length) % kitTabs.length,
        ArrowRight: (idx + 1) % kitTabs.length,
        Home: 0,
        End: kitTabs.length - 1,
      }[event.key];
      if (next == null) return;
      event.preventDefault();
      selectKitTab(kitTabs[next], {focus: true});
    });
  });
  searchInput.addEventListener('input', renderSidebar);

  window.addEventListener('popstate', () => {
    const nextParams = new URLSearchParams(location.search);
    if (nextParams.get('view') === 'all') {
      showDirectory({push: false});
    } else {
      selectComponent(nextParams.get('c') || CATALOG[0].id, {push: false});
    }
  });

  // Initial render
  byId('sidebar-total-count').textContent = String(CATALOG.length);
  byId('stat-pages').textContent = String(CATALOG.length);
  renderDirectory();
  await apiRefPromise;

  if (inDirectory) {
    showDirectory({push: false});
  } else {
    const requested = params.get('c');
    selectComponent(requested || CATALOG[0].id, {push: false});
  }
}

main().catch((err) => {
  const status = byId('player-status');
  if (status) showError(status, err);
});
