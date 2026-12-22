import {asset, bindGameInput, canvas, capability, hasWasm, message, reducedMotion, wasmModule} from './flagship.js';

const surface = document.querySelector('#surface');
const controls = document.querySelector('#controls');
const toggle = document.querySelector('#backend-toggle');
const fallback = document.querySelector('#fallback');
const keys = document.querySelector('#keys');

export function fallbackToImage(error) {
  surface.hidden = controls.hidden = keys.hidden = true;
  fallback.hidden = false;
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
  const abort = new AbortController();
  const stop = (error) => {
    if (failed) return;
    failed = true;
    abort.abort();
    unbind?.();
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
  const hooks = setup(app, listen, surface, new Uint8Array(font), abort.signal);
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
      const consumed = hooks.keyboard?.(...args) || app.keyboard(...args);
      wake();
      return consumed;
    },
    focus(focused) {
      if (!focused) previous = undefined;
      app.focus(focused);
      wake();
    },
  }, size, stop);
  for (const button of controls.querySelectorAll('[data-command]')) {
    listen(button, 'click', () => app.command(button.dataset.command));
  }
  listen(toggle, 'click', () => switchTo(!active.gpu));

  async function switchTo(gpu, note = '') {
    pending = true;
    toggle.disabled = true;
    const element = canvas();
    const scale = gpu ? Math.min(2, devicePixelRatio || 1) : 1;
    try {
      const renderer = gpu ? await wasm.Gpu.create(element, scale) : new wasm.Cpu(element);
      if (failed) { renderer.free(); return; }
      active?.renderer.free();
      active = {gpu, element, renderer, scale, retries: 0};
      pending = false;
      previous = undefined;
      const name = gpu ? 'WebGPU' : 'Canvas2D';
      toggle.textContent = gpu ? 'Use Canvas2D' : 'Try WebGPU';
      toggle.disabled = !gpu && !navigator.gpu;
      capability(name, note || hooks.status, true);
      wake();
    } catch (error) {
      if (gpu) return switchTo(false, 'WebGPU unavailable. ' + hooks.status);
      stop(error);
    }
  }

  // A calm reduced-motion tank and a paused or finished stream have no RAF loop.
  function frame(now) {
    requested = undefined;
    if (pending || failed || document.hidden) return;
    try {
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
      if (ready) {
        active.retries = 0;
        if (surface.firstChild !== active.element) {
          surface.replaceChildren(active.element);
          surface.dataset.backend = active.gpu ? 'wgpu' : 'cpu';
          fallback.hidden = true;
          surface.hidden = controls.hidden = keys.hidden = false;
        }
      }
      hooks.update();
      if (more || !ready) wake();
    } catch (error) { stop(error); }
  }
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(!cpu && Boolean(navigator.gpu));
}
