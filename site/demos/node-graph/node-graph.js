import {bindStudioInput} from '../../assets/studio-input.js';
import {asset, canvas, capability, hasWasm, message, reducedMotion, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const viewport = byId('viewport');
const announce = byId('a11y-announce');
const toggle = byId('backend-toggle');
const inspect = byId('inspect');
const theme = byId('theme');
const cleanup = new AbortController();
const {signal} = cleanup;
const backends = new Map();
let wasm, graph, backend, observer, frame, deadline, lastAnnouncement;
let lastHud = '';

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
  graph?.free();
}

function wake() {
  clearTimeout(deadline);
  if (frame === undefined && !signal.aborted && backend && !document.hidden) frame = requestAnimationFrame(draw);
}

function draw(now) {
  frame = undefined;
  try {
    const start = performance.now();
    const delay = graph.tick(now);
    const retry = backend.renderer.present(graph);
    const frameMs = performance.now() - start;
    const state = graph.poll_hud_telemetry();
    if (state) {
      if (theme.value !== state.theme) theme.value = state.theme;
      lastHud = `${state.zoom_pct}% · ${state.lod} · ${state.nodes} nodes · ${state.edges} edges · ${state.selected} selected`;
      if (state.active_node_announcement !== undefined && state.active_node_announcement !== null) {
        if (lastAnnouncement === undefined) lastAnnouncement = state.active_node_announcement;
        else if (lastAnnouncement !== state.active_node_announcement) {
          lastAnnouncement = state.active_node_announcement;
          if (announce) announce.textContent = lastAnnouncement;
        }
      }
    }
    if (lastHud) {
      const summary = `${lastHud} · ${frameMs.toFixed(1)} ms/frame`;
      if (byId('telemetry').textContent !== summary) byId('telemetry').textContent = summary;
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
  try {
    if (!backends.has(name)) {
      const element = canvas();
      const renderer = name === 'WebGPU'
        ? await wasm.GraphGpu.create(element, wake)
        : new wasm.GraphCpu(element);
      if (signal.aborted) { renderer.free(); return; }
      backends.set(name, {name, element, renderer});
    }
    const next = backends.get(name);
    next.renderer.activate(graph);
    backend = next;
    surface.replaceChildren(backend.element);
    surface.dataset.backend = name === 'WebGPU' ? 'gpu' : 'cpu';
    const label = name === 'WebGPU' ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
    toggle.textContent = name === 'WebGPU' ? 'Use CPU (Canvas2D)' : 'Use GPU (WebGPU)';
    toggle.disabled = !navigator.gpu;
    capability(label, reason ? `WebGPU unavailable. ${message(reason)}` : 'Shader Studio', true);
    wake();
  } catch (error) {
    if (name === 'WebGPU') {
      const dead = backends.get('WebGPU');
      if (dead) {
        backends.delete('WebGPU');
        if (backend === dead) backend = undefined;
        dead.renderer.free();
      }
      return switchTo('Canvas2D', error);
    }
    fallback(error);
  }
}

function resize() {
  graph.resize(surface.clientWidth, surface.clientHeight, window.devicePixelRatio || 1);
  wake();
}

function bindInput() {
  const on = bindStudioInput(graph, surface, signal, wake, fallback, () => (toggle.disabled ? theme : toggle).focus());
  on(theme, 'change', () => graph.command(theme.value));
  for (const id of ['fit', 'reset']) on(byId(id), 'click', () => {
    surface.focus({preventScroll: true});
    graph.command(id);
  });
  on(inspect, 'click', () => { viewport.scrollLeft = viewport.scrollLeft > 0 ? 0 : viewport.scrollWidth; });
  viewport.addEventListener('scroll', () => {
    inspect.textContent = viewport.scrollLeft > 0 ? 'Show graph' : 'Show inspector';
  }, {signal});
  on(toggle, 'click', () => switchTo(backend.name === 'WebGPU' ? 'Canvas2D' : 'WebGPU'));
  on(window, 'resize', resize);
  observer = new ResizeObserver(resize);
  observer.observe(surface);
}

async function start() {
  if (!hasWasm) return capability('Preview', 'This build does not include WebAssembly demos.');
  capability('Loading', 'Opening Shader Studio…');
  const [module, inter, mono] = await Promise.all([
    wasmModule(new URL('./pkg/node_graph_web.js', import.meta.url)),
    ...['InterVariable.ttf', 'JetBrainsMonoVariable.ttf'].map((name) =>
      asset(new URL(`../../assets/fonts/${name}`, import.meta.url), 'arrayBuffer')),
  ]);
  wasm = module;
  graph = new wasm.NodeGraphWeb(new Uint8Array(inter), new Uint8Array(mono), /Mac|iPhone|iPad/.test(navigator.platform), reducedMotion);
  const cpu = new URLSearchParams(location.search).get('backend') === 'cpu';
  await switchTo(navigator.gpu && !cpu ? 'WebGPU' : 'Canvas2D');
  if (signal.aborted) return;
  byId('fallback').hidden = true;
  byId('workbench').hidden = false;
  resize();
  bindInput();
}

start().catch(fallback);
