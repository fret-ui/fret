import {asset, bindGameInput, canvas, capability, createFrameMeter, hasWasm, message, reducedMotion, wasmModule} from './flagship.js';

const surface = document.querySelector('#surface');
const controls = document.querySelector('#controls');
const toggle = document.querySelector('#backend-toggle');
const fallback = document.querySelector('#fallback');
const keys = document.querySelector('#keys');

export function fallbackToImage(error) {
  surface.hidden = controls.hidden = keys.hidden = true;
  fallback.hidden = false;
  const telemetry = document.querySelector('#telemetry');
  if (telemetry) telemetry.textContent = '';
  capability('Preview', message(error) + '. Showing the native capture.');
}

export async function start(url, size, setup) {
  if (!hasWasm) return fallbackToImage('Live controls are available in the WASM build');
  capability('Loading', 'Preparing the live demo…');
  const [wasm, font] = await Promise.all([
    wasmModule(url),
    asset(new URL('./fonts/InterVariable.ttf', import.meta.url), 'arrayBuffer'),
  ]);
  const app = new wasm.Demo(new Uint8Array(font), reducedMotion);
  let active;
  let pending = false;
  let failed = false;
  let previous;
  let requested;
  let unbind;
  const meter = createFrameMeter();
  const abort = new AbortController();
  const stop = (error) => {
    if (failed) return;
    failed = true;
    abort.abort();
    unbind?.();
    active?.cleanup?.();
    active?.renderer.free();
    app.free();
    fallbackToImage(error);
  };
  function wake() {
    if (!failed && !pending && !requested && !document.hidden) requested = requestAnimationFrame(frame);
  }
  function listen(target, type, action) {
    target.addEventListener(type, (event) => {
      try { action(event); wake(); } catch (error) { stop(error); }
    }, {signal: abort.signal});
  }
  let hooks;
  try {
    hooks = setup(app, listen, surface, new Uint8Array(font), abort.signal);
    unbind = bindGameInput(surface, {
      pointer(...args) {
        const consumed = hooks.pointer?.(...args) || app.pointer(...args);
        wake();
        return consumed;
      },
      keyboard(...args) {
        if (args[0] === 'Escape' && args[3]) {
          controls.querySelector('button:enabled')?.focus();
          return true;
        }
        const consumed = app.keyboard(...args) || hooks.keyboard?.(...args);
        wake();
        return consumed;
      },
      focus(focused) {
        if (!focused) {
          previous = undefined;
          meter.reset();
        }
        app.focus(focused);
        wake();
      },
    }, size, stop);
  } catch (error) {
    stop(error);
    return;
  }
  listen(document, 'visibilitychange', () => {
    previous = undefined;
    meter.reset();
    if (!document.hidden) wake();
  });
  for (const button of controls.querySelectorAll('[data-command]')) {
    listen(button, 'click', () => {
      previous = undefined;
      app.command(button.dataset.command);
    });
  }
  listen(toggle, 'click', () => switchTo(!active.gpu));

  async function switchTo(gpu, note = '') {
    pending = true;
    toggle.disabled = true;
    const element = canvas();
    const scale = gpu ? Math.min(2, devicePixelRatio || 1) : 1;
    const rendererAbort = new AbortController();
    const abortRenderer = () => rendererAbort.abort();
    abort.signal.addEventListener('abort', abortRenderer, {once: true});
    try {
      const renderer = gpu
        ? await wasm.Gpu.create(element, scale, () => {
            if (!failed && active?.renderer === renderer) wake();
          })
        : new wasm.Cpu(element);
      if (failed) {
        abortRenderer();
        renderer.free();
        return;
      }
      active?.cleanup?.();
      active?.renderer.free();
      if (!gpu) {
        element.addEventListener('contextrestored', () => {
          if (!failed && active?.renderer === renderer) {
            renderer.invalidate();
            wake();
          }
        }, {signal: rendererAbort.signal});
      }
      const dprQuery = window.matchMedia?.(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
      dprQuery?.addEventListener?.('change', () => {
        if (!failed && !pending && active?.renderer === renderer && active.gpu) {
          switchTo(true, hooks.status);
        }
      }, {once: true, signal: rendererAbort.signal});
      active = {gpu, element, renderer, scale, retries: 0, cleanup: abortRenderer};
      pending = false;
      previous = undefined;
      meter.reset();
      const name = gpu ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
      toggle.textContent = gpu ? 'Use CPU (Canvas2D)' : 'Use GPU (WebGPU)';
      toggle.disabled = !gpu && !navigator.gpu;
      capability(name, note || hooks.status, true);
      wake();
    } catch (error) {
      abortRenderer();
      if (gpu) return switchTo(false, 'WebGPU unavailable. ' + hooks.status);
      stop(error);
    }
  }

  // A calm reduced-motion tank and a paused or finished stream have no RAF loop.
  function frame(now) {
    requested = undefined;
    if (pending || failed || document.hidden) return;
    try {
      const frameStart = performance.now();
      const more = app.tick((now - (previous ?? now)) / 1000, active.scale);
      previous = more ? now : undefined;
      let ready;
      try {
        ready = active.renderer.present(app);
        if (!ready && ++active.retries > 90) throw new Error('Renderer timed out');
      } catch (error) {
        if (active.gpu) return switchTo(false, 'WebGPU interrupted. ' + hooks.status);
        throw error;
      }
      const frameMs = performance.now() - frameStart;
      if (ready) {
        active.retries = 0;
        if (surface.firstChild !== active.element) {
          surface.replaceChildren(active.element);
          surface.dataset.backend = active.gpu ? 'wgpu' : 'cpu';
          fallback.hidden = true;
          surface.hidden = controls.hidden = keys.hidden = false;
        }
      }
      let timing = ready ? meter.sample(now, frameMs) : null;
      if (!more) {
        meter.reset();
        if (ready && timing && !timing.updated) {
          timing = {fps: 0, ms: frameMs, updated: true};
        }
      }
      hooks.update(timing);
      if (more || !ready) wake();
    } catch (error) { stop(error); }
  }
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(!cpu && Boolean(navigator.gpu));
}
