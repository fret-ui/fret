import {companions, storyManifest} from '../../assets/stories.js';

const source = document.querySelector('#source');
const color = document.querySelector('#syntax-color');
const gutter = document.querySelector('#gutter');
const wrap = document.querySelector('.source-wrap');
const viewer = document.querySelector('#source-code');
const files = [...document.querySelectorAll('#source-tabs button')];
const copy = document.querySelector('#copy-source');
const drawer = document.querySelector('#drawer-toggle');
const body = document.querySelector('#drawer-body');
const panels = [...document.querySelectorAll('.drawer-tabs button')];
const summary = document.querySelector('#summary');
let current = 0;

function scrollEditor() {
  color.scrollTop = gutter.scrollTop = source.scrollTop;
  color.scrollLeft = source.scrollLeft;
}
source.addEventListener('scroll', scrollEditor);
new ResizeObserver(() => {
  // Match the native textarea's text viewport even with non-overlay scrollbars.
  color.style.width = source.clientWidth + 'px';
  color.style.height = gutter.style.height = source.clientHeight + 'px';
  scrollEditor();
}).observe(source);

function selectFile(index) {
  current = index;
  files.forEach((button, i) => button.setAttribute('aria-pressed', i === index));
  viewer.hidden = !index;
  wrap.hidden = !!index;
  copy.disabled = false;
  copy.textContent = 'Copy';
  if (!index) {
    scrollEditor();
    return;
  }
  copy.disabled = true;
  viewer.textContent = 'Loading…';
  storyManifest().then(({highlighted}) => {
    if (index !== current) return;
    viewer.innerHTML = highlighted[companions[index - 1]];
    viewer.scrollTo(0, 0);
    copy.disabled = false;
  }).catch((error) => {
    if (index === current) viewer.textContent = error.message;
  });
}
files.forEach((button, i) => button.addEventListener('click', () => selectFile(i)));
copy.addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(current ? viewer.textContent : source.value);
    copy.textContent = 'Copied';
  } catch {
    if (current) window.getSelection().selectAllChildren(viewer);
    else source.select();
    copy.textContent = 'Selected';
  }
  setTimeout(() => { copy.textContent = 'Copy'; }, 1600);
});

function expand(open) {
  drawer.setAttribute('aria-expanded', open);
  body.hidden = !open;
}
function panel(active) {
  for (const tab of panels) {
    tab.setAttribute('aria-pressed', tab === active);
    document.getElementById(tab.getAttribute('aria-controls')).hidden = tab !== active;
  }
  body.scrollTop = 0;
}
drawer.addEventListener('click', () => expand(body.hidden));
for (const tab of panels) tab.addEventListener('click', () => panel(tab));

export function selectSample(key) {
  selectFile(0);
  files.slice(1).forEach((button) => { button.hidden = !key.startsWith('story:'); });
  panels[2].hidden = key !== 'game-hud';
  panel(panels[0]);
  expand(false);
  for (const button of document.querySelectorAll('[data-story]')) {
    button.setAttribute('aria-pressed', button.dataset.story === key);
  }
}

export function displayLines(errors = new Set()) {
  const count = source.value.split('\n').length;
  gutter.replaceChildren();
  let numbers = '';
  const style = getComputedStyle(source);
  const lineHeight = parseFloat(style.lineHeight);
  const padding = parseFloat(style.paddingTop);
  const width = errors.size ? color.scrollWidth : 0;
  for (let i = 1; i <= count; i++) {
    if (errors.has(i)) {
      const mark = document.createElement('span');
      mark.className = 'error-line';
      mark.textContent = i;
      gutter.append(numbers, mark, '\n');
      numbers = '';
      const band = document.createElement('span');
      band.className = 'error-line';
      band.style.top = (padding + (i - 1) * lineHeight) + 'px';
      band.style.width = width + 'px';
      color.append(band);
    } else numbers += i + '\n';
  }
  gutter.append(numbers);
  scrollEditor();
}

export function jump(start, end, line) {
  selectFile(0);
  source.focus();
  source.setSelectionRange(start, end ?? start);
  source.scrollTop = (line - 1) * parseFloat(getComputedStyle(source).lineHeight) - source.clientHeight / 3;
  scrollEditor();
}

export function report(count, pending = '') {
  const previous = drawer.hasAttribute('data-error');
  panels[0].textContent = 'Diagnostics (' + count + ')';
  summary.textContent = pending || (count ? count + (count === 1 ? ' diagnostic' : ' diagnostics') : 'No diagnostics · Apply with Ctrl+S');
  drawer.toggleAttribute('data-error', count > 0);
  drawer.toggleAttribute('data-pending', !!pending);
  if (count) {
    panel(panels[0]);
    expand(true);
  } else if (previous && panels[0].getAttribute('aria-pressed') === 'true') expand(false);
}

const splitter = document.querySelector('#splitter');
const grid = splitter.parentElement;
function resize(value) {
  const percent = Math.max(30, Math.min(value, 70));
  grid.style.setProperty('--split', percent + '%');
  splitter.setAttribute('aria-valuenow', Math.round(percent));
}
splitter.addEventListener('pointerdown', (event) => splitter.setPointerCapture(event.pointerId));
splitter.addEventListener('pointermove', (event) => {
  if (!splitter.hasPointerCapture(event.pointerId)) return;
  const rect = grid.getBoundingClientRect();
  resize(100 * (event.clientX - rect.left) / rect.width);
});
splitter.addEventListener('keydown', (event) => {
  if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
  event.preventDefault();
  resize(Number(splitter.getAttribute('aria-valuenow')) + (event.key === 'ArrowLeft' ? -3 : 3));
});
