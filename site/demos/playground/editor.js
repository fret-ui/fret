import {primaryModifier, showError} from '../../assets/player.js';
import {companions, storyManifest} from '../../assets/stories.js';

const source = document.querySelector('#source');
const gutter = document.querySelector('#gutter');
const wrap = document.querySelector('.source-wrap');
const canvas = document.querySelector('#editor-canvas');
let proxy = document.querySelector('#editor-input');
const cursor = document.querySelector('#editor-cursor');
const mode = document.querySelector('#editor-mode');
const notice = document.querySelector('#source-status');
const viewer = document.querySelector('#source-code');
const files = [...document.querySelectorAll('#source-tabs button')];
const copy = document.querySelector('#copy-source');
const drawer = document.querySelector('#drawer-toggle');
const body = document.querySelector('#drawer-body');
const panels = [...document.querySelectorAll('.drawer-tabs button')];
const summary = document.querySelector('#summary');
let current = 0;

export const maxSourceBytes = 256 * 1024;
const sizeError = 'Source exceeds the 256 KiB editor limit.';
const encoder = new TextEncoder();
let acceptedSource = source.value;
let fallbackSelection;
let liveSelection;
let errorLines = new Set();
let spans = new Uint32Array();
let live;
let context;
let revision;
let frame = 0;
let focusGen = 0;
let proxyFocused = false;
let txId = 0;
let activeComp;
let lastSettledComp;
let mirror;
let pendingInput;
let mirrorText = '';
let mirrorOrigin = 0;
let mirrorSelection = [0, 0];
const composing = () => activeComp && !activeComp.settled;
let pointer;
let touch;
let lastClick;

function checkSize(text) {
  if (text.length > maxSourceBytes || encoder.encode(text).length > maxSourceBytes) throw new Error(sizeError);
}

function selectionOf(input) {
  const {selectionStart, selectionEnd, selectionDirection} = input;
  return selectionDirection === 'backward' ? [selectionEnd, selectionStart] : [selectionStart, selectionEnd];
}

function select(input, anchor, head) {
  input.setSelectionRange(Math.min(anchor, head), Math.max(anchor, head), anchor > head ? 'backward' : 'forward');
}

function updateFooter() {
  const label = current ? 'Read-only' : source.readOnly ? 'Loading preset…' : live ? 'Fret editor' : 'Plain text';
  if (mode.textContent !== label) mode.textContent = label;
  let position = '';
  if (!current) {
    if (live) position = live.cursor_status();
    else {
      const prefix = source.value.slice(0, selectionOf(source)[1]);
      const lines = prefix.split('\n');
      position = 'Ln ' + lines.length + ', Col ' + (Array.from(lines.at(-1)).length + 1);
    }
  }
  const status = position ? position + ' · UTF-8' : 'UTF-8';
  if (cursor.textContent !== status) cursor.textContent = status;
}

function drawFallbackGutter() {
  if (live || current) return;
  const count = source.value.split('\n').length;
  const nodes = document.createDocumentFragment();
  let numbers = '';
  for (let line = 1; line <= count; line++) {
    if (!errorLines.has(line)) {
      numbers += line + '\n';
      continue;
    }
    const marker = document.createElement('span');
    marker.className = 'error-line';
    marker.textContent = line;
    nodes.append(numbers, marker, '\n');
    numbers = '';
  }
  gutter.replaceChildren(nodes, numbers);
  syncGutter();
}

function syncGutter() {
  if (live || current) return;
  gutter.style.height = source.clientHeight + 'px';
  gutter.scrollTop = source.scrollTop;
}

function setLiveVisibility(active) {
  wrap.toggleAttribute('data-live', active);
  source.hidden = gutter.hidden = active;
  canvas.hidden = proxy.hidden = !active;
}

function fallback(error) {
  const focused = document.activeElement === proxy;
  const selection = source.hidden ? liveSelection : selectionOf(source);
  const instance = live;
  live = context = undefined;
  invalidateInput();
  releasePointer();
  if (frame) cancelAnimationFrame(frame);
  frame = 0;
  setLiveVisibility(false);
  select(source, ...selection);
  if (focused && !current) source.focus({preventScroll: true});
  drawFallbackGutter();
  updateFooter();
  showError(notice, error);
  try { instance?.free(); } catch { /* A trapped WASM instance is no longer usable. */ }
}

const darkTheme = () => document.documentElement.dataset.theme === 'dark';

function viewport() {
  const {width, height} = canvas.parentElement.getBoundingClientRect();
  const clamp = (side) => Math.min(16384, Math.max(side, 1));
  return [clamp(width), clamp(height), window.devicePixelRatio || 1];
}

function paint() {
  if (!live || current) return;
  try {
    const [width, height, dpr] = viewport();
    live.resize(width, height, dpr);
    live.set_theme(darkTheme());
    const repainted = live.render_to_canvas(context);
    if (repainted && pointer !== undefined) {
      syncProxy();
      updateFooter();
    }
    if (live.wake_pending()) schedulePaint();
    if (document.activeElement === proxy) {
      const [left = 0, top = 0, lineHeight = 0] = live.caret_position();
      proxy.style.left = Math.max(0, Math.min(left, width - 1)) + 'px';
      proxy.style.top = Math.max(0, Math.min(top + lineHeight, height - 1)) + 'px';
    }
  } catch (error) { fallback(error); }
}

function schedulePaint() {
  if (!live || current || frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    paint();
  });
}

function syncProxy() {
  if (composing()) return;
  const next = live.dom_mirror();
  mirror?.free();
  mirror = next;
  mirrorText = mirror.text();
  mirrorOrigin = mirror.origin_utf16();
  mirrorSelection = mirror.selection();
  liveSelection = mirror.absolute_selection();
  if (proxy.value !== mirrorText) proxy.value = mirrorText;
  if (document.activeElement === proxy) {
    const [anchor, head] = mirrorSelection;
    const [oldAnchor, oldHead] = selectionOf(proxy);
    if (anchor !== oldAnchor || head !== oldHead) select(proxy, anchor, head);
  }
}

function syncLive() {
  const next = live.revision();
  const edited = next !== revision;
  if (edited) {
    revision = next;
    source.value = acceptedSource = live.source();
    spans = new Uint32Array();
    errorLines.clear();
  }
  syncProxy();
  updateFooter();
  if (live.dirty() || live.wake_pending()) schedulePaint();
  if (edited) source.dispatchEvent(new Event('input', {bubbles: true}));
}

function edit(action) {
  if (!live) return false;
  let handled;
  try { handled = action(live); } catch (error) {
    if (error instanceof WebAssembly.RuntimeError) {
      fallback(error);
      return true;
    }
    showError(notice, error);
    handled = true;
  }
  try { syncLive(); } catch (error) { fallback(error); }
  return handled;
}

export function mountEditor(wasm, monoBytes) {
  if (!wasm.PlaygroundEditor) return;
  try {
    context = canvas.getContext('2d', {alpha: false});
    if (!context) throw new Error('Editor Canvas2D is not available.');
    const focused = document.activeElement === source;
    liveSelection = selectionOf(source);
    setLiveVisibility(true);
    live = new wasm.PlaygroundEditor(...viewport(), darkTheme());
    live.register_font(monoBytes);
    live.set_source(source.value);
    live.select_utf16(...liveSelection);
    live.set_diagnostics(spans);
    live.set_focused(focused);
    revision = live.revision();
    if (focused) proxy.focus({preventScroll: true});
    syncProxy();
    paint();
    updateFooter();
  } catch (error) { fallback(error); }
}

export function setSource(text) {
  checkSize(text);
  text = text.replace(/\r\n?/g, '\n');
  if (live) {
    try {
      invalidateInput();
      live.set_source(text);
      revision = live.revision();
    } catch (error) {
      if (!(error instanceof WebAssembly.RuntimeError)) throw error;
      fallback(error);
    }
  }
  source.value = acceptedSource = text;
  select(source, 0, 0);
  source.scrollTop = source.scrollLeft = 0;
  setDiagnostics();
  if (live) syncProxy();
  updateFooter();
}

export function setSourceReadOnly(locked) {
  source.readOnly = proxy.readOnly = locked;
  updateFooter();
}

export function setDiagnostics(bytePairs = [], lines = new Set()) {
  spans = Uint32Array.from(bytePairs);
  errorLines = lines;
  if (live) edit((editor) => editor.set_diagnostics(spans));
  else drawFallbackGutter();
}

source.addEventListener('beforeinput', () => { fallbackSelection = selectionOf(source); });
source.addEventListener('paste', (event) => {
  if (source.readOnly || !event.clipboardData) return;
  const pasted = event.clipboardData.getData('text/plain');
  try {
    checkSize(pasted);
    checkSize(source.value.slice(0, source.selectionStart) + pasted + source.value.slice(source.selectionEnd));
  } catch (error) {
    event.preventDefault();
    showError(notice, error);
  }
});
source.addEventListener('input', (event) => {
  if (live) return;
  try { checkSize(source.value); } catch (error) {
    source.value = acceptedSource;
    if (fallbackSelection) select(source, ...fallbackSelection);
    showError(notice, error);
    event.stopImmediatePropagation();
    updateFooter();
    return;
  }
  acceptedSource = source.value;
  spans = new Uint32Array();
  errorLines.clear();
  drawFallbackGutter();
  updateFooter();
});
source.addEventListener('selectionchange', () => { if (!live && !current) updateFooter(); });
source.addEventListener('scroll', syncGutter);
new ResizeObserver(() => { syncGutter(); paint(); }).observe(canvas.parentElement);
new MutationObserver(paint).observe(document.documentElement, {attributes: true, attributeFilter: ['data-theme']});

function watchDpr() {
  const query = matchMedia('(resolution: ' + (window.devicePixelRatio || 1) + 'dppx)');
  query.addEventListener('change', () => { schedulePaint(); watchDpr(); }, {once: true});
}
watchDpr();

function pointerPosition(event) {
  const rect = canvas.getBoundingClientRect();
  return [event.clientX - rect.left, event.clientY - rect.top];
}

function releasePointer() {
  const id = pointer;
  const dragging = !touch;
  pointer = touch = undefined;
  if (id === undefined) return;
  if (canvas.hasPointerCapture(id)) canvas.releasePointerCapture(id);
  if (dragging) live?.pointer_up();
}

function placeCaret(event) {
  if (composing()) proxy.blur();
  lastSettledComp = undefined;
  proxy.focus({preventScroll: true});
  const [left, top] = pointerPosition(event);
  const nearby = lastClick && event.timeStamp - lastClick.time < 400 &&
    Math.hypot(lastClick.left - left, lastClick.top - top) < 5;
  const clicks = nearby ? lastClick.clicks % 3 + 1 : 1;
  lastClick = {time: event.timeStamp, left, top, clicks};
  return edit((editor) => editor.pointer_down(left, top, clicks, event.shiftKey, primaryModifier(event), event.altKey));
}

canvas.addEventListener('pointerdown', (event) => {
  if (!live || !event.isPrimary || event.button !== 0) return;
  event.preventDefault();
  if (event.pointerType === 'touch') {
    touch = {x: event.clientX, y: event.clientY, panning: false};
  } else if (!placeCaret(event) || !live) return;
  pointer = event.pointerId;
  try { canvas.setPointerCapture(pointer); } catch { /* The pointer may already be up. */ }
});
canvas.addEventListener('pointermove', (event) => {
  if (pointer !== event.pointerId) return;
  if (!touch) {
    edit((editor) => editor.pointer_move(...pointerPosition(event)));
    return;
  }
  const dx = event.clientX - touch.x;
  const dy = event.clientY - touch.y;
  if (!touch.panning && Math.hypot(dx, dy) < 6) return;
  touch.panning = true;
  touch.x = event.clientX;
  touch.y = event.clientY;
  // Native panning would cancel the pointer stream. Chain at the editor edge.
  if (!edit((editor) => editor.wheel(-dx, -dy))) window.scrollBy({left: -dx, top: -dy, behavior: 'instant'});
});
for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
  canvas.addEventListener(type, (event) => {
    if (pointer !== event.pointerId) return;
    const tap = type === 'pointerup' && touch && !touch.panning;
    releasePointer();
    if (tap && placeCaret(event)) live?.pointer_up();
  });
}
canvas.addEventListener('wheel', (event) => {
  if (!live || event.ctrlKey || event.metaKey) return;
  const scale = event.deltaMode === 1 ? 22 : event.deltaMode === 2 ? canvas.clientHeight : 1;
  const dx = event.shiftKey && !event.deltaX ? event.deltaY : event.deltaX;
  const dy = event.shiftKey && !event.deltaX ? 0 : event.deltaY;
  if (edit((editor) => editor.wheel(dx * scale, dy * scale))) event.preventDefault();
}, {passive: false});

function focusEditor() {
  if (document.activeElement !== proxy || proxyFocused || !document.hasFocus()) return;
  proxyFocused = true;
  focusGen++;
  lastSettledComp = undefined;
  edit((editor) => editor.set_focused(true));
  // WebKit can restore the textarea's old selection after dispatching focus.
  queueMicrotask(() => {
    if (live && document.activeElement === proxy) syncProxy();
  });
}

function blurEditor() {
  proxyFocused = false;
  releasePointer();
  lastClick = null;
  invalidateInput();
  edit((editor) => editor.set_focused(false));
}

function invalidateInput() {
  focusGen++;
  const interrupted = activeComp || pendingInput;
  activeComp = lastSettledComp = pendingInput = undefined;
  mirror?.free();
  mirror = undefined;
  if (interrupted && live) {
    live.set_focused(false);
    // CompositionEvent has no transaction identifier. Give an interrupted IME a
    // distinct event target so its queued end cannot consume the next ticket.
    const old = proxy;
    const restoreFocus = document.activeElement === old;
    proxyFocused = false;
    proxy = old.cloneNode(false);
    old.replaceWith(proxy);
    bindProxy();
    if (restoreFocus) proxy.focus({preventScroll: true});
  }
}

function updateMark(event) {
  const tx = activeComp;
  if (!tx || tx.settled || tx.focusGen !== focusGen) return;
  const data = event.data ?? '';
  if (data === tx.lastMark) return;
  edit((editor) => {
    tx.ticket = editor.composition_update(tx.ticket, data);
    tx.lastMark = data;
    if (!tx.ticket) activeComp = undefined;
  });
}

function settleComposition(data) {
  const tx = activeComp;
  if (!tx || tx.settled || tx.focusGen !== focusGen) return;
  tx.settled = true;
  tx.finalData = proxy.readOnly ? '' : data || tx.lastMark;
  lastSettledComp = tx;
  edit((editor) => editor.composition_end(tx.ticket, tx.finalData));
}

function compositionInput(event) {
  const {inputType, data} = event;
  if (inputType === 'insertFromComposition') {
    if (data != null) settleComposition(data);
    return true;
  }
  if (inputType === 'insertCompositionText' && data != null) updateMark(event);
  if (composing() || event.isComposing || inputType?.includes('Composition')) return true;
  if (inputType === 'insertText' && lastSettledComp?.focusGen === focusGen &&
      lastSettledComp.txId === txId && data === lastSettledComp.finalData) return true;
  lastSettledComp = undefined;
  return false;
}

window.addEventListener('blur', blurEditor);
window.addEventListener('focus', focusEditor);
document.addEventListener('visibilitychange', () => {
  if (document.hidden) blurEditor();
  else if (document.hasFocus()) focusEditor();
});
// Prefer the published selection over a minimal diff when repeated characters
// make several splices equivalent. This preserves typing intent at all cursors.
function selectedReplacement() {
  const start = Math.min(...mirrorSelection);
  const end = Math.max(...mirrorSelection);
  const suffix = mirrorText.slice(end);
  if (proxy.value.length >= start + suffix.length && proxy.value.startsWith(mirrorText.slice(0, start)) &&
      proxy.value.endsWith(suffix)) return proxy.value.slice(start, proxy.value.length - suffix.length);
}

function replacement(before, after) {
  let start = 0;
  let oldEnd = before.length;
  let newEnd = after.length;
  while (start < oldEnd && start < newEnd && before[start] === after[start]) start++;
  const insidePair = (text, index) => (text.charCodeAt(index) & 0xfc00) === 0xdc00;
  if (insidePair(before, start) || insidePair(after, start)) start--;
  while (start < oldEnd && start < newEnd && before[oldEnd - 1] === after[newEnd - 1]) { oldEnd--; newEnd--; }
  if (insidePair(before, oldEnd) || insidePair(after, newEnd)) { oldEnd++; newEnd++; }
  return [start, oldEnd, after.slice(start, newEnd)];
}

function bindProxy() {
  const listen = (type, handler) => proxy.addEventListener(type, (event) => {
    if (event.currentTarget === proxy) handler(event);
  });
  listen('focus', focusEditor);
  listen('blur', blurEditor);
  listen('keydown', (event) => {
    lastSettledComp = undefined;
    if (!live || composing() || event.isComposing || event.getModifierState('AltGraph')) return;
    const primary = primaryModifier(event);
    if (!primary && (event.metaKey || event.ctrlKey)) return;
    const key = primary && /^Key[AZY]$/.test(event.code) ? event.code.slice(3) : event.key;
    const navigation = /^(Arrow|Page)/.test(key) || ['Home', 'End', 'Escape'].includes(key);
    if (proxy.readOnly && !navigation && !(primary && key.toLowerCase() === 'a')) return;
    if (edit((editor) => editor.key_down(key, primary, event.shiftKey, event.altKey))) event.preventDefault();
  });

  listen('compositionstart', () => {
    if (!live || proxy.readOnly || !proxyFocused || document.activeElement !== proxy) return;
    lastSettledComp = pendingInput = undefined;
    edit((editor) => {
      const ticket = editor.composition_start();
      activeComp = ticket ? {focusGen, txId: ++txId, ticket, lastMark: '', finalData: '', settled: false} : undefined;
    });
  });
  listen('compositionupdate', updateMark);
  listen('compositionend', (event) => {
    const tx = activeComp;
    if (!tx || tx.focusGen !== focusGen) return;
    settleComposition(event.data);
    if (activeComp === tx) activeComp = undefined;
  });
  listen('beforeinput', (event) => {
    if (!live || !proxyFocused || document.activeElement !== proxy) return;
    pendingInput = undefined;
    if (compositionInput(event)) {
      if (!composing() && event.cancelable) event.preventDefault();
      return;
    }
    if (proxy.readOnly) { event.preventDefault(); return; }
    const data = event.data ?? event.dataTransfer?.getData('text/plain');
    if (event.cancelable && (data != null || !event.inputType.startsWith('insert')) &&
        edit((editor) => editor.before_input(event.inputType, data ?? '', 0))) {
      event.preventDefault();
      return;
    }
    pendingInput = {data, focusGen, revision: mirror.doc_rev(), selection: mirror.selection_gen(), origin: mirrorOrigin};
  });
  listen('input', (event) => {
    if (!live) return;
    const pending = pendingInput;
    pendingInput = undefined;
    if (proxy.readOnly || document.activeElement !== proxy || !document.hasFocus() ||
        compositionInput(event) || !mirror || (pending && (pending.focusGen !== focusGen ||
          pending.revision !== mirror.doc_rev() || pending.selection !== mirror.selection_gen() || pending.origin !== mirrorOrigin))) {
      syncProxy();
      return;
    }
    edit((editor) => {
      checkSize(proxy.value);
      const [a, b] = liveSelection;
      const covered = Math.min(a, b) >= mirrorOrigin && Math.max(a, b) <= mirror.end_utf16();
      const kind = event.inputType;
      const data = event.data ?? pending?.data;
      if (!covered) {
        // The browser only knows the clipped selection. The authoritative edit is semantic.
        if (data == null && kind.startsWith('insert') && proxy.value === mirrorText) return;
        const inserted = data ?? selectedReplacement() ?? replacement(mirrorText, proxy.value)[2];
        return editor.mirror_input(mirror, kind, inserted, Math.min(a, b), Math.max(a, b));
      }
      const selected = selectedReplacement();
      if (selected != null && (proxy.value !== mirrorText || data != null)) {
        return editor.mirror_input(mirror, kind, selected, Math.min(a, b), Math.max(a, b));
      }
      if (proxy.value === mirrorText) return;
      const [start, end, inserted] = replacement(mirrorText, proxy.value);
      return editor.mirror_input(mirror, kind, inserted, mirrorOrigin + start, mirrorOrigin + end);
    });
  });
  listen('selectionchange', () => {
    if (!live || composing() || document.activeElement !== proxy || proxy.value !== mirrorText) return;
    const [anchor, head] = selectionOf(proxy);
    const [oldAnchor, oldHead] = mirrorSelection;
    if (anchor !== oldAnchor || head !== oldHead) {
      lastSettledComp = undefined;
      edit((editor) => editor.mirror_select(mirror, mirrorOrigin + anchor, mirrorOrigin + head));
    }
  });

  for (const type of ['copy', 'cut']) {
    listen(type, (event) => {
      if (!live || composing() || !event.clipboardData) return;
      const text = live.selected_text();
      if (!text) return;
      event.clipboardData.setData('text/plain', text);
      event.preventDefault();
      if (type === 'cut') lastSettledComp = undefined;
      if (type === 'cut' && !proxy.readOnly) edit((editor) => editor.before_input('deleteByCut', '', 0));
    });
  }
  listen('paste', (event) => {
    if (!live || composing() || !event.clipboardData) return;
    event.preventDefault();
    if (proxy.readOnly) return;
    lastSettledComp = undefined;
    const text = event.clipboardData.getData('text/plain');
    if (text) edit((editor) => { checkSize(text); return editor.before_input('insertFromPaste', text, 0); });
  });

}
bindProxy();

function selectFile(index) {
  current = index;
  files.forEach((button, i) => button.setAttribute('aria-pressed', i === index));
  viewer.hidden = !index;
  wrap.hidden = !!index;
  copy.disabled = false;
  copy.textContent = 'Copy';
  updateFooter();
  if (!index) {
    drawFallbackGutter();
    schedulePaint();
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
    else if (live) {
      proxy.focus({preventScroll: true});
      edit((editor) => editor.select_utf16(0, source.value.length));
    } else source.select();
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

export function jump({start, end, line, byteStart, byteEnd}) {
  selectFile(0);
  if (live) {
    if (activeComp || pendingInput) invalidateInput();
    lastSettledComp = undefined;
    proxy.focus({preventScroll: true});
    edit((editor) => editor.jump(byteStart, byteEnd, line));
    return;
  }
  source.focus({preventScroll: true});
  source.setSelectionRange(start, end ?? start);
  source.scrollTop = (line - 1) * parseFloat(getComputedStyle(source).lineHeight) - source.clientHeight / 3;
  syncGutter();
  updateFooter();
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
