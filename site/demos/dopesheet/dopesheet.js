import {bindStudioInput} from '../../assets/studio-input.js';
import {asset, canvas, capability, hasWasm, message, reducedMotion, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const announce = byId('a11y-announce');
const toggle = byId('backend-toggle');
const preset = byId('preset');
const mode = byId('mode');
const theme = byId('theme');
const cleanup = new AbortController();
const {signal} = cleanup;
const backends = new Map();
let wasm, studio, backend, observer, frame, deadline, lastAnnouncement;

function fallback(error) {
  if (signal.aborted) return;
  cleanup.abort();
  cancelAnimationFrame(frame);
  clearTimeout(deadline);
  observer?.disconnect();
  byId('telemetry').textContent = '';
  byId('workbench').hidden = true;
  byId('fallback').hidden = false;
  capability('Preview', message(error));
  for (const {renderer} of backends.values()) renderer.free();
  studio?.free();
}

function wake() {
  clearTimeout(deadline);
  if (frame === undefined && !signal.aborted && backend && !document.hidden) frame = requestAnimationFrame(draw);
}

function draw(now) {
  frame = undefined;
  try {
    const start = performance.now();
    const delay = studio.tick(now);
    const retry = backend.renderer.present(studio);
    const frameMs = performance.now() - start;
    const state = studio.telemetry();
    if (theme.value !== state.theme) theme.value = state.theme;
    if (preset.value !== state.preset) preset.value = state.preset;
    if (mode.value !== state.mode) mode.value = state.mode;
    const calls = state.draw_calls == null ? '' : ` · ${state.draw_calls} GPU draws`;
    const selected = `${state.selected} ${state.selected === 1 ? 'key' : 'keys'} selected`;
    const summary = `${state.timecode} · ${selected} · ${state.visible_curves} curve segments · ${state.draw_commands} commands · ${state.custom_materials} GPU materials${calls} · ${frameMs.toFixed(1)} ms/frame`;
    if (byId('telemetry').textContent !== summary) byId('telemetry').textContent = summary;
    const next = `${mode.selectedOptions[0].text}, ${state.playing ? 'playing' : 'paused'}, ${selected}, snap ${state.snapping ? 'on' : 'off'}, loop ${state.looping ? 'on' : 'off'}`;
    if (next !== lastAnnouncement) {
      announce.textContent = next;
      lastAnnouncement = next;
    }
    if (retry || delay === 0) wake();
    else if (delay !== undefined) deadline = setTimeout(wake, delay);
  } catch (error) {
    if (backend.name === 'WebGPU') {
      backends.delete(backend.name);
      backend.renderer.free();
      backend = undefined;
      switchTo('Canvas2D', error);
    } else fallback(error);
  }
}

async function switchTo(name, reason) {
  toggle.disabled = true;
  const reused = backends.has(name);
  try {
    if (!reused) {
      const element = canvas();
      const renderer = name === 'WebGPU'
        ? await wasm.DopesheetGpu.create(element, wake)
        : new wasm.DopesheetCpu(element);
      if (signal.aborted) { renderer.free(); return; }
      backends.set(name, {name, element, renderer});
    }
    const next = backends.get(name);
    next.renderer.activate(studio);
    backend = next;
    surface.replaceChildren(backend.element);
    surface.dataset.backend = name === 'WebGPU' ? 'gpu' : 'cpu';
    const label = name === 'WebGPU' ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
    toggle.textContent = name === 'WebGPU' ? 'Use CPU (Canvas2D)' : 'Use GPU (WebGPU)';
    toggle.disabled = !navigator.gpu;
    capability(label, reason ? `WebGPU unavailable. ${message(reason)}` : 'Animation Studio', true);
    wake();
  } catch (error) {
    if (name === 'WebGPU') {
      const dead = backends.get('WebGPU');
      if (dead) {
        backends.delete('WebGPU');
        if (backend === dead) backend = undefined;
        dead.renderer.free();
      }
      if (reused && !signal.aborted) return switchTo('WebGPU', reason);
      return switchTo('Canvas2D', error);
    }
    fallback(error);
  }
}

function resize() {
  studio.resize(surface.clientWidth, surface.clientHeight, window.devicePixelRatio || 1);
  wake();
}

function bindInput() {
  // A rejected edit (for example, a key collision) leaves the mounted timeline usable.
  const rejected = (error) => {
    byId('status').textContent = message(error);
    wake();
  };
  const on = bindStudioInput(studio, surface, signal, wake, rejected, () => (toggle.disabled ? theme : toggle).focus());
  on(theme, 'change', () => studio.set_theme(theme.value));
  on(mode, 'change', () => studio.set_mode(mode.value));
  on(preset, 'change', () => studio.set_preset(preset.value));
  on(byId('reset'), 'click', () => studio.set_preset(preset.value));
  on(byId('fit'), 'click', () => {
    surface.focus({preventScroll: true});
    studio.command('all');
  });
  on(toggle, 'click', () => switchTo(backend.name === 'WebGPU' ? 'Canvas2D' : 'WebGPU'));
  on(window, 'resize', resize);
  observer = new ResizeObserver(resize);
  observer.observe(surface);
}

async function start() {
  if (!hasWasm) return capability('Preview', 'This build does not include WebAssembly demos.');
  capability('Loading', 'Opening Animation Studio…');
  const [module, inter, mono] = await Promise.all([
    wasmModule(new URL('./pkg/dopesheet_web.js', import.meta.url)),
    ...['InterVariable.ttf', 'JetBrainsMonoVariable.ttf'].map((name) =>
      asset(new URL(`../../assets/fonts/${name}`, import.meta.url), 'arrayBuffer')),
  ]);
  wasm = module;
  studio = new wasm.DopesheetWeb(new Uint8Array(inter), new Uint8Array(mono), /Mac|iPhone|iPad/.test(navigator.platform), reducedMotion);
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(navigator.gpu && !cpu ? 'WebGPU' : 'Canvas2D');
  if (signal.aborted) return;
  byId('fallback').hidden = true;
  byId('workbench').hidden = false;
  resize();
  bindInput();
}

start().catch(fallback);
