import {bindStudioInput} from '../../assets/studio-input.js';
import {asset, canvas, capability, hasWasm, message, reducedMotion, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const announce = byId('a11y-announce');
const toggle = byId('backend-toggle');
const preset = byId('preset');
const filter = byId('filter');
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
  backends.clear();
  backend = undefined;
  studio?.free();
  studio = undefined;
}

function wake() {
  clearTimeout(deadline);
  if (frame === undefined && !signal.aborted && backend && !document.hidden) frame = requestAnimationFrame(draw);
}

function draw(now) {
  frame = undefined;
  if (signal.aborted || !backend || backend.lost) return;
  try {
    const start = performance.now();
    const delay = studio.tick(now);
    const retry = backend.renderer.present(studio);
    const frameMs = performance.now() - start;
    const state = studio.telemetry();
    if (theme.value !== state.theme) theme.value = state.theme;
    if (preset.value !== state.preset) preset.value = state.preset;
    byId('filter-controls').hidden = !state.filter;
    if (state.filter && filter.value !== state.filter) filter.value = state.filter;
    if (surface.dataset.cursor !== state.cursor) surface.dataset.cursor = state.cursor;
    const calls = state.draw_calls == null ? '' : ` · ${state.draw_calls} GPU draws`;
    const selected = `${state.selected.toLocaleString()} ${state.unit} selected`;
    const next = `${preset.selectedOptions[0].text} · ${state.summary} · ${selected}`;
    const summary = `${next} · ${state.draw_commands} commands${calls} · ${frameMs.toFixed(1)} ms/frame`;
    if (byId('telemetry').textContent !== summary) byId('telemetry').textContent = summary;
    // Visible row ranges change on every scroll. Only announce user actions.
    const announcement = [preset.selectedOptions[0].text, state.filter, state.focus_label, selected]
      .filter(Boolean).join(' · ');
    if (announcement !== lastAnnouncement) {
      announce.textContent = announcement;
      lastAnnouncement = announcement;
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
  if (signal.aborted) return;
  toggle.disabled = true;
  const reused = backends.has(name);
  try {
    if (!reused) {
      const element = canvas();
      const renderer = name === 'WebGPU'
        ? await wasm.TableGpu.create(element, wake)
        : new wasm.TableCpu(element);
      if (signal.aborted) { renderer.free(); return; }
      const entry = {name, element, renderer, lost: false};
      if (name === 'Canvas2D') {
        element.addEventListener('contextlost', (event) => {
          event.preventDefault();
          entry.lost = true;
        }, {signal});
        element.addEventListener('contextrestored', () => {
          entry.lost = false;
          renderer.invalidate();
          if (backend === entry) wake();
        }, {signal});
      }
      backends.set(name, entry);
    }
    const next = backends.get(name);
    next.renderer.activate(studio);
    backend = next;
    surface.replaceChildren(backend.element);
    surface.dataset.backend = name === 'WebGPU' ? 'gpu' : 'cpu';
    const label = name === 'WebGPU' ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
    toggle.textContent = name === 'WebGPU' ? 'Use CPU (Canvas2D)' : 'Use GPU (WebGPU)';
    toggle.disabled = !navigator.gpu;
    capability(label, reason ? `WebGPU unavailable. ${message(reason)}` : 'Asset workbench', true);
    wake();
  } catch (error) {
    if (signal.aborted) return;
    if (name === 'WebGPU') {
      const dead = backends.get('WebGPU');
      if (dead) {
        backends.delete('WebGPU');
        if (backend === dead) backend = undefined;
        dead.renderer.free();
      }
      if (reused) return switchTo('WebGPU', reason);
      return switchTo('Canvas2D', error);
    }
    fallback(error);
  }
}

function resize() {
  if (signal.aborted) return;
  studio.resize(surface.clientWidth, surface.clientHeight, window.devicePixelRatio || 1);
  wake();
}

function bindInput() {
  const rejected = (error) => {
    byId('status').textContent = message(error);
    wake();
  };
  // The shared input adapter calls exit after every Escape, even a consumed one.
  let leave = true;
  surface.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') leave = !studio.has_selection_or_drag();
  }, {signal});
  const on = bindStudioInput(studio, surface, signal, wake, rejected, () => {
    if (leave) preset.focus();
  });
  on(theme, 'change', () => studio.set_theme(theme.value));
  on(byId('direction'), 'change', (event) => studio.set_rtl(event.target.value === 'rtl'));
  on(filter, 'change', () => studio.set_filter(filter.value));
  on(preset, 'change', () => studio.set_preset(preset.value));
  on(byId('reset'), 'click', () => studio.set_preset(preset.value));
  on(byId('select-all'), 'click', () => studio.select_all());
  on(byId('clear-selection'), 'click', () => studio.clear_selection());
  on(toggle, 'click', () => switchTo(backend.name === 'WebGPU' ? 'Canvas2D' : 'WebGPU'));
  on(window, 'resize', resize);
  observer = new ResizeObserver(resize);
  observer.observe(surface);
}

async function start() {
  if (!hasWasm) return capability('Preview', 'This build does not include WebAssembly demos.');
  capability('Loading', 'Opening Asset workbench…');
  const [module, inter, mono] = await Promise.all([
    wasmModule(new URL('./pkg/table_web.js', import.meta.url)),
    ...['InterVariable.ttf', 'JetBrainsMonoVariable.ttf'].map((name) =>
      asset(new URL(`../../assets/fonts/${name}`, import.meta.url), 'arrayBuffer')),
  ]);
  wasm = module;
  studio = new wasm.TableWeb(new Uint8Array(inter), new Uint8Array(mono), /Mac|iPhone|iPad/.test(navigator.platform), reducedMotion);
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(navigator.gpu && !cpu ? 'WebGPU' : 'Canvas2D');
  if (signal.aborted) return;
  byId('fallback').hidden = true;
  byId('workbench').hidden = false;
  resize();
  bindInput();
}

start().catch(fallback);
