for (const [selector, width] of [['.sidebar', 820], ['.outline', 1120]]) {
  const panel = document.querySelector(selector);
  const compact = matchMedia('(max-width: ' + width + 'px)');
  const sync = () => { panel.open = !compact.matches; };
  compact.addEventListener('change', sync);
  sync();
  panel.addEventListener('click', (event) => {
    if (compact.matches && event.target.closest('a')) panel.open = false;
  });
}
const links = [...document.querySelectorAll('.outline a')];
const headings = links.map((a) => document.getElementById(decodeURIComponent(a.hash.slice(1))));
let current;
function markSection() {
  const index = headings.findLastIndex((heading) => heading.getBoundingClientRect().top <= 110);
  const active = links[Math.max(index, 0)];
  if (current === active) return;
  current?.removeAttribute('aria-current');
  current = active;
  current?.setAttribute('aria-current', 'location');
}
window.addEventListener('scroll', markSection, {passive: true});
markSection();
for (const button of document.querySelectorAll('.example button')) {
  button.addEventListener('click', async () => {
    const code = button.closest('.example').querySelector('code');
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = 'Selected';
    }
    setTimeout(() => { button.textContent = 'Copy'; }, 1500);
  });
}

const dialog = document.querySelector('#docs-search');
const trigger = document.querySelector('.search-trigger');
const input = document.querySelector('#search-input');
const list = document.querySelector('#search-results');
const searchStatus = dialog.querySelector('.search-status');
const indexUrl = new URL(dialog.dataset.index, location.href);
const normalize = (text) => text.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
let index;
let pending;
let results = [];
let selected = -1;
let opener;

function loadIndex() {
  pending ??= fetch(indexUrl).then((response) => {
    if (!response.ok) throw new Error('Search index unavailable');
    return response.json();
  }).then((pages) => {
    index = pages.map((page) => ({
      ...page,
      titleKey: normalize(page.title),
      bodyKey: normalize(page.excerpt),
      headings: page.headings.map(([anchor, title]) => ({anchor, title, key: normalize(title)})),
    }));
  }).catch(() => {
    pending = undefined;
    searchStatus.textContent = 'Search is unavailable. Use Browse docs to navigate.';
  });
  return pending;
}

function rank(query) {
  const terms = query.split(/\s+/u);
  const score = (text) => {
    if (text === query) return 4;
    if (text.startsWith(query)) return 3;
    if (text.includes(query)) return 2;
    return terms.every((term) => text.includes(term)) ? 1 : 0;
  };
  const matches = [];
  for (const page of index) {
    const title = score(page.titleKey);
    if (title) matches.push({page, title: page.title, anchor: '', score: 30 + title});
    let headingMatch = false;
    for (const heading of page.headings) {
      if (heading.key === page.titleKey) continue;
      const value = score(heading.key);
      if (value) {
        headingMatch = true;
        matches.push({page, title: heading.title, anchor: heading.anchor, score: 20 + value});
      }
    }
    if (!title && !headingMatch && score(page.bodyKey)) {
      matches.push({page, title: page.title, anchor: '', score: 10 + score(page.bodyKey)});
    }
  }
  return matches.sort((a, b) => b.score - a.score);
}

function selectResult(index, scroll = true) {
  if (selected >= 0) list.children[selected]?.setAttribute('aria-selected', 'false');
  selected = index;
  const result = list.children[index];
  if (!result) {
    input.removeAttribute('aria-activedescendant');
    return;
  }
  result.setAttribute('aria-selected', 'true');
  input.setAttribute('aria-activedescendant', result.id);
  if (scroll) result.scrollIntoView({block: 'nearest'});
}

function openResult(index) {
  const result = results[index];
  if (!result) return;
  dialog.close();
  location.href = new URL(result.page.path + result.anchor, indexUrl).href;
}

function renderResults() {
  if (!index) return;
  const query = normalize(input.value.trim());
  const matches = query ? rank(query) : [];
  results = matches.slice(0, 12);
  list.replaceChildren(...results.map(({page, title, anchor}, i) => {
    const row = document.createElement('li');
    row.id = 'search-result-' + i;
    row.setAttribute('role', 'option');
    row.setAttribute('aria-selected', 'false');
    const label = document.createElement('strong');
    label.textContent = title;
    const location = document.createElement('span');
    location.className = 'search-location';
    location.textContent = anchor ? page.section + ' / ' + page.title : page.section;
    const excerpt = document.createElement('span');
    excerpt.className = 'search-excerpt';
    excerpt.textContent = page.excerpt;
    row.append(label, location, excerpt);
    row.addEventListener('click', () => openResult(i));
    return row;
  }));
  selected = -1;
  selectResult(results.length ? 0 : -1, false);
  list.scrollTop = 0;
  searchStatus.textContent = !query ? 'Search ' + index.length + ' documentation pages.'
    : !matches.length ? 'No matching pages or headings.'
    : matches.length + (matches.length === 1 ? ' result' : ' results');
}

function openSearch() {
  if (dialog.open) return;
  opener = document.activeElement;
  dialog.showModal();
  input.setAttribute('aria-expanded', 'true');
  input.select();
  if (index) renderResults();
  else {
    searchStatus.textContent = 'Loading search…';
    loadIndex().then(renderResults);
  }
}

if (typeof dialog.showModal === 'function') {
  if (/Mac|iPhone|iPad/.test(navigator.platform)) trigger.querySelector('kbd').textContent = '⌘ K';
  trigger.hidden = false;
  trigger.addEventListener('click', openSearch);
  dialog.querySelector('.search-close').addEventListener('click', () => dialog.close());
  dialog.addEventListener('click', (event) => { if (event.target === dialog) dialog.close(); });
  dialog.addEventListener('close', () => {
    input.setAttribute('aria-expanded', 'false');
    input.removeAttribute('aria-activedescendant');
    if (opener instanceof HTMLElement) opener.focus({preventScroll: true});
  });
  input.addEventListener('input', renderResults);
  input.addEventListener('keydown', (event) => {
    if (!results.length || event.isComposing) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      openResult(selected);
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const distance = event.key === 'ArrowDown' ? 1 : -1;
      selectResult((selected + distance + results.length) % results.length);
    }
  });
  document.addEventListener('keydown', (event) => {
    if (event.defaultPrevented || event.isComposing || event.altKey) return;
    const typing = event.target instanceof Element && event.target.closest('input, textarea, select, [contenteditable]');
    const accelerator = (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k';
    if (accelerator || (event.key === '/' && !typing && !dialog.open && !event.ctrlKey && !event.metaKey)) {
      event.preventDefault();
      openSearch();
    }
  });
}
