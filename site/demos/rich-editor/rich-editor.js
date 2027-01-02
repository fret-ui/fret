import {asset, canvas, capability, hasWasm, message, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const input = byId('editor-input');
const scrollbar = byId('scrollbar');
const toggle = byId('backend-toggle');
const marks = [...document.querySelectorAll('[data-mark]')];
const mime = 'application/x-fret-rich-doc+json';
const clipboardLimit = 4 * 1024 * 1024;
const encoder = new TextEncoder();
const utf8Scratch = new Uint8Array(64 * 1024);

function withinUtf8Limit(str, maxBytes) {
  if (str.length > maxBytes) return false;
  if (str.length * 3 <= maxBytes) return true;
  for (let at = 0; at < str.length;) {
    let end = Math.min(at + utf8Scratch.length, str.length);
    // Leave a trailing high surrogate for the next slice. encodeInto itself
    // stops at a complete scalar when it fills the output buffer.
    if (end < str.length && (str.charCodeAt(end - 1) & 0xfc00) === 0xd800) end--;
    const {read, written} = encoder.encodeInto(str.slice(at, end), utf8Scratch);
    maxBytes -= written;
    if (maxBytes < 0) return false;
    at += read;
  }
  return true;
}

const resetFocus = () => input.focus({preventScroll: true});

const cleanup = new AbortController();
const {signal} = cleanup;
let app;
let gpu;
let cpu;
let canvasAbort;
let observer;
let frame;
let timer;
let finishingStream = false;
let syncedScroll = 0;

function stopStream() {
  clearTimeout(timer);
  finishingStream = false;
  app?.cancel_markdown_stream();
}

function free(resource) {
  try { resource?.free(); } catch { /* A failed presenter may already be unusable. */ }
}

function fallback(error) {
  if (signal.aborted) return;
  cleanup.abort();
  canvasAbort?.abort();
  cancelAnimationFrame(frame);
  observer?.disconnect();
  try { stopStream(); } catch { /* Preserve the original failure. */ }
  free(gpu);
  free(cpu);
  free(app);
  byId('telemetry').textContent = '';
  toggle.hidden = true;
  byId('workbench').hidden = true;
  byId('fallback').hidden = false;
  capability('Preview', message(error));
}

function bindEditor(redraw, switchBackend) {
  let pointer = null;
  let lastPress;
  let composing = false;
  let settled;
  let compositionSequence = 0;
  const on = (target, name, fn, options) => target.addEventListener(name, (event) => {
    try {
      if (fn(event) !== false) redraw();
    } catch (error) {
      byId('status').textContent = message(error);
      redraw();
    }
  }, {...options, signal});

  function format(action) {
    resetFocus();
    const s = app.telemetry();
    if (!s.selection_toolbar_visible) {
      byId('status').textContent = 'Select text to format it.';
      return;
    }
    let url = '';
    if (action === 'Link' && !s.active_marks[5]) {
      url = window.prompt('Link address', 'https://');
      if (!url) return;
    }
    byId('status').textContent = app.format(action, url) ? '' : 'Select text to format it.';
  }
  function cancelPointer() {
    lastPress = undefined;
    if (!pointer) return;
    const {id} = pointer;
    pointer = null;
    app.pointer_up(true);
    if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
  }
  on(window, 'blur', () => {
    cancelPointer();
    cancelComposition();
  });
  on(byId('document'), 'change', ({target}) => {
    cancelPointer();
    stopStream();
    cancelComposition();
    app.set_document(target.value === 'stress');
    byId('status').textContent = '';
  });
  on(byId('theme'), 'change', ({target}) => app.set_theme(target.value));
  on(byId('direction'), 'change', ({target}) => app.set_direction(target.value));
  on(toggle, 'click', () => { switchBackend(); return false; });
  for (const button of marks) on(button, 'click', () => format(button.dataset.mark));
  for (const button of document.querySelectorAll('[data-key]')) {
    on(button, 'click', () => { resetFocus(); app.key(button.dataset.key, false); });
  }
  on(byId('stream'), 'click', () => {
    const bytes = new TextEncoder().encode(app.bulletin());
    let at = 0;
    const start = performance.now();
    function advance() {
      try {
        // Catch up in one chunk when rasterizing a frame takes longer than a tick.
        const end = Math.max(at + 4, 4 * Math.ceil((performance.now() - start) / 45));
        app.push_markdown_stream_bytes(bytes.subarray(at, end));
        at = end;
        if (at < bytes.length) timer = setTimeout(advance, 45);
        else {
          app.finish_markdown_stream();
          finishingStream = true;
        }
      } catch (error) {
        stopStream();
        byId('status').textContent = message(error);
      }
      redraw();
    }
    app.begin_markdown_stream();
    byId('stream').disabled = true;
    byId('status').textContent = 'Streaming the evening bulletin…';
    advance();
  });

  const point = (event) => {
    const r = surface.getBoundingClientRect();
    return [Math.max(0, Math.min(surface.clientWidth - 0.5, event.clientX - r.left)),
      Math.max(0, Math.min(surface.clientHeight - 0.5, event.clientY - r.top))];
  };
  window.addEventListener('pointerdown', () => { settled = undefined; }, {capture: true, signal});
  on(surface, 'pointerdown', (e) => {
    if (pointer || e.button !== 0) return false;
    e.preventDefault();
    cancelComposition();
    const [x, y] = point(e);
    try { surface.setPointerCapture(e.pointerId); }
    catch { pointer = null; return; }
    pointer = {id: e.pointerId, x, y, touch: e.pointerType === 'touch'};
    if (pointer.touch) return;
    resetFocus();
    const double = lastPress && e.timeStamp - lastPress.time < 400 && Math.hypot(x - lastPress.x, y - lastPress.y) < 5;
    lastPress = {x, y, time: e.timeStamp};
    const action = app.pointer_down(x, y, !!double, e.shiftKey);
    if (action) format(action);
  });
  on(surface, 'pointermove', (e) => {
    if (pointer && pointer.id !== e.pointerId) return false;
    const [x, y] = point(e);
    if (pointer?.touch) {
      const dy = pointer.y - y;
      if (!pointer.scrolling && Math.abs(dy) < 5) return false;
      pointer.scrolling = true;
      pointer.y = y;
      return app.scroll_by(dy);
    }
    return app.pointer_move(x, y);
  });
  for (const name of ['pointerup', 'lostpointercapture', 'pointercancel']) {
    on(surface, name, (e) => {
      if (pointer?.id !== e.pointerId) return false;
      const tap = pointer.touch && !pointer.scrolling && name === 'pointerup';
      pointer = null;
      if (tap) {
        resetFocus();
        const action = app.pointer_down(...point(e), false, false);
        if (action) format(action);
      }
      app.pointer_up(name !== 'pointerup');
    });
  }
  on(surface, 'pointerleave', () => !pointer && app.pointer_move(-1, -1));
  on(surface, 'wheel', (e) => {
    if (e.ctrlKey) return false;
    const changed = app.scroll_by(e.deltaY * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? surface.clientHeight : 1));
    if (changed) e.preventDefault();
    return changed;
  }, {passive: false});
  on(scrollbar, 'scroll', () => {
    if (Math.abs(scrollbar.scrollTop - syncedScroll) < 1) return false;
    app.set_scroll(scrollbar.scrollTop);
  });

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
  on(input, 'blur', () => { cancelComposition(); app.focus(false); });
  on(input, 'keydown', (e) => {
    if (!composing && !e.isComposing) settled = undefined;
    if (composing || e.isComposing || e.keyCode === 229) return false;
    let key = e.key;
    if ((e.ctrlKey || e.metaKey) && ['ArrowLeft', 'ArrowRight', 'Backspace', 'Delete'].includes(key)) {
      e.preventDefault();
      if (e.metaKey && key === 'ArrowLeft') key = 'Home';
      if (e.metaKey && key === 'ArrowRight') key = 'End';
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey) {
      const letter = key.toLowerCase();
      const mark = {b: 'Bold', i: 'Italic', u: 'Underline', k: 'Link'}[letter];
      if (mark) { e.preventDefault(); return format(mark); }
      key = {a: 'SelectAll', z: e.shiftKey ? 'Redo' : 'Undo', y: 'Redo'}[letter];
      if (!key) return false;
    }
    if (key === 'Escape' && !app.telemetry().slash_menu_open && !pointer) {
      byId('document').focus({preventScroll: true});
      return;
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
      if (composing || e.isComposing) return false;
      const item = app.copy_selection();
      if (!item) return false;
      if (!e.clipboardData) throw new Error('Clipboard unavailable. Selection unchanged.');
      if (item.plain) e.clipboardData.setData('text/plain', item.plain);
      if (item.html) e.clipboardData.setData('text/html', item.html);
      // Copy can still offer portable formats on browsers that reject custom
      // data. For cut, require the complete native item in the writable store.
      if (item.rich_json) {
        try { e.clipboardData.setData(mime, item.rich_json); }
        catch (error) { if (name === 'cut' || (!item.plain && !item.html)) throw error; }
      }
      if (name === 'cut') {
        if (!item.rich_json || e.clipboardData.getData(mime) !== item.rich_json) {
          throw new Error('Cannot cut losslessly in this browser. Selection unchanged.');
        }
        app.key('Delete', false);
      }
      byId('status').textContent = '';
    });
  }
  on(input, 'paste', (e) => {
    if (composing || e.isComposing) { e.preventDefault(); return false; }
    if (!e.clipboardData) return false;
    e.preventDefault();
    const parts = ['text/plain', 'text/html', mime].map((type) =>
      e.clipboardData.types.includes(type) ? e.clipboardData.getData(type) : '');
    const accepted = parts.map((str) => withinUtf8Limit(str, clipboardLimit) ? str : '');
    if (!accepted.some(Boolean)) {
      if (parts.some(Boolean)) byId('status').textContent = 'Clipboard content exceeds the 4 MiB limit.';
      return false;
    }
    app.paste_clipboard(...accepted);
    byId('status').textContent = '';
  });
}

function update(state, ms) {
  const {total_blocks, visible_rows, mounted_code_slots, companion_a11y_nodes, scroll_limit, scroll_y} = state;
  byId('telemetry').textContent = `${total_blocks.toLocaleString('en-US')} blocks · ${visible_rows.toLocaleString('en-US')} rows · ${mounted_code_slots} / 16 code slots · ${companion_a11y_nodes} a11y nodes · ${ms.toFixed(1)} ms/frame`;
  if (finishingStream && !state.is_streaming) {
    finishingStream = false;
    byId('status').textContent = 'Evening bulletin added.';
  }
  byId('stream').disabled = state.is_streaming;
  marks.forEach((button, i) => button.setAttribute('aria-pressed', String(state.active_marks[i])));
  scrollbar.firstElementChild.style.height = `${Math.ceil(scroll_limit) + surface.clientHeight}px`;
  if (Math.abs(scrollbar.scrollTop - scroll_y) >= 1) scrollbar.scrollTop = scroll_y;
  // Remember the browser's clamped and rounded value, including range changes.
  syncedScroll = scrollbar.scrollTop;
  const [x, y] = state.caret || [0, 0];
  input.style.left = `${Math.max(0, x)}px`;
  input.style.top = `${Math.max(0, Math.min(y, surface.clientHeight - 20))}px`;
}

async function start() {
  if (!hasWasm) return fallback('Live editing is available in the WebAssembly build.');
  capability('Loading', 'Preparing the survey notebook…');
  const [wasm, ...fonts] = await Promise.all([
    wasmModule(new URL('./pkg/rich_editor_web.js', import.meta.url)),
    ...['../../assets/fonts/InterVariable.ttf', '../../assets/fonts/JetBrainsMonoVariable.ttf', '../sandbox/NotoSansHebrew.ttf']
      .map((path) => asset(new URL(path, import.meta.url), 'arrayBuffer')),
  ]);
  if (signal.aborted) return;

  const preferGpu = Boolean(navigator.gpu) && new URLSearchParams(location.search).get('backend') !== 'cpu';
  // Match the other showcases' 1× CPU fallback to bound full-frame raster costs.
  app = new wasm.RichDocumentWeb(preferGpu ? (window.devicePixelRatio || 1) : 1);
  for (const font of fonts) app.register_font(new Uint8Array(font));
  app.set_document(byId('document').value === 'stress');
  app.set_theme(byId('theme').value);
  app.set_direction(byId('direction').value);
  app.focus(false);

  let element = null;
  let contextLost = false;
  let switching = false;
  let switchGeneration = 0;
  let retrySince;

  function redraw() {
    if (!signal.aborted && frame === undefined) frame = requestAnimationFrame(draw);
  }
  function watchDensity(densitySignal) {
    if (!gpu) return;
    const query = matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
    query.addEventListener('change', () => {
      if (!gpu || densitySignal.aborted) return;
      app.set_scale(window.devicePixelRatio || 1);
      watchDensity(densitySignal);
      redraw();
    }, {once: true, signal: densitySignal});
  }
  async function switchTo(wantGpu, note = '') {
    if (signal.aborted) return;
    const gen = ++switchGeneration;
    const hadToggleFocus = document.activeElement === toggle;
    const restoreToggleFocus = () => {
      if (hadToggleFocus && !toggle.disabled) toggle.focus({preventScroll: true});
    };
    switching = true;
    if (wantGpu) {
      toggle.disabled = true;
      try {
        if (!navigator.gpu) throw new Error('WebGPU unavailable');
        const nextElement = canvas();
        const nextGpu = await wasm.GpuPresenter.create(nextElement);
        if (signal.aborted || gen !== switchGeneration) {
          free(nextGpu);
          return;
        }
        canvasAbort?.abort();
        canvasAbort = new AbortController();
        contextLost = false;
        retrySince = undefined;
        free(gpu);
        gpu = nextGpu;
        free(cpu);
        cpu = null;
        if (element?.isConnected) element.replaceWith(nextElement);
        else surface.prepend(nextElement);
        element = nextElement;
        surface.dataset.backend = 'gpu';
        app.set_scale(window.devicePixelRatio || 1);
        watchDensity(canvasAbort.signal);
        toggle.textContent = 'Use CPU (Canvas2D)';
        toggle.disabled = false;
        restoreToggleFocus();
        capability('WebGPU (GPU)', note, true);
        switching = false;
        redraw();
        return;
      } catch (error) {
        if (signal.aborted || gen !== switchGeneration) return;
        const fallbackNote = `WebGPU unavailable (${message(error)}). Editing continues on Canvas2D (CPU).`;
        if (cpu) {
          switching = false;
          toggle.textContent = 'Use GPU (WebGPU)';
          toggle.disabled = !navigator.gpu;
          restoreToggleFocus();
          capability('Canvas2D (CPU)', fallbackNote, true);
          redraw();
          return;
        }
        return switchTo(false, fallbackNote);
      }
    }
    try {
      const nextElement = canvas();
      const nextCpu = new wasm.CpuPresenter(nextElement);
      canvasAbort?.abort();
      canvasAbort = new AbortController();
      const canvasSignal = canvasAbort.signal;
      contextLost = false;
      retrySince = undefined;
      free(gpu);
      gpu = null;
      free(cpu);
      cpu = nextCpu;
      nextElement.addEventListener('contextlost', () => { contextLost = true; }, {signal: canvasSignal});
      nextElement.addEventListener('contextrestored', () => {
        contextLost = false;
        cpu?.invalidate?.();
        redraw();
      }, {signal: canvasSignal});
      if (element?.isConnected) element.replaceWith(nextElement);
      else surface.prepend(nextElement);
      element = nextElement;
      surface.dataset.backend = 'cpu';
      app.set_scale(1);
      toggle.textContent = 'Use GPU (WebGPU)';
      toggle.disabled = !navigator.gpu;
      restoreToggleFocus();
      capability('Canvas2D (CPU)', note, true);
      switching = false;
      redraw();
    } catch (error) {
      switching = false;
      fallback(error);
    }
  }

  function draw(now) {
    frame = undefined;
    if (switching || document.hidden || !surface.clientWidth || !surface.clientHeight || contextLost) {
      retrySince = undefined;
      return;
    }
    try {
      const start = performance.now();
      app.paint(surface.clientWidth, surface.clientHeight);
      if (gpu) {
        try {
          app.present_gpu(gpu);
          if (gpu.needs_retry()) {
            retrySince ??= now;
            if (now - retrySince > 3000) throw new Error('WebGPU frame timed out');
            redraw();
          } else retrySince = undefined;
        } catch {
          free(gpu);
          gpu = null;
          switchTo(false, 'WebGPU unavailable. Editing continues on Canvas2D (CPU).');
          return;
        }
      }
      if (cpu) app.present_cpu(cpu);
      const streamError = app.take_stream_error();
      if (streamError) {
        stopStream();
        byId('status').textContent = streamError;
      }
      const state = app.telemetry();
      update(state, performance.now() - start);
      if (state.has_pending_syntax || state.has_pending_backfill) redraw();
    } catch (error) { fallback(error); }
  }
  function resume() {
    retrySince = undefined;
    if (document.hidden || switching) return;
    if (gpu) app.set_scale(window.devicePixelRatio || 1);
    gpu?.invalidate?.();
    cpu?.invalidate?.();
    redraw();
  }

  await switchTo(preferGpu);
  if (signal.aborted) return;
  byId('fallback').hidden = true;
  byId('workbench').hidden = false;
  toggle.hidden = false;
  bindEditor(redraw, () => switchTo(!gpu));
  observer = new ResizeObserver(redraw);
  observer.observe(surface);
  window.addEventListener('resize', redraw, {signal});
  window.addEventListener('pageshow', resume, {signal});
  document.addEventListener('visibilitychange', resume, {signal});
  redraw();
}

start().catch(fallback);
