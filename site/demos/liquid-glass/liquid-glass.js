import {asset, canvas, capability, createFrameMeter, hasWasm, message, reducedMotion, wasmModule} from '../../assets/flagship.js';

const surface = document.querySelector('#surface');
const fallback = document.querySelector('#fallback');
const fallbackReason = document.querySelector('#fallback-reason');
const controls = document.querySelector('#controls');
const keys = document.querySelector('#keys');
const telemetry = document.querySelector('#telemetry');
const stateOut = document.querySelector('#lg-state');
const presetButtons = [...document.querySelectorAll('[data-preset]')];
const reduceTransparencyBtn = document.querySelector('#reduce-transparency');
const increaseContrastBtn = document.querySelector('#increase-contrast');
const resetBtn = document.querySelector('#reset');

const PRESET_NAMES = ['Clear', 'Regular', 'Lens', 'Dark'];

let app = null;
let cleanup = null;

function showFallback(label, statusText, reasonText) {
  surface.hidden = controls.hidden = keys.hidden = true;
  surface.replaceChildren();
  fallback.hidden = false;
  if (telemetry) telemetry.textContent = '';
  if (stateOut) stateOut.textContent = '';
  if (reasonText && fallbackReason) fallbackReason.textContent = reasonText;
  capability(label, statusText);
}

function stop(error) {
  cleanup?.();
  cleanup = null;
  const failed = app;
  app = null;
  const detail = message(error);
  showFallback(
    'WebGPU required',
    `${detail}. Showing native GPU capture.`,
    `Real-time optical Liquid Glass (circleMap rim lensing + 7-band spectral dispersion + smin metaball morphing) requires WebGPU or native GPU (${detail}).`,
  );
  try { failed?.free(); } catch { /* Ignore release error on trapped WASM instance. */ }
}

function modifiers(event) {
  return Number(event.shiftKey)
    | (Number(event.ctrlKey) << 1)
    | (Number(event.altKey) << 2)
    | (Number(event.metaKey) << 3)
    | (Number(event.getModifierState('CapsLock')) << 4)
    | (Number(event.getModifierState('NumLock')) << 5);
}

function syncToolbar(report) {
  for (const button of presetButtons) {
    const idx = Number(button.dataset.preset);
    button.setAttribute('aria-pressed', String(report.preset === idx));
  }
  reduceTransparencyBtn.setAttribute('aria-pressed', String(Boolean(report.reduce_transparency)));
  increaseContrastBtn.setAttribute('aria-pressed', String(Boolean(report.increase_contrast)));
  surface.style.cursor = report.cursor || 'default';
  if (stateOut) {
    const name = PRESET_NAMES[report.preset] ?? 'Clear';
    const bridge = report.morph_fused ? 'smin fused' : 'split';
    stateOut.textContent = `${name} · ${bridge}`;
  }
}

function bindEvents(instance, wake) {
  const abort = new AbortController();
  const {signal} = abort;
  const pointers = new Map();
  let lastSize = [0, 0, 0];

  const guard = (fn) => (event) => {
    try { fn(event); } catch (error) { stop(error); }
  };

  const measure = () => {
    const bounds = surface.getBoundingClientRect();
    const w = Math.max(320, Math.round(bounds.width));
    const h = Math.max(240, Math.round(bounds.height));
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    if (w !== lastSize[0] || h !== lastSize[1] || dpr !== lastSize[2]) {
      lastSize = [w, h, dpr];
      instance.resize(w, h, dpr);
      wake();
    }
    return [w, h];
  };

  const resizeObserver = new ResizeObserver(guard(() => {
    if (!surface.hidden) measure();
  }));
  resizeObserver.observe(surface);

  const releasePointer = (id, kind, phase) => {
    pointers.delete(id);
    instance.pointer(phase, kind, id, 0, [], []);
    if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
    wake();
  };

  for (const phase of ['pointerdown', 'pointermove', 'pointerup']) {
    surface.addEventListener(phase, guard((event) => {
      const {pointerId: id, pointerType: kind} = event;
      const bounds = surface.getBoundingClientRect();
      if (!bounds.width || !bounds.height) return;
      const xy = [event.clientX - bounds.left, event.clientY - bounds.top];
      const prior = pointers.get(id)?.xy || xy;
      if (phase === 'pointerdown') {
        surface.focus({preventScroll: true});
        surface.setPointerCapture(id);
      }
      if (phase === 'pointerup') pointers.delete(id);
      else pointers.set(id, {xy, kind});
      if (instance.pointer(phase, kind, id, event.button, xy, [xy[0] - prior[0], xy[1] - prior[1]])) {
        event.preventDefault();
      }
      wake();
    }), {signal});
  }

  for (const phase of ['pointercancel', 'lostpointercapture', 'pointerleave']) {
    surface.addEventListener(phase, guard((event) => {
      const {pointerId: id, pointerType: kind} = event;
      if (phase === 'pointerleave' && surface.hasPointerCapture(id)) return;
      if (pointers.has(id) || phase === 'pointerleave') {
        releasePointer(id, kind, phase === 'pointerleave' ? phase : 'pointercancel');
      }
    }), {signal});
  }

  surface.addEventListener('wheel', guard((event) => {
    const bounds = surface.getBoundingClientRect();
    if (!bounds.width || !bounds.height) return;
    const x = event.clientX - bounds.left;
    const y = event.clientY - bounds.top;
    // Scale DOM deltaMode cleanly into logical dp scroll deltas.
    const factor = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? bounds.height : 1;
    const dx = -event.deltaX * factor;
    const dy = -event.deltaY * factor;
    if (instance.wheel(x, y, dx, dy, modifiers(event))) {
      event.preventDefault();
    }
    wake();
  }), {signal, passive: false});

  for (const type of ['keydown', 'keyup']) {
    surface.addEventListener(type, guard((event) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (instance.keyboard(event.key, event.code, modifiers(event), type === 'keydown', event.repeat) ||
          ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.key)) {
        event.preventDefault();
      }
      wake();
    }), {signal});
  }

  surface.addEventListener('contextmenu', (event) => event.preventDefault(), {signal});

  for (const button of presetButtons) {
    button.addEventListener('click', guard(() => {
      instance.set_preset(Number(button.dataset.preset));
      surface.focus({preventScroll: true});
      wake();
    }), {signal});
  }

  reduceTransparencyBtn.addEventListener('click', guard(() => {
    const next = reduceTransparencyBtn.getAttribute('aria-pressed') !== 'true';
    instance.set_reduce_transparency(next);
    surface.focus({preventScroll: true});
    wake();
  }), {signal});

  increaseContrastBtn.addEventListener('click', guard(() => {
    const next = increaseContrastBtn.getAttribute('aria-pressed') !== 'true';
    instance.set_increase_contrast(next);
    surface.focus({preventScroll: true});
    wake();
  }), {signal});

  resetBtn.addEventListener('click', guard(() => {
    instance.reset();
    surface.focus({preventScroll: true});
    wake();
  }), {signal});

  const cancelAll = () => {
    for (const [id, pointer] of pointers) releasePointer(id, pointer.kind, 'pointercancel');
  };
  window.addEventListener('blur', guard(cancelAll), {signal});
  document.addEventListener('visibilitychange', guard(() => {
    if (document.hidden) cancelAll();
    else wake();
  }), {signal});

  return () => {
    resizeObserver.disconnect();
    abort.abort();
  };
}

async function start() {
  if (!hasWasm) {
    return showFallback(
      'WebGPU required',
      'Live WebGPU showcase is available in the WASM build.',
      'Real-time optical Liquid Glass (circleMap rim lensing + 7-band spectral dispersion + smin metaball morphing) requires WebGPU or native GPU acceleration.',
    );
  }
  if (!navigator.gpu) {
    return showFallback(
      'WebGPU unavailable',
      'This browser does not expose navigator.gpu. Showing native GPU capture.',
      'Real-time optical Liquid Glass (circleMap rim lensing + 7-band spectral dispersion + smin metaball morphing) requires WebGPU or native GPU acceleration.',
    );
  }

  capability('Starting WebGPU (GPU)', 'Compiling optical Liquid Glass backdrop shaders…');

  const [wasm, font] = await Promise.all([
    wasmModule(new URL('./pkg/liquid_glass_web.js', import.meta.url)),
    asset(new URL('../../assets/fonts/InterVariable.ttf', import.meta.url), 'arrayBuffer'),
  ]);

  const output = canvas();
  const initialW = Math.max(640, Math.min(1160, Math.round(surface.parentElement?.clientWidth || 1160)));
  const initialH = Math.round(initialW * (700 / 1160));
  const initialDpr = Math.min(2, window.devicePixelRatio || 1);

  app = await wasm.BrowserLiquidGlass.create(
    output,
    new Uint8Array(font),
    initialW,
    initialH,
    initialDpr,
    reducedMotion,
  );

  surface.append(output);
  surface.dataset.backend = 'wgpu';
  surface.hidden = controls.hidden = keys.hidden = false;
  fallback.hidden = true;

  capability('WebGPU (GPU)', 'Interactive optical Liquid Glass · drag lens or scroll gallery.', true);

  let previous = null;
  let rafId = null;
  let lastSummaryKey = '';
  const meter = createFrameMeter();

  const wake = () => {
    if (rafId === null && app && !document.hidden) {
      rafId = requestAnimationFrame(frame);
    }
  };

  const unbindEvents = bindEvents(app, wake);
  cleanup = () => {
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    unbindEvents();
  };

  const frame = (now) => {
    rafId = null;
    if (!app) return;
    if (document.hidden) {
      previous = null;
      meter.reset();
      return;
    }
    try {
      const dt = Math.min(0.05, Math.max(0, (now - (previous ?? now)) / 1000));
      const report = app.frame(dt);
      const more = Boolean(report.active_springs || report.presented);
      previous = more ? now : null;
      if (report.presented) {
        const timing = meter.sample(now, report.frame_ms);
        if (timing.updated && telemetry) {
          telemetry.textContent = timing.text;
        }
      } else if (!report.active_springs) {
        meter.reset();
        if (telemetry && !telemetry.textContent) {
          telemetry.textContent = '0 Hz idle';
        }
      }
      const key = `${report.preset}:${report.reduce_transparency}:${report.increase_contrast}:${report.morph_fused}:${report.cursor}`;
      if (key !== lastSummaryKey) {
        lastSummaryKey = key;
        syncToolbar(report);
      }
      if (more) wake();
    } catch (error) {
      stop(error);
    }
  };
  wake();
}

start().catch(stop);
