import {primaryModifier, showError} from '../../assets/player.js';
import {companions, storyManifest} from '../../assets/stories.js';

const source = document.querySelector('#source');
const gutter = document.querySelector('#gutter');
const wrap = document.querySelector('.source-wrap');
let canvas = document.querySelector('#editor-canvas');
let proxy = document.querySelector('#editor-input');
const surface = document.querySelector('#editor-surface');
const useEditContext = typeof window.EditContext === 'function';
let activeHost = useEditContext ? surface : proxy;
let editContext;
let publishedCharBounds;
const charRectPool = [];
const charRects = [];
let selectionRect;
let compSeq = 0;
let proxyMirror;
let lastControlRect;
const lastSelBounds = new Float32Array(4);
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
let CpuPresenter;
let editorPresenter;
let backend;
let cachedWidth, cachedHeight;
let caretLeft, caretTop, caretHeight;
let footerLine, footerColumn;
let pendingPointer = null;
const pendingWheel = [0, 0];
const queuedScroll = new Float64Array(4);
let virtualScroll = null;
let revision;
let frame = 0;
let focusGen = 0;
let hostFocused = false;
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
let dragAbort;
let dragClient;
let dragCanvasOrigin;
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
    if (live) {
      const metrics = live.cursor_metrics();
      if (metrics[0] === footerLine && metrics[1] === footerColumn) return;
      footerLine = metrics[0];
      footerColumn = metrics[1];
      if (footerLine) position = `Ln ${footerLine}, Col ${footerColumn}`;
    } else {
      const prefix = source.value.slice(0, selectionOf(source)[1]);
      const lines = prefix.split('\n');
      position = 'Ln ' + lines.length + ', Col ' + (Array.from(lines.at(-1)).length + 1);
    }
  }
  if (!live || current) footerLine = footerColumn = undefined;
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
  canvas.hidden = !active;
  surface.hidden = !active || !useEditContext;
  proxy.hidden = !active || useEditContext;
}

function fallback(error) {
  const focused = document.activeElement === activeHost;
  const selection = source.hidden ? liveSelection : selectionOf(source);
  const instance = live;
  live = undefined;
  pendingPointer = null;
  pendingWheel.fill(0);
  virtualScroll = null;
  try { editorPresenter?.free(); } catch { /* WASM may have trapped. */ }
  editorPresenter = backend = undefined;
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

function cacheViewport({width, height}) {
  const clamp = (side) => Math.min(16384, Math.max(side, 1));
  cachedWidth = clamp(width);
  cachedHeight = clamp(height);
}

function flushPendingInput(discrete = false) {
  if (!live) return;
  const [dx, dy] = pendingWheel;
  const pos = pendingPointer;
  pendingWheel.fill(0);
  virtualScroll = null;
  pendingPointer = null;
  if (dx || dy) live.wheel(dx, dy);
  if (pos) live.pointer_move(...pos);
  else if (discrete && pointer !== undefined && (dx || dy)) live.sync_drag_selection();
}

// Canvas contexts are permanent. Keep the document, focus host and its IME session
// alive across backend changes, replacing only the drawing surface.
function installPresenter(kind, shared) {
  const next = editorPresenter ? canvas.cloneNode(false) : canvas;
  const renderer = kind === 'wgpu' ? shared.create_shared(next) : new CpuPresenter(next);
  if (next !== canvas) {
    const old = canvas;
    canvas = next;
    bindCanvas();
    old.replaceWith(next);
    lastControlRect = undefined;
    if (pointer !== undefined) {
      try { canvas.setPointerCapture(pointer); } catch { releasePointer(); }
    }
  }
  editorPresenter?.free();
  editorPresenter = renderer;
  backend = kind;
}

export function setEditorBackend(kind, shared) {
  if (!live || (kind === 'cpu' && backend === 'cpu')) return;
  try {
    if (kind === 'wgpu' && shared) {
      try { installPresenter('wgpu', shared); } catch (error) {
        if (error instanceof WebAssembly.RuntimeError) throw error;
        installPresenter('cpu');
      }
    } else installPresenter('cpu');
    schedulePaint();
  } catch (error) { reportEditorError(error); }
}

function reportEditorError(error) {
  if (error instanceof WebAssembly.RuntimeError) fallback(error);
  else showError(notice, error);
}

function presentEditor() {
  if (backend === 'wgpu') {
    try {
      editorPresenter.present_editor(live);
      return;
    } catch (error) {
      if (error instanceof WebAssembly.RuntimeError) throw error;
      installPresenter('cpu');
    }
  }
  try {
    editorPresenter.present_editor(live);
  } catch (error) {
    if (error instanceof WebAssembly.RuntimeError) throw error;
    editorPresenter.invalidate();
    editorPresenter.present_editor(live);
  }
}

function paint() {
  if (!live || current) return;
  try {
    flushPendingInput();
    live.resize(cachedWidth, cachedHeight, window.devicePixelRatio || 1);
    live.set_theme(darkTheme());
    const repainted = live.prepare();
    try {
      presentEditor();
    } catch (error) {
      if (!(error instanceof WebAssembly.RuntimeError)) liveSelection = live.selection_utf16();
      fallback(error);
      return;
    }
    if (repainted && pointer !== undefined) updateFooter();
    if (live.wake_pending() || editorPresenter.needs_retry?.()) schedulePaint();
    if (document.activeElement === activeHost) {
      if (!composing() && pointer === undefined && (!mirror || !live.mirror_is_current(mirror))) {
        syncProxy();
        if (useEditContext) return;
      }
      syncInputBounds();
    }
  } catch (error) { reportEditorError(error); }
}

function schedulePaint() {
  if (!live || current || frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    paint();
  });
}

function setRect(rect, x, y, width, height) {
  rect.x = x;
  rect.y = y;
  rect.width = width;
  rect.height = height;
  return rect;
}

function syncInputBounds() {
  if (!live || document.activeElement !== activeHost) return;
  if (!useEditContext) {
    const [x, y, height] = live.caret_position();
    const left = Math.round(Math.max(0, Math.min(x, cachedWidth - 1)));
    const top = Math.round(Math.max(0, Math.min(y, cachedHeight - 1)));
    if (left !== caretLeft) proxy.style.left = (caretLeft = left) + 'px';
    if (top !== caretTop) proxy.style.top = (caretTop = top) + 'px';
    if (height !== caretHeight) proxy.style.height = (caretHeight = height) + 'px';
    return;
  }
  const bounds = live.selection_bounds();
  const changed = bounds[0] !== lastSelBounds[0] || bounds[1] !== lastSelBounds[1] ||
    bounds[2] !== lastSelBounds[2] || bounds[3] !== lastSelBounds[3];
  const {left, top, width, height} = canvas.getBoundingClientRect();
  const moved = !lastControlRect || left !== lastControlRect.left || top !== lastControlRect.top ||
    width !== lastControlRect.width || height !== lastControlRect.height;
  if (moved) {
    lastControlRect = new DOMRect(left, top, width, height);
    editContext.updateControlBounds(lastControlRect);
  }
  if (changed || moved) {
    lastSelBounds.set(bounds);
    const [x, y, w, h] = bounds;
    // A CSS resize can precede the next prepared frame. Clip its old ink to
    // the new canvas until paint publishes the new layout.
    const visibleWidth = Math.min(w, width - x);
    const visibleHeight = Math.min(h, height - y);
    selectionRect ??= new DOMRect();
    editContext.updateSelectionBounds(visibleWidth > 0 && visibleHeight > 0
      ? setRect(selectionRect, left + x, top + y, visibleWidth, visibleHeight)
      : setRect(selectionRect, left, top, 0, 0));
  }
  if (publishedCharBounds?.context === editContext) {
    const geometry = characterGeometry(lastControlRect);
    if (geometry.some((value, i) => value !== publishedCharBounds.geometry[i])) {
      publishCharacterBounds(editContext, publishedCharBounds.start, publishedCharBounds.end, geometry);
    }
  }
}

// Let the same browser text layout that shapes the textarea locate its active end.
function alignProxyScroll(head) {
  if (!proxyMirror) {
    const box = document.createElement('div');
    box.className = 'editor-proxy-mirror';
    box.setAttribute('aria-hidden', 'true');
    const prefix = document.createTextNode('');
    const marker = document.createElement('span');
    marker.textContent = '\u200b';
    const suffix = document.createTextNode('');
    box.append(prefix, marker, suffix);
    proxy.parentElement.append(box);
    proxyMirror = {box, prefix, marker, suffix};
  }
  const {box, prefix, marker, suffix} = proxyMirror;
  const style = getComputedStyle(proxy);
  box.dir = proxy.dir || style.direction;
  box.style.font = style.font;
  box.style.lineHeight = style.lineHeight;
  box.style.tabSize = style.tabSize;
  const lineEnd = mirrorText.indexOf('\n', head);
  prefix.data = mirrorText.slice(0, head);
  suffix.data = mirrorText.slice(head, lineEnd < 0 ? mirrorText.length : lineEnd);
  const left = marker.offsetLeft || 0;
  proxy.scrollLeft = box.dir === 'rtl' || style.direction === 'rtl' ? Math.min(0, left) : Math.max(0, left);
  proxy.scrollTop = Math.max(0, marker.offsetTop || 0);
}

function syncProxy() {
  if (composing() || pointer !== undefined) return;
  const next = live.dom_mirror();
  mirror?.free();
  mirror = next;
  const previousText = mirrorText;
  mirrorText = mirror.text();
  mirrorOrigin = mirror.origin_utf16();
  mirrorSelection = mirror.selection();
  liveSelection = mirror.absolute_selection();
  if (useEditContext) {
    const clamp = n => Math.max(0, Math.min(n, mirrorText.length));
    const anchor = clamp(mirrorSelection[0]);
    const head = clamp(mirrorSelection[1]);
    const text = editContext.text;
    if (text !== mirrorText || previousText !== mirrorText) publishedCharBounds = undefined;
    if (text !== mirrorText) editContext.updateText(0, text.length, mirrorText);
    if (editContext.selectionStart !== anchor || editContext.selectionEnd !== head) editContext.updateSelection(anchor, head);
    syncInputBounds();
    return;
  }
  if (proxy.value !== mirrorText) proxy.value = mirrorText;
  if (document.activeElement === activeHost) {
    const [anchor, head] = mirrorSelection;
    const [oldAnchor, oldHead] = selectionOf(proxy);
    if (anchor !== oldAnchor || head !== oldHead) select(proxy, anchor, head);
    alignProxyScroll(head);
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
  try { syncLive(); } catch (error) { reportEditorError(error); }
  return handled;
}

export function mountEditor(wasm, monoBytes) {
  if (!wasm.PlaygroundEditor) return;
  try {
    CpuPresenter = wasm.CpuPresenter;
    installPresenter('cpu');
    const focused = document.activeElement === source;
    liveSelection = selectionOf(source);
    setLiveVisibility(true);
    cacheViewport(canvas.parentElement.getBoundingClientRect());
    live = new wasm.PlaygroundEditor(cachedWidth, cachedHeight, window.devicePixelRatio || 1, darkTheme());
    live.register_font(monoBytes);
    live.set_source(source.value);
    live.select_utf16(...liveSelection);
    live.set_diagnostics(spans);
    live.set_focused(focused);
    revision = live.revision();
    if (focused) activeHost.focus({preventScroll: true});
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
      releasePointer();
      invalidateInput();
      lastClick = null;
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
  surface.setAttribute('aria-readonly', String(locked));
  if (locked && live && composing()) {
    invalidateInput();
    syncLive();
  }
  updateFooter();
}

export function setDiagnostics(bytePairs = [], lines = new Set()) {
  spans = Uint32Array.from(bytePairs);
  errorLines = lines;
  if (live) {
    try {
      live.set_diagnostics(spans);
      if (live.dirty()) schedulePaint();
    } catch (error) { reportEditorError(error); }
  } else drawFallbackGutter();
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
new ResizeObserver(([entry]) => {
  flushPendingInput();
  cacheViewport(entry.contentRect);
  live?.resize(cachedWidth, cachedHeight, window.devicePixelRatio || 1);
  syncGutter();
  syncInputBounds();
  schedulePaint();
}).observe(canvas.parentElement);
new MutationObserver(schedulePaint).observe(document.documentElement, {attributes: true, attributeFilter: ['data-theme']});

if (useEditContext) {
  // A reflow above the editor can move the canvas without resizing it.
  const layout = new ResizeObserver(() => syncInputBounds());
  for (const element of [document.querySelector('.player-toolbar'), canvas.closest?.('.workbench-grid, main')]) {
    if (element) layout.observe(element, {box: 'border-box'});
  }
  window.addEventListener('scroll', () => syncInputBounds(), {capture: true, passive: true});
  window.addEventListener('resize', () => syncInputBounds());
}

function watchDpr() {
  const query = matchMedia('(resolution: ' + (window.devicePixelRatio || 1) + 'dppx)');
  query.addEventListener('change', () => { schedulePaint(); watchDpr(); }, {once: true});
}
watchDpr();

function pointerPosition(event) {
  const rect = canvas.getBoundingClientRect();
  if (event.pointerType !== 'touch') dragCanvasOrigin = [rect.left, rect.top];
  return [event.clientX - rect.left, event.clientY - rect.top];
}

function releasePointer(refresh = true) {
  dragAbort?.abort();
  dragAbort = dragClient = dragCanvasOrigin = undefined;
  flushPendingInput();
  const id = pointer;
  const dragging = !touch;
  pointer = touch = undefined;
  if (id === undefined) return;
  if (canvas.hasPointerCapture(id)) canvas.releasePointerCapture(id);
  if (live && dragging) {
    live.pointer_up();
    if (refresh) {
      syncProxy();
      updateFooter();
    }
  }
}

function placeCaret(event) {
  if (composing()) activeHost.blur();
  lastSettledComp = undefined;
  activeHost.focus({preventScroll: true});
  const [left, top] = pointerPosition(event);
  const nearby = lastClick && event.timeStamp - lastClick.time < 400 &&
    Math.hypot(lastClick.left - left, lastClick.top - top) < 5;
  const clicks = nearby ? lastClick.clicks % 3 + 1 : 1;
  lastClick = {time: event.timeStamp, left, top, clicks};
  return edit((editor) => editor.pointer_down(left, top, clicks, event.shiftKey, primaryModifier(event), event.altKey));
}

function queueWheel(dx, dy, touchPan = false) {
  if ((!dx && !dy) || !Number.isFinite(dx) || !Number.isFinite(dy)) return [0, 0, 0, 0];
  // The WASM scroll buffer is reused by viewport notifications between wheel events.
  const state = virtualScroll ?? live.scroll_state();
  const [x, y, maxX, maxY] = state;
  const nextX = Math.max(0, Math.min(maxX, x + dx));
  const nextY = Math.max(0, Math.min(maxY, y + dy));
  const consumedX = nextX - x;
  const consumedY = nextY - y;
  // Native wheel chaining is all-or-nothing. Leave incidental drift to the
  // browser when the dominant axis cannot travel. Touch chains per axis.
  const primary = Math.abs(dy) >= Math.abs(dx) ? consumedY : consumedX;
  if ((!touchPan && !primary) || (!consumedX && !consumedY)) return [0, 0, dx, dy];
  if (!virtualScroll) queuedScroll.set(state);
  virtualScroll = queuedScroll;
  virtualScroll[0] = nextX;
  virtualScroll[1] = nextY;
  pendingWheel[0] += consumedX;
  pendingWheel[1] += consumedY;
  schedulePaint();
  return [consumedX, consumedY, dx - consumedX, dy - consumedY];
}

function bindCanvas() {
  canvas.addEventListener('contextlost', (event) => {
    if (event.currentTarget !== canvas) return;
    // Canvas2D restores automatically unless the loss event is canceled.
    editorPresenter?.invalidate?.();
  });
  canvas.addEventListener('contextrestored', (event) => {
    if (event.currentTarget !== canvas) return;
    editorPresenter?.invalidate?.();
    schedulePaint();
  });
  canvas.addEventListener('pointerdown', (event) => {
    if (!live || !event.isPrimary || event.button !== 0 || pointer !== undefined) return;
    flushPendingInput();
    event.preventDefault();
    if (event.pointerType === 'touch') {
      touch = {x: event.clientX, y: event.clientY, panning: false};
    } else if (!placeCaret(event) || !live) return;
    pointer = event.pointerId;
    if (!touch) startDragListeners(event);
    try { canvas.setPointerCapture(pointer); } catch { /* The pointer may already be up. */ }
  });
  canvas.addEventListener('pointermove', (event) => {
    if (event.currentTarget !== canvas || pointer !== event.pointerId) return;
    if (!touch) {
      dragClient = [event.clientX, event.clientY];
      pendingPointer = pointerPosition(event);
      schedulePaint();
      return;
    }
    const dx = event.clientX - touch.x;
    const dy = event.clientY - touch.y;
    if (!touch.panning && Math.hypot(dx, dy) < 6) return;
    touch.panning = true;
    touch.x = event.clientX;
    touch.y = event.clientY;
    // Native panning would cancel the pointer stream. Chain at the editor edge.
    const [, , left, top] = queueWheel(-dx, -dy, true);
    if (left || top) window.scrollBy({left, top, behavior: 'instant'});
  });
  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
    canvas.addEventListener(type, (event) => {
      if (event.currentTarget !== canvas || pointer !== event.pointerId) return;
      const tap = type === 'pointerup' && touch && !touch.panning;
      releasePointer();
      if (tap && placeCaret(event)) live?.pointer_up();
    });
  }
  canvas.addEventListener('wheel', event => {
    if (!dragAbort) onWheel(event);
  }, {passive: false});
}
bindCanvas();

function onWheel(event) {
  if (!live || event.ctrlKey || event.metaKey) return;
  const scale = event.deltaMode === 1 ? 22 : event.deltaMode === 2 ? cachedHeight : 1;
  const dx = event.shiftKey && !event.deltaX ? event.deltaY : event.deltaX;
  const dy = event.shiftKey && !event.deltaX ? 0 : event.deltaY;
  const [consumedX, consumedY] = queueWheel(dx * scale, dy * scale);
  if (!consumedX && !consumedY) return false;
  event.preventDefault();
  return true;
}

function startDragListeners(press) {
  dragClient = [press.clientX, press.clientY];
  dragAbort = new AbortController();
  const {signal} = dragAbort;
  const onWindowPointerEnd = event => {
    if (pointer === event.pointerId) releasePointer();
  };
  window.addEventListener('wheel', event => {
    if (onWheel(event)) event.stopPropagation();
  }, {capture: true, passive: false, signal});
  window.addEventListener('scroll', () => {
    const {left, top} = canvas.getBoundingClientRect();
    if (left === dragCanvasOrigin[0] && top === dragCanvasOrigin[1]) return;
    dragCanvasOrigin = [left, top];
    pendingPointer = [dragClient[0] - left, dragClient[1] - top];
    schedulePaint();
  }, {capture: true, passive: true, signal});
  window.addEventListener('pointerup', onWindowPointerEnd, {capture: true, signal});
  window.addEventListener('pointercancel', onWindowPointerEnd, {capture: true, signal});
}

function focusEditor() {
  if (document.activeElement !== activeHost || hostFocused || !document.hasFocus()) return;
  hostFocused = true;
  lastControlRect = undefined;
  focusGen++;
  lastSettledComp = undefined;
  edit((editor) => editor.set_focused(true));
  // WebKit can restore the textarea's old selection after dispatching focus.
  queueMicrotask(() => {
    if (live && document.activeElement === activeHost) syncProxy();
  });
}

function blurEditor() {
  hostFocused = false;
  releasePointer();
  lastClick = null;
  invalidateInput();
  edit((editor) => editor.set_focused(false));
}

function invalidateInput() {
  publishedCharBounds = undefined;
  focusGen++;
  const interrupted = activeComp || pendingInput;
  activeComp = lastSettledComp = pendingInput = undefined;
  mirror?.free();
  mirror = undefined;
  if (interrupted && live) {
    live.set_focused(false);
    if (useEditContext) {
      bindEditContext();
      if (hostFocused) live.set_focused(true);
      return;
    }
    // CompositionEvent has no transaction identifier. Give an interrupted IME a
    // distinct event target so its queued end cannot consume the next ticket.
    const old = proxy;
    const restoreFocus = document.activeElement === old;
    hostFocused = false;
    activeHost = proxy = old.cloneNode(false);
    caretLeft = caretTop = caretHeight = undefined;
    old.replaceWith(proxy);
    bindHost();
    if (restoreFocus) activeHost.focus({preventScroll: true});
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
    // This event is itself the trailing commit: either the browser finishes
    // via `input`, or `beforeinput` is canceled so no `input` follows.
    if (event.type === 'input' || (!composing() && event.cancelable)) lastSettledComp = undefined;
    return true;
  }
  if (inputType === 'insertCompositionText' && data != null) updateMark(event);
  if (composing() || event.isComposing || inputType?.includes('Composition')) return true;
  if (inputType === 'insertText' && lastSettledComp?.focusGen === focusGen &&
      lastSettledComp.txId === txId && data === lastSettledComp.finalData) {
    if (event.type === 'input') {
      lastSettledComp = undefined;
      return true;
    }
    if (!lastSettledComp.dedupedBeforeInput) {
      lastSettledComp.dedupedBeforeInput = true;
      return true;
    }
  }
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

// A minimal diff cannot locate a deletion inside a run of equal characters.
// Match the splice at the observed caret before dispatching to every cursor.
function adjacentDeletion(kind) {
  if (!/^delete(Content|Word)(Backward|Forward)$/.test(kind)) return false;
  const [anchor, head] = mirrorSelection;
  const count = mirrorText.length - proxy.value.length;
  if (anchor !== head || count <= 0 || proxy.selectionStart !== proxy.selectionEnd) return false;
  const start = kind.endsWith('Backward') ? head - count : head;
  return start >= 0 && start + count <= mirrorText.length && proxy.selectionStart === start &&
    proxy.value === mirrorText.slice(0, start) + mirrorText.slice(start + count);
}

function observedReplacement(data) {
  const after = proxy.value;
  const head = proxy.selectionStart;
  if (head === proxy.selectionEnd) {
    const end = head + mirrorText.length - after.length;
    const start = head - (data?.length ?? Math.max(0, after.length - mirrorText.length));
    if (start >= 0 && start <= end && end <= mirrorText.length &&
        (data == null || after.slice(start, head) === data) &&
        mirrorText.slice(0, start) === after.slice(0, start) && mirrorText.slice(end) === after.slice(head)) {
      return [start, end, after.slice(start, head)];
    }
  }
  return replacement(mirrorText, after);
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

function bindHost() {
  const listen = (type, handler) => activeHost.addEventListener(type, (event) => {
    if (event.currentTarget !== activeHost) return;
    const editingKey = type === 'keydown' && (event.key.length === 1 ||
      ['Backspace', 'Delete', 'Enter', 'Tab', 'Dead'].includes(event.key));
    const dragInput = type === 'input' && pointer !== undefined && !touch;
    if (type === 'input' && pointer !== undefined) {
      // Keep the browser's already-mutated field intact until the handler reads it.
      releasePointer(false);
    } else if (pointer !== undefined && (editingKey || ['compositionstart', 'beforeinput', 'paste', 'cut'].includes(type))) {
      releasePointer();
    } else if (type !== 'selectionchange') flushPendingInput(true);
    handler(event, dragInput);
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
    if (source.readOnly && !navigation && !(primary && key.toLowerCase() === 'a')) return;
    if (edit((editor) => editor.key_down(key, primary, event.shiftKey, event.altKey))) event.preventDefault();
  });

  for (const type of ['copy', 'cut']) {
    listen(type, (event) => {
      if (!live || composing() || !event.clipboardData) return;
      const text = live.selected_text();
      if (!text) return;
      event.clipboardData.setData('text/plain', text);
      event.preventDefault();
      if (type === 'cut') lastSettledComp = undefined;
      if (type === 'cut' && !source.readOnly) edit((editor) => editor.before_input('deleteByCut', '', 0));
    });
  }
  listen('paste', (event) => {
    if (!live || composing() || !event.clipboardData) return;
    event.preventDefault();
    if (source.readOnly) return;
    lastSettledComp = undefined;
    const text = event.clipboardData.getData('text/plain');
    if (text) edit((editor) => { checkSize(text); return editor.before_input('insertFromPaste', text, 0); });
  });
  if (!useEditContext) bindProxy(listen);
}

// Both hosts freeze their excerpt during capture. Only compare revisions here:
// the viewport and directed selection can both change before release.
function withDragMirror(editor, apply) {
  const final = editor.dom_mirror();
  try {
    if (final.doc_rev() !== mirror.doc_rev()) return false;
    return apply(final);
  } finally { final.free(); }
}

function replaceDragSelection(editor, kind, text) {
  return withDragMirror(editor, final => {
    const [a, b] = final.selection();
    const origin = final.origin_utf16();
    return editor.mirror_input(final, kind, text, origin + Math.min(a, b), origin + Math.max(a, b));
  });
}

const noClauses = new Uint32Array();
const underlinePatterns = {solid: 0, dotted: 1, dashed: 2, wavy: 3};
const maxPreeditClauses = 64;

// A textupdate arrives after the native splice. Restore the last accepted
// excerpt and selection so a retry can still use the same ticket.
function restoreMark(tx) {
  if (editContext.text !== tx.contextText) {
    editContext.updateText(0, editContext.text.length, tx.contextText);
    publishedCharBounds = undefined;
  }
  if (tx.hasUpdate) editContext.updateSelection(tx.ctxBase + tx.start, tx.ctxBase + tx.end);
  else editContext.updateSelection(...tx.initialMirrorSel);
}

function rejectMark(tx) {
  tx.rejected = true;
  restoreMark(tx);
}

function applyMark(tx, candidate) {
  edit(editor => {
    const {lastMark, start, end, clauses, docReplaceStart, docReplaceEnd} = candidate;
    try {
      const ticket = editor.composition_update_formatted(tx.ticket, lastMark, start, end, clauses,
        docReplaceStart, docReplaceEnd);
      if (ticket) {
        if (lastMark !== tx.lastMark || docReplaceStart !== tx.docReplaceStart || docReplaceEnd !== tx.docReplaceEnd ||
            candidate.ctxBase !== tx.ctxBase || candidate.ctxOrigEnd !== tx.ctxOrigEnd) compSeq++;
        Object.assign(tx, candidate, {ticket});
        return;
      }
      activeComp = publishedCharBounds = undefined;
    } catch (error) {
      rejectMark(tx);
      throw error;
    }
  });
}

function validBoundary(value, pos) {
  return Number.isInteger(pos) && pos >= 0 && pos <= value.length &&
    (value.charCodeAt(pos) & 0xfc00) !== 0xdc00 && !(value[pos - 1] === '\r' && value[pos] === '\n');
}

// In Unicode mode a valid pair is one non-surrogate code point.
const wellFormed = value => !/[\ud800-\udfff]/u.test(value);

function updateComposition(context, event) {
  const tx = activeComp;
  const {updateRangeStart: from, updateRangeEnd: to, text, selectionStart, selectionEnd} = event;
  const before = tx.contextText;
  const after = context.text;
  const oldEnd = tx.ctxBase + tx.lastMark.length;
  if (from === to && text === '') {
    // Selection notifications can name an unrelated dummy splice (often 0..0).
    if (tx.rejected || !tx.hasUpdate || after !== before ||
        Math.min(selectionStart, selectionEnd) < tx.ctxBase || Math.max(selectionStart, selectionEnd) > oldEnd ||
        !validBoundary(before, selectionStart) || !validBoundary(before, selectionEnd)) return restoreMark(tx);
    return applyMark(tx, {...tx, start: selectionStart - tx.ctxBase, end: selectionEnd - tx.ctxBase});
  }
  // Only the first splice can reconvert an arbitrary committed range.
  const first = !tx.hasUpdate;
  if (!first && (to < tx.ctxBase || from > oldEnd)) return rejectMark(tx);
  if (from > to || !validBoundary(before, from) || !validBoundary(before, to) || !wellFormed(text) ||
      !validBoundary(after, selectionStart) || !validBoundary(after, selectionEnd) ||
      after !== before.slice(0, from) + text + before.slice(to)) return rejectMark(tx);

  // The native splice consumes part of the original excerpt. Keep that span
  // independent of the committed target, which can hide additional text on
  // either side of a collapsed placeholder for a truncated selection.
  const ctxOrigStart = first ? from : Math.min(tx.ctxOrigStart, from);
  const ctxOrigEnd = first ? to : tx.ctxOrigEnd + Math.max(0, to - oldEnd);
  if (ctxOrigEnd > tx.initialMirrorLen) return rejectMark(tx);
  const ctxBase = ctxOrigStart;
  const [a, b] = tx.initialMirrorSel;
  const placeholder = first && !tx.covered && from === Math.min(a, b) && to === Math.max(a, b);
  let docReplaceStart = tx.origin + ctxOrigStart;
  let docReplaceEnd = tx.origin + ctxOrigEnd;
  if (placeholder) {
    docReplaceStart = tx.docReplaceStart;
    docReplaceEnd = tx.docReplaceEnd;
  } else if (!first) {
    docReplaceStart = Math.min(tx.docReplaceStart, docReplaceStart);
    docReplaceEnd = Math.max(tx.docReplaceEnd, docReplaceEnd);
  }
  const markEnd = after.length - (tx.initialMirrorLen - ctxOrigEnd);
  const lastMark = after.slice(ctxBase, markEnd);
  if (!wellFormed(lastMark)) return rejectMark(tx);
  const relative = n => Math.max(0, Math.min(lastMark.length, n - ctxBase));
  let normalizedOffsets;
  if (lastMark.includes('\r\n') && lastMark.length <= maxSourceBytes) {
    normalizedOffsets = new Uint32Array(lastMark.length + 1);
    for (let i = 0; i < lastMark.length; i++) {
      const pair = lastMark[i] === '\r' && lastMark[i + 1] === '\n';
      normalizedOffsets[i + 1] = normalizedOffsets[i] + Number(!pair);
    }
  }
  const displayOrigin = tx.origin + (normalizedOffsets?.[lastMark.length] ?? lastMark.length) -
    (docReplaceEnd - docReplaceStart);
  applyMark(tx, {contextText: after, normalizedOffsets, ctxBase, ctxOrigStart, ctxOrigEnd, displayOrigin,
    docReplaceStart, docReplaceEnd, hasUpdate: true, rejected: false, lastMark,
    start: relative(event.selectionStart), end: relative(event.selectionEnd),
    clauses: lastMark === tx.lastMark ? tx.clauses : noClauses});
}

function editContextToDisplayUtf16(offset) {
  const tx = activeComp;
  if (!tx) return mirrorOrigin + offset;
  const relative = offset - tx.ctxBase;
  if (relative >= 0 && relative < tx.lastMark.length) {
    return tx.docReplaceStart + (tx.normalizedOffsets?.[relative] ?? relative);
  }
  const local = relative < 0 ? offset : tx.ctxOrigEnd + relative - tx.lastMark.length;
  const original = tx.origin + local;
  if (original < tx.docReplaceStart) return original;
  if (original < tx.docReplaceEnd) return undefined;
  return tx.displayOrigin + local;
}

function characterGeometry({left, top, width, height}) {
  const [scrollX, scrollY] = live.scroll_state();
  return [left, top, width, height, scrollX, scrollY, revision, compSeq, mirrorOrigin, window.devicePixelRatio];
}

function publishCharacterBounds(context, rangeStart, rangeEnd, geometry = characterGeometry(canvas.getBoundingClientRect())) {
  const length = context.text.length;
  const start = Math.max(0, Math.min(rangeStart, length));
  const end = Math.max(start, Math.min(rangeEnd, length));
  const [left, top, width, height] = geometry;
  // EditContext consumes a snapshot. Keep the high-water pool separate from
  // the submitted sequence so shorter requests don't discard reusable rects.
  charRects.length = end - start;
  const base = activeComp?.ctxBase;
  const markEnd = base === undefined ? undefined : base + activeComp.lastMark.length;
  for (let from = start; from < end;) {
    let to = Math.min(end, from + 128);
    if (from < base) to = Math.min(to, base);
    else if (from < markEnd) to = Math.min(to, markEnd);
    let first, last;
    for (let pos = from; pos < to; pos++) {
      const display = editContextToDisplayUtf16(pos);
      if (display === undefined) continue;
      first ??= display;
      last = display;
    }
    const bounds = first === undefined ? undefined : live.character_bounds(first, last + 1);
    for (let pos = from; pos < to; pos++) {
      const index = pos - start;
      const rect = charRectPool[index] ??= new DOMRect();
      charRects[index] = rect;
      const display = editContextToDisplayUtf16(pos);
      if (display === undefined) {
        setRect(rect, 0, 0, 0, 0);
        continue;
      }
      const i = (display - first) * 4;
      const x = Math.max(0, bounds[i]);
      const y = Math.max(0, bounds[i + 1]);
      const right = Math.min(width, bounds[i] + bounds[i + 2]);
      const bottom = Math.min(height, bounds[i + 1] + bounds[i + 3]);
      if (right > x && bottom > y) setRect(rect, left + x, top + y, right - x, bottom - y);
      else setRect(rect, 0, 0, 0, 0);
    }
    from = to;
  }
  publishedCharBounds = {context, start, end, geometry};
  context.updateCharacterBounds(start, charRects);
}

function bindEditContext() {
  const context = new window.EditContext({text: '', selectionStart: 0, selectionEnd: 0});
  editContext = context;
  lastControlRect = undefined;
  surface.editContext = context;
  // Queued notifications on a retired context must never consume a fresh ticket.
  const listen = (type, handler) => context.addEventListener(type, (event) => {
    if (context !== editContext || !live || !hostFocused || document.activeElement !== surface) return;
    handler(event);
  });
  listen('compositionstart', () => {
    if (source.readOnly || composing()) return;
    if (pointer !== undefined) releasePointer();
    flushPendingInput(true);
    if (!mirror) syncProxy();
    edit((editor) => {
      const ticket = editor.composition_start();
      if (!ticket) return;
      const docReplaceStart = Math.min(...liveSelection), docReplaceEnd = Math.max(...liveSelection);
      const ctxBase = Math.min(...mirrorSelection);
      // The display already hides the selection, but the native excerpt still
      // contains all its original characters until the first real splice.
      compSeq++;
      activeComp = {focusGen, txId: ++txId, ticket, settled: false,
        origin: mirrorOrigin, initialMirrorLen: mirrorText.length, contextText: mirrorText,
        initialMirrorSel: [...mirrorSelection],
        covered: docReplaceStart >= mirrorOrigin && docReplaceEnd <= mirrorOrigin + mirrorText.length,
        docReplaceStart, docReplaceEnd, displayOrigin: mirrorOrigin - (docReplaceEnd - docReplaceStart),
        ctxBase, ctxOrigStart: ctxBase, ctxOrigEnd: ctxBase, hasUpdate: false, rejected: false,
        lastMark: '', start: 0, end: 0, clauses: noClauses};
    });
  });
  listen('textupdate', event => {
    const dragging = pointer !== undefined && !touch;
    if (pointer !== undefined) releasePointer(false);
    flushPendingInput(true);
    if (source.readOnly) { syncProxy(); return; }
    if (composing()) return updateComposition(context, event);
    if (!mirror || !wellFormed(event.text)) { syncProxy(); return; }
    const {updateRangeStart: from, updateRangeEnd: to, text, selectionStart, selectionEnd} = event;
    edit(editor => {
      checkSize(text);
      if (!dragging) return editor.edit_context_update(mirror, from, to, text, selectionStart, selectionEnd);
      return withDragMirror(editor, final => {
        // The dummy splice may lie outside the new window. Only the directed
        // selection in the frozen excerpt carries meaning for this event.
        if (from === to && !text) {
          if (!validBoundary(mirrorText, selectionStart) || !validBoundary(mirrorText, selectionEnd)) return false;
          return editor.select_utf16(mirrorOrigin + selectionStart, mirrorOrigin + selectionEnd);
        }
        if (from !== Math.min(...mirrorSelection) || to !== Math.max(...mirrorSelection)) {
          const shift = mirrorOrigin - final.origin_utf16();
          return editor.edit_context_update(final, from + shift, to + shift, text,
            selectionStart + shift, selectionEnd + shift);
        }
        const [a, b] = final.selection();
        const offset = Math.min(a, b) - from;
        return editor.edit_context_update(final, Math.min(a, b), Math.max(a, b), text,
          selectionStart + offset, selectionEnd + offset);
      });
    });
  });
  listen('textformatupdate', event => {
    const tx = activeComp;
    if (!tx?.hasUpdate) return;
    const clauses = [];
    const seen = new Set();
    for (const format of event.getTextFormats()) {
      const start = Math.max(0, format.rangeStart - tx.ctxBase);
      const end = Math.min(tx.lastMark.length, format.rangeEnd - tx.ctxBase);
      const {underlineStyle, underlineThickness} = format;
      if (start >= end || !validBoundary(tx.lastMark, start) || !validBoundary(tx.lastMark, end) ||
          !Object.hasOwn(underlinePatterns, underlineStyle) ||
          (underlineThickness !== 'thin' && underlineThickness !== 'thick')) continue;
      const clause = [start, end, underlinePatterns[underlineStyle], Number(underlineThickness === 'thick')];
      const key = clause.join();
      if (seen.has(key)) continue;
      seen.add(key);
      clauses.push(...clause);
      if (seen.size === maxPreeditClauses) break;
    }
    applyMark(tx, {...tx, clauses: Uint32Array.from(clauses)});
  });
  listen('characterboundsupdate', ({rangeStart, rangeEnd}) => publishCharacterBounds(context, rangeStart, rangeEnd));
  listen('compositionend', event => {
    publishedCharBounds = undefined;
    if (!composing()) return;
    const tx = activeComp;
    activeComp = undefined;
    const data = event.data ?? tx.lastMark;
    edit(editor => editor.composition_end(tx.ticket, tx.rejected || !wellFormed(data) ? '' : data));
  });
}

function bindProxy(listen) {
  listen('compositionstart', () => {
    if (!live || proxy.readOnly || !hostFocused || document.activeElement !== activeHost) return;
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
    if (!live || !hostFocused || document.activeElement !== activeHost) return;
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
    if (!mirror || !live.mirror_is_current(mirror)) syncProxy();
    pendingInput = {data, kind: event.inputType, focusGen, revision: mirror.doc_rev(),
      selection: mirror.selection_gen(), origin: mirrorOrigin};
  });
  listen('input', (event, dragInput) => {
    if (!live) return;
    const pending = pendingInput;
    pendingInput = undefined;
    if (proxy.readOnly || document.activeElement !== activeHost || !document.hasFocus() ||
        compositionInput(event) || !mirror || (pending && (pending.focusGen !== focusGen ||
          pending.revision !== mirror.doc_rev() || pending.selection !== mirror.selection_gen() || pending.origin !== mirrorOrigin))) {
      syncProxy();
      return;
    }
    edit((editor) => {
      checkSize(proxy.value);
      const [a, b] = mirrorSelection;
      const kind = event.inputType || pending?.kind || '';
      const data = event.data ?? pending?.data;
      const applySelection = inserted => dragInput ? replaceDragSelection(editor, kind, inserted) :
        editor.mirror_input(mirror, kind, inserted, mirrorOrigin + Math.min(a, b), mirrorOrigin + Math.max(a, b));
      const covered = Math.min(...liveSelection) >= mirrorOrigin &&
        Math.max(...liveSelection) <= mirrorOrigin + mirrorText.length;
      if (!covered && /^(delete(Content|Word)(Backward|Forward)|deleteByCut|insertLineBreak|insertParagraph)$/.test(kind)) {
        // The published placeholder routes through before_input after mirror
        // validation, even when a forward delete leaves the excerpt unchanged.
        return applySelection('');
      }
      if (proxy.value === mirrorText) {
        if (kind === 'insertText' && data && a !== b && proxy.selectionStart === proxy.selectionEnd &&
            proxy.selectionEnd === Math.max(a, b) && data === mirrorText.slice(Math.min(a, b), Math.max(a, b))) {
          return applySelection(data);
        }
        return;
      }
      const selected = selectedReplacement();
      if (!covered || kind === 'insertReplacementText') {
        // A repeated suffix can be explained by several splices. Require
        // explicit typing/paste intent before targeting a hidden selection.
        const literal = pending?.data ?? data;
        if ((kind === 'insertText' || kind === 'insertFromPaste') && selected && selected === literal &&
            (event.data == null || event.data === selected) && proxy.selectionStart === proxy.selectionEnd &&
            proxy.selectionEnd === Math.min(a, b) + selected.length) return applySelection(selected);
        const [start, end, inserted] = observedReplacement(literal);
        if (dragInput && kind === 'insertReplacementText') {
          return withDragMirror(editor, () => editor.replace_utf16(mirrorOrigin + start, mirrorOrigin + end, inserted));
        }
        return editor.mirror_input(mirror, 'insertReplacementText', inserted, mirrorOrigin + start, mirrorOrigin + end);
      }
      if (adjacentDeletion(kind)) return applySelection('');
      if (selected != null) return applySelection(selected);
      const [start, end, inserted] = replacement(mirrorText, proxy.value);
      return editor.mirror_input(mirror, kind, inserted, mirrorOrigin + start, mirrorOrigin + end);
    });
  });
  listen('selectionchange', () => {
    if (!live || pointer !== undefined || composing() || document.activeElement !== activeHost || proxy.value !== mirrorText) return;
    const [anchor, head] = selectionOf(proxy);
    const [oldAnchor, oldHead] = mirrorSelection;
    if (anchor !== oldAnchor || head !== oldHead) {
      lastSettledComp = undefined;
      edit((editor) => editor.mirror_select(mirror, mirrorOrigin + anchor, mirrorOrigin + head));
    }
  });
}
bindHost();
if (useEditContext) bindEditContext();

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
      activeHost.focus({preventScroll: true});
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
    releasePointer();
    if (activeComp || pendingInput) invalidateInput();
    lastSettledComp = undefined;
    activeHost.focus({preventScroll: true});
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
