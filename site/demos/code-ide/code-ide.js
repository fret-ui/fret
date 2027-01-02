import {asset, canvas, capability, hasWasm, message, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const input = byId('editor-input');
const mode = byId('mode');
const theme = byId('theme');
const search = byId('search-input');
const toggle = byId('backend-toggle');
const cleanup = new AbortController();
const {signal} = cleanup;
const backends = new Map();
const resetFocus = () => input.focus({preventScroll: true});
let wasm, app, backend, frame, deadline, observer, retrySince;
let generation = 0;
let presentedReview;

function lockReview() {
  presentedReview = undefined;
  for (const id of ['accept-hunk', 'reject-hunk', 'accept-all', 'reject-all']) byId(id).disabled = true;
}

function review(accept, all) {
  const identity = presentedReview;
  if (!identity) return;
  lockReview();
  app.review_hunk(accept, all, identity);
}

function free(resource) {
  try { resource?.free(); } catch { /* A failed presenter may already be unusable. */ }
}

function fallback(error) {
  if (signal.aborted) return;
  cleanup.abort();
  cancelAnimationFrame(frame);
  clearTimeout(deadline);
  observer?.disconnect();
  for (const entry of backends.values()) {
    clearTimeout(entry.restoreTimer);
    free(entry.renderer);
  }
  backends.clear();
  backend = undefined;
  free(app);
  app = undefined;
  byId('telemetry').textContent = '';
  byId('workbench').hidden = true;
  byId('fallback').hidden = false;
  capability('Preview', message(error));
}

function wake() {
  clearTimeout(deadline);
  if (!signal.aborted && !document.hidden && backend && frame === undefined) frame = requestAnimationFrame(draw);
}

function dropGpu() {
  const dead = backends.get('WebGPU');
  if (!dead) return;
  backends.delete('WebGPU');
  if (backend === dead) backend = undefined;
  free(dead.renderer);
}

async function switchTo(name, reason, recovering = false) {
  if (signal.aborted) return;
  const request = ++generation;
  toggle.disabled = true;
  let next = backends.get(name);
  const cached = !!next;
  try {
    if (!next) {
      const element = canvas();
      const renderer = name === 'WebGPU' ? await wasm.create_gpu(element, wake) : new wasm.CpuPresenter(element);
      if (signal.aborted || request !== generation) { free(renderer); return; }
      next = {name, element, renderer, lost: false, recovering};
      backends.set(name, next);
      if (name === 'Canvas2D') {
        element.addEventListener('contextlost', () => {
          // Canvas2D restores automatically unless the loss event is cancelled.
          if (next.lost || backends.get(name) !== next) return;
          next.lost = true;
          if (backend === next) lockReview();
          next.restoreTimer = setTimeout(() => {
            if (signal.aborted || !next.lost || backends.get(name) !== next) return;
            backends.delete(name);
            free(renderer);
            if (backend === next) {
              backend = undefined;
              switchTo(name);
            }
          }, 3000);
        }, {signal});
        element.addEventListener('contextrestored', () => {
          if (backends.get(name) !== next) return;
          clearTimeout(next.restoreTimer);
          next.lost = false;
          renderer.invalidate();
          if (backend === next) wake();
        }, {signal});
      }
    }
    if (name === 'WebGPU') wasm.check_gpu(next.renderer);
    next.renderer.invalidate();
    backend = next;
    retrySince = undefined;
    // Keep the IME target mounted and preserve focus when the device changes.
    const previous = surface.querySelector('canvas');
    if (previous !== next.element) {
      if (previous) previous.replaceWith(next.element);
      else surface.prepend(next.element);
    }
    const label = name === 'WebGPU' ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
    toggle.textContent = name === 'WebGPU' ? 'Use CPU (Canvas2D)' : 'Use GPU (WebGPU)';
    toggle.disabled = !navigator.gpu;
    capability(label, reason ? `WebGPU unavailable. ${message(reason)}` : '', true);
    wake();
  } catch (error) {
    if (signal.aborted || request !== generation) return;
    if (name !== 'WebGPU') return fallback(error);
    dropGpu();
    if (cached && !recovering) return switchTo('WebGPU', undefined, true);
    return switchTo('Canvas2D', error);
  }
}

function update(state, ms) {
  presentedReview = state.review;
  const ai = mode.value === 'ai-ghost';
  const diff = mode.value.startsWith('diff-');
  const count = `${state.selected} / ${state.hunks}`;
  const matches = state.invalid ? 'Invalid regex' : `${state.current} / ${state.matches}${state.searching ? '…' : state.limited ? '+' : ''}`;
  const conflicts = state.conflicts ? ` · ${state.conflicts} conflicted` : '';
  byId('telemetry').textContent = `${state.lines.toLocaleString('en-US')} lines · Rev ${state.revision}${conflicts} · ${ms.toFixed(1)} ms/frame`;
  byId('matches').textContent = search.value ? matches : '';
  search.setAttribute('aria-invalid', String(state.invalid));
  byId('search-prev').disabled = byId('search-next').disabled = !state.matches;
  byId('hunk-prev').disabled = byId('hunk-next').disabled = !state.hunks;
  byId('hunk-count').textContent = count;
  byId('accept-hunk').disabled = !state.can_accept;
  byId('reject-hunk').disabled = !state.can_reject;
  byId('accept-all').disabled = state.streaming || !state.ready || !!state.conflicts;
  byId('reject-all').disabled = !state.hunks && !state.streaming;
  byId('stream-toggle').disabled = !state.streaming;
  byId('stream-toggle').textContent = state.paused && state.streaming ? 'Resume Stream' : 'Pause Stream';
  const announcement = [mode.selectedOptions[0].text, search.value && matches,
    (ai || diff) && `Hunk ${count}${conflicts}`, ai && `${state.ready} ready`, `Revision ${state.revision}`].filter(Boolean).join(' · ');
  const live = byId('a11y-announce');
  if (live.textContent !== announcement) live.textContent = announcement;
  const [x, y] = state.caret || [0, 0];
  input.style.left = `${Math.max(0, Math.min(x, surface.clientWidth - 1))}px`;
  input.style.top = `${Math.max(0, Math.min(y, surface.clientHeight - 20))}px`;
}

function draw(now) {
  frame = undefined;
  if (signal.aborted || !backend || backend.lost || document.hidden || !surface.clientWidth || !surface.clientHeight) return;
  try {
    const start = performance.now();
    const gpu = backend.name === 'WebGPU';
    const delay = app.paint(surface.clientWidth, surface.clientHeight, gpu ? window.devicePixelRatio : 1, now);
    if (gpu) {
      try {
        app.present_gpu(backend.renderer);
        if (backend.renderer.needs_retry()) {
          retrySince ??= now;
          if (now - retrySince > 3000) throw new Error('WebGPU frame timed out');
          lockReview();
          wake();
          return;
        } else {
          retrySince = undefined;
          backend.recovering = false;
        }
      } catch (error) {
        const retry = !backend.recovering;
        dropGpu();
        if (retry) switchTo('WebGPU', undefined, true);
        else switchTo('Canvas2D', error);
        return;
      }
    } else app.present_cpu(backend.renderer);
    update(app.telemetry(), performance.now() - start);
    if (delay === 0) wake();
    else if (delay > 0) deadline = setTimeout(wake, delay);
  } catch (error) { fallback(error); }
}

function changeMode() {
  lockReview();
  app.set_mode(mode.value);
  const diff = mode.value.startsWith('diff-');
  input.readOnly = diff;
  input.setAttribute('aria-label', mode.selectedOptions[0].text);
  byId('review').hidden = mode.value === 'code';
  byId('ai-controls').hidden = mode.value !== 'ai-ghost';
  byId('status').textContent = diff ? 'Accept updates the original. Reject reverts the change. Search scans the modified file.'
    : mode.value === 'code' ? 'Click a gutter arrow to fold a scope or drag the minimap to scroll.'
    : 'Accept applies the suggestion. Editing its source marks a conflict.';
}

function bindEditor() {
  let pointer, lastPress, settled;
  let composing = false;
  let compositionSequence = 0;
  const on = (target, name, fn, options) => target.addEventListener(name, (event) => {
    try {
      app.advance_event_time(performance.now());
      if (fn(event) !== false) wake();
    } catch (error) { byId('status').textContent = message(error); wake(); }
  }, {...options, signal});
  function cancelPointer() {
    lastPress = undefined;
    if (!pointer) return;
    const {id} = pointer;
    pointer = undefined;
    app.pointer_up();
    if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
  }
  function jump(prev) {
    if (app.search_next(prev)) cancelPointer();
  }
  function blur() {
    cancelPointer();
    cancelComposition();
    app.focus(false);
  }
  on(window, 'blur', blur);
  on(window, 'focus', () => app.focus(document.activeElement === input));
  on(window, 'pagehide', blur);
  on(mode, 'change', () => { blur(); changeMode(); });
  on(theme, 'change', () => app.set_theme(theme.value));
  on(toggle, 'click', () => switchTo(backend.name === 'WebGPU' ? 'Canvas2D' : 'WebGPU'));
  on(search, 'input', () => app.search(search.value));
  on(search, 'keydown', (e) => {
    if (e.isComposing) return false;
    if (e.key === 'Enter') { e.preventDefault(); jump(e.shiftKey); }
    if (e.key === 'Escape') { e.preventDefault(); resetFocus(); }
  });
  on(byId('search-prev'), 'click', () => jump(true));
  on(byId('search-next'), 'click', () => jump(false));
  for (const [id, action] of Object.entries({
    'hunk-prev': () => app.navigate(true), 'hunk-next': () => app.navigate(false),
    'accept-hunk': () => review(true, false), 'reject-hunk': () => review(false, false),
    'accept-all': () => review(true, true), 'reject-all': () => review(false, true),
    'stream-toggle': () => app.toggle_stream(), 'stream-reset': () => app.restart_stream(),
    undo: () => app.key('Undo', false), redo: () => app.key('Redo', false),
  })) on(byId(id), 'click', () => { action(); resetFocus(); });

  const point = (e) => {
    const r = surface.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  window.addEventListener('pointerdown', () => { settled = undefined; }, {capture: true, signal});
  on(surface, 'pointerdown', (e) => {
    if (pointer || e.button !== 0) return false;
    e.preventDefault();
    cancelComposition();
    const [x, y] = point(e);
    surface.setPointerCapture(e.pointerId);
    pointer = {id: e.pointerId, x, y, touch: e.pointerType === 'touch'};
    if (pointer.touch) return false;
    resetFocus();
    const repeat = lastPress && e.timeStamp - lastPress.time < 400 && Math.hypot(x - lastPress.x, y - lastPress.y) < 5;
    lastPress = {x, y, time: e.timeStamp, clicks: repeat ? lastPress.clicks % 3 + 1 : 1};
    app.pointer_down([x, y], lastPress.clicks, e.shiftKey, e.ctrlKey || e.metaKey, e.altKey);
  });
  on(surface, 'pointermove', (e) => {
    if (pointer && pointer.id !== e.pointerId) return false;
    const [x, y] = point(e);
    if (!pointer?.touch) return app.pointer_move([x, y]);
    const dx = pointer.x - x, dy = pointer.y - y;
    if (!pointer.scrolling && Math.hypot(dx, dy) < 5) return false;
    Object.assign(pointer, {scrolling: true, x, y});
    return app.wheel([x, y], [dx, dy]);
  });
  for (const name of ['pointerup', 'lostpointercapture', 'pointercancel']) {
    on(surface, name, (e) => {
      if (pointer?.id !== e.pointerId) return false;
      const tap = pointer.touch && !pointer.scrolling && name === 'pointerup';
      pointer = undefined;
      if (tap) { resetFocus(); app.pointer_down(point(e), 1, false, false, false); }
      app.pointer_up();
    });
  }
  on(surface, 'pointerleave', () => { if (!pointer) app.pointer_move([-1, -1]); });
  on(surface, 'wheel', (e) => {
    if (e.ctrlKey) return false;
    const unit = e.deltaMode === 1 ? 20 : e.deltaMode === 2 ? surface.clientHeight : 1;
    const changed = app.wheel(point(e), [e.deltaX * unit, e.deltaY * unit]);
    if (changed) e.preventDefault();
    return changed;
  }, {passive: false});
  // A collapsed character before the caret keeps mobile Backspace actionable.
  function resetInput() {
    if (composing) return;
    input.value = ' ';
    input.setSelectionRange(1, 1);
  }
  function cancelComposition() {
    if (composing) app.composition_cancel();
    composing = false;
    settled = undefined;
    resetInput();
  }
  resetInput();
  on(input, 'focus', () => { resetInput(); app.focus(true); });
  on(input, 'blur', blur);
  on(document, 'keydown', (e) => {
    if (composing || e.isComposing || e.keyCode === 229) return false;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      e.preventDefault(); search.focus(); search.select(); return;
    }
    if (e.altKey && ['BracketLeft', 'BracketRight'].includes(e.code) && mode.value !== 'code') {
      e.preventDefault(); app.navigate(e.code === 'BracketLeft'); return;
    }
    if (e.target !== input) return false;
    settled = undefined;
    let key = e.key;
    if (key === 'Escape') { e.preventDefault(); mode.focus({preventScroll: true}); return; }
    if (e.altKey && ['ArrowUp', 'ArrowDown'].includes(key)) {
      key = key === 'ArrowUp' ? 'CursorAbove' : 'CursorBelow';
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey) {
      key = {a: 'SelectAll', d: 'AddNext', z: e.shiftKey ? 'Redo' : 'Undo', y: 'Redo',
        arrowleft: e.metaKey ? 'Home' : 'WordLeft', arrowright: e.metaKey ? 'End' : 'WordRight',
        home: 'DocumentStart', end: 'DocumentEnd', backspace: 'WordBackspace', delete: 'WordDelete'}[key.toLowerCase()];
      if (!key) return false;
    }
    if (!app.key(key, e.shiftKey)) return false;
    e.preventDefault();
  });
  on(input, 'compositionstart', () => {
    settled = undefined;
    if (!composing) composing = app.composition_start();
  });
  on(input, 'compositionupdate', (e) => {
    if (!composing) return false;
    try { composing = app.composition_update(e.data ?? ''); }
    catch (error) { cancelComposition(); throw error; }
  });
  function settleComposition(text) {
    if (!composing) return false;
    composing = false;
    try { app.composition_end(text); }
    finally { resetInput(); }
    if (text) {
      const token = ++compositionSequence;
      settled = {text, token};
      const retire = () => {
        if (settled?.token === token) settled = undefined;
      };
      // Keep the echo guard across microtask checkpoints in the current turn,
      // retiring on consumed echo, new non-composing input, or macrotask end.
      setTimeout(retire, 0);
    }
  }
  on(input, 'compositionend', (e) => settleComposition(e.data ?? ''));

  // WebKit can echo the commit on either side of compositionend in this turn.
  function compositionInput(e) {
    const {inputType, data} = e;
    if (composing && inputType === 'insertFromComposition' && data != null) settleComposition(data);
    const echo = settled && data === settled.text &&
      (inputType === 'insertFromComposition' || inputType === 'insertText');
    if (!echo || e.type === 'input') settled = undefined;
    if (composing || e.isComposing) return true;
    if (!echo && !inputType?.includes('Composition')) return false;
    if (e.cancelable) {
      e.preventDefault();
      if (e.defaultPrevented) settled = undefined;
    }
    resetInput();
    return true;
  }
  // Mobile keyboards can send editing intents without a corresponding keydown.
  const editingKeys = {deleteContentBackward: 'Backspace', deleteContentForward: 'Delete',
    insertLineBreak: 'Enter', insertParagraph: 'Enter', historyUndo: 'Undo', historyRedo: 'Redo'};
  on(input, 'beforeinput', (e) => {
    if (compositionInput(e) || !e.cancelable) return;
    const key = editingKeys[e.inputType];
    if (!key) return false;
    e.preventDefault();
    resetInput();
    app.key(key, false);
  });
  on(input, 'input', (e) => {
    if (compositionInput(e)) return;
    const key = editingKeys[e.inputType];
    const text = input.value.startsWith(' ') ? input.value.slice(1) : input.value;
    resetInput();
    if (key) app.key(key, false);
    else if (text) app.type_text(text);
  });
  for (const name of ['copy', 'cut']) {
    on(input, name, (e) => {
      e.preventDefault();
      if (composing || !e.clipboardData) return false;
      if (name === 'cut' && !input.readOnly) {
        return app.cut_selections((text) => {
          e.clipboardData.setData('text/plain', text);
          return e.clipboardData.getData('text/plain') === text;
        });
      }
      const text = app.copy_selections();
      if (!text) return false;
      e.clipboardData.setData('text/plain', text);
    });
  }
  on(input, 'paste', (e) => {
    e.preventDefault();
    if (composing || input.readOnly) return false;
    const text = e.clipboardData?.getData('text/plain');
    if (!text) return false;
    if (text.length > 4 * 1024 * 1024) throw new Error('Paste exceeds the editor limit.');
    app.paste(text);
  });
  function resume() {
    retrySince = undefined;
    if (document.hidden) return blur();
    app.focus(document.activeElement === input);
    backend?.renderer.invalidate();
  }
  on(window, 'resize', () => true);
  function watchDensity() {
    matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener('change', () => {
      watchDensity();
      wake();
    }, {once: true, signal});
  }
  watchDensity();
  on(window, 'pageshow', resume);
  on(document, 'visibilitychange', resume);
  observer = new ResizeObserver(wake);
  observer.observe(surface);
}

async function start() {
  if (!hasWasm) return fallback('Live editing is available in the WebAssembly build.');
  capability('Loading', 'Preparing the Rust workbench…');
  const [module, ...fonts] = await Promise.all([
    wasmModule(new URL('./pkg/code_ide_web.js', import.meta.url)),
    ...['InterVariable.ttf', 'JetBrainsMonoVariable.ttf'].map((name) =>
      asset(new URL(`../../assets/fonts/${name}`, import.meta.url), 'arrayBuffer')),
  ]);
  if (signal.aborted) return;
  wasm = module;
  app = new wasm.CodeIdeWeb();
  for (const font of fonts) app.register_font(new Uint8Array(font));
  app.set_theme(theme.value);
  app.search(search.value);
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(navigator.gpu && !cpu ? 'WebGPU' : 'Canvas2D');
  if (signal.aborted) return;
  changeMode();
  byId('fallback').hidden = true;
  byId('workbench').hidden = false;
  bindEditor();
  wake();
}
start().catch(fallback);
