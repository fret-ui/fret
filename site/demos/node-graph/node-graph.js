import {asset, canvas, capability, hasWasm, message, reducedMotion, wasmModule} from '../../assets/flagship.js';

const byId = (id) => document.getElementById(id);
const surface = byId('surface');
const viewport = byId('viewport');
const toggle = byId('backend-toggle');
const inspect = byId('inspect');
const theme = byId('theme');
const cleanup = new AbortController();
const {signal} = cleanup;
const backends = new Map();
let wasm, graph, backend, observer, frame, deadline;

function fallback(error) {
  if (signal.aborted) return;
  cleanup.abort();
  cancelAnimationFrame(frame);
  clearTimeout(deadline);
  observer?.disconnect();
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
    const delay = graph.tick(now);
    const retry = backend.renderer.present(graph);
    const state = graph.telemetry();
    if (theme.value !== state.theme) theme.value = state.theme;
    const summary = `${state.zoom_pct}% · ${state.lod} · ${state.nodes} nodes · ${state.edges} edges · ${state.selected} selected`;
    if (byId('telemetry').textContent !== summary) byId('telemetry').textContent = summary;
    if (retry || delay === 0) wake();
    else if (delay !== undefined) deadline = setTimeout(wake, delay);
  } catch (error) {
    if (backend.name === 'WebGPU') {
      backends.delete(backend.name);
      backend.renderer.free();
      switchTo('Canvas2D', error);
    } else fallback(error);
  }
}

async function switchTo(name, reason) {
  toggle.disabled = true;
  try {
    if (!backends.has(name)) {
      const element = canvas();
      const renderer = name === 'WebGPU' ? await wasm.GraphGpu.create(element) : new wasm.GraphCpu(element);
      if (signal.aborted) { renderer.free(); return; }
      backends.set(name, {name, element, renderer});
    }
    backend = backends.get(name);
    backend.renderer.activate(graph);
    surface.replaceChildren(backend.element);
    surface.dataset.backend = name === 'WebGPU' ? 'gpu' : 'cpu';
    toggle.textContent = name === 'WebGPU' ? 'Use Canvas2D' : 'Use WebGPU';
    toggle.disabled = !navigator.gpu;
    capability(name, reason ? `WebGPU unavailable. ${message(reason)}` : 'Shader Studio', true);
    wake();
  } catch (error) {
    if (name === 'WebGPU') return switchTo('Canvas2D', error);
    fallback(error);
  }
}

function resize() {
  graph.resize(surface.clientWidth, surface.clientHeight, window.devicePixelRatio || 1);
  wake();
}

function modifiers(event) {
  return Number(event.shiftKey) | Number(event.ctrlKey) << 1 | Number(event.altKey) << 2 | Number(event.metaKey) << 3;
}

function position(event) {
  const bounds = surface.getBoundingClientRect();
  return [event.clientX - bounds.left, event.clientY - bounds.top];
}

function bindInput() {
  const pointers = new Map();
  const on = (target, type, handler, options) => target.addEventListener(type, (event) => {
    try { handler(event); wake(); } catch (error) { fallback(error); }
  }, {...options, signal});
  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'pointerleave', 'lostpointercapture']) {
    on(surface, type, (event) => {
      const {pointerId: id, pointerType: device, button} = event;
      if (type === 'pointerleave' && surface.hasPointerCapture(id)) return;
      if (type === 'lostpointercapture' && !pointers.has(id)) return;
      if (type === 'pointerdown') {
        event.preventDefault();
        surface.focus({preventScroll: true});
        surface.setPointerCapture(id);
      }
      const [x, y] = position(event);
      const [px, py] = pointers.get(id) ?? [x, y];
      if (type === 'pointerdown' || type === 'pointermove') pointers.set(id, [x, y]);
      else pointers.delete(id);
      const phase = type === 'lostpointercapture' ? 'pointercancel' : type;
      graph.pointer(phase, device, id, button, [x, y, x - px, y - py], modifiers(event));
    });
  }
  on(surface, 'contextmenu', (event) => event.preventDefault());

  // Browsers encode trackpad magnification as a Ctrl+wheel sequence. End
  // precision gestures explicitly so the camera can settle and park.
  let gesture, endTimer;
  function finish(phase) {
    clearTimeout(endTimer);
    if (!gesture) return;
    const {pinch, x, y, bits} = gesture;
    gesture = undefined;
    if (pinch) graph.pinch(x, y, 0, phase);
    else graph.trackpad_scroll(x, y, 0, 0, bits, phase);
    wake();
  }
  signal.addEventListener('abort', () => clearTimeout(endTimer));
  on(surface, 'wheel', (event) => {
    const [x, y] = position(event);
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? surface.clientHeight : 1;
    const dx = event.deltaX * unit, dy = event.deltaY * unit;
    const bits = modifiers(event);
    const pinch = event.ctrlKey && event.deltaMode === 0;
    const precision = pinch || (event.deltaMode === 0 && (dx !== 0 || Math.abs(dy) < 40));
    if (gesture && (!precision || gesture.pinch !== pinch)) finish('end');
    if (precision) {
      const phase = gesture ? 'move' : 'start';
      gesture = {pinch, x, y, bits};
      if (pinch) graph.pinch(x, y, -dy / 100, phase);
      else graph.trackpad_scroll(x, y, dx, dy, bits, phase);
      clearTimeout(endTimer);
      endTimer = setTimeout(() => finish('end'), 120);
    } else graph.wheel(x, y, dx, dy, bits);
    event.preventDefault();
  }, {passive: false});

  for (const type of ['keydown', 'keyup']) {
    on(surface, type, (event) => {
      if (event.isComposing) return;
      const key = event.code === 'Digit0' || event.code === 'Numpad0' ? '0' : event.key;
      const consumed = type === 'keydown'
        ? graph.key_down(key, event.code, modifiers(event), event.repeat)
        : graph.key_up(key, event.code, modifiers(event));
      if (consumed || [' ', 'Backspace', 'Delete'].includes(key)) event.preventDefault();
      if (type === 'keydown' && key === 'Escape') (toggle.disabled ? theme : toggle).focus();
    });
  }
  function blur() {
    finish('cancel');
    for (const id of pointers.keys()) if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
    pointers.clear();
    graph.window_focus(false);
  }
  on(window, 'blur', blur);
  on(window, 'focus', () => graph.window_focus(true));
  on(surface, 'blur', blur);
  on(surface, 'focus', () => graph.window_focus(true));
  on(document, 'visibilitychange', () => document.hidden ? blur() : graph.window_focus(document.hasFocus()));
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
