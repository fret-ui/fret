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
    const state = graph.poll_hud_telemetry();
    if (state) {
      if (theme.value !== state.theme) theme.value = state.theme;
      const summary = `${state.zoom_pct}% · ${state.lod} · ${state.nodes} nodes · ${state.edges} edges · ${state.selected} selected`;
      if (byId('telemetry').textContent !== summary) byId('telemetry').textContent = summary;
      if (state.active_node_announcement !== undefined && state.active_node_announcement !== null) {
        if (lastAnnouncement === undefined) lastAnnouncement = state.active_node_announcement;
        else if (lastAnnouncement !== state.active_node_announcement) {
          lastAnnouncement = state.active_node_announcement;
          if (announce) announce.textContent = lastAnnouncement;
        }
      }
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
    toggle.textContent = name === 'WebGPU' ? 'Use Canvas2D' : 'Use WebGPU';
    toggle.disabled = !navigator.gpu;
    capability(name, reason ? `WebGPU unavailable. ${message(reason)}` : 'Shader Studio', true);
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

function modifiers(event) {
  return Number(event.shiftKey) | Number(event.ctrlKey) << 1 | Number(event.altKey) << 2 | Number(event.metaKey) << 3;
}

function buttonMask(button) {
  return button === 0 ? 1 : button === 1 ? 4 : button === 2 ? 2 : 0;
}

function position(event) {
  const bounds = surface.getBoundingClientRect();
  return [event.clientX - bounds.left, event.clientY - bounds.top];
}

function bindInput() {
  const pointers = new Map();
  const touches = new Map();
  let touchPinch;
  const on = (target, type, handler, options) => target.addEventListener(type, (event) => {
    try {
      graph.sync_clock(performance.now());
      handler(event);
      wake();
    } catch (error) { fallback(error); }
  }, {...options, signal});

  // Browsers encode trackpad magnification as a Ctrl+wheel sequence. End
  // precision gestures explicitly so the camera can settle and park.
  let gesture, endTimer;
  function finish(phase) {
    clearTimeout(endTimer);
    if (!gesture) return;
    const {pinch, x, y, bits} = gesture;
    gesture = undefined;
    graph.sync_clock(performance.now());
    if (pinch) graph.pinch(x, y, 0, phase);
    else graph.trackpad_scroll(x, y, 0, 0, bits, phase);
    wake();
  }
  signal.addEventListener('abort', () => clearTimeout(endTimer));

  function twoTouchMetrics() {
    const [[x1, y1], [x2, y2]] = [...touches.values()];
    return {cx: (x1 + x2) / 2, cy: (y1 + y2) / 2, dist: Math.hypot(x2 - x1, y2 - y1)};
  }

  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'pointerleave', 'lostpointercapture']) {
    on(surface, type, (event) => {
      const {pointerId: id, pointerType: device, button} = event;
      const [x, y] = position(event);
      const mods = modifiers(event);

      if (device === 'touch') {
        if (type === 'pointerdown') {
          if (touches.size >= 2) return;
          touches.set(id, [x, y]);
          if (touches.size === 2) {
            finish('end');
            event.preventDefault();
            surface.focus({preventScroll: true});
            surface.setPointerCapture(id);
            for (const [prevId, entry] of pointers.entries()) {
              graph.pointer('pointercancel', entry.device, prevId, entry.button, [entry.x, entry.y, 0, 0], mods);
            }
            pointers.clear();
            touchPinch = twoTouchMetrics();
            graph.pinch(touchPinch.cx, touchPinch.cy, 0, 'start');
            return;
          }
        } else if (type === 'pointermove' && touches.has(id)) {
          touches.set(id, [x, y]);
          if (touchPinch) {
            if (touches.size === 2) {
              const next = twoTouchMetrics();
              const delta = touchPinch.dist > 1 && next.dist > 1 ? Math.log(next.dist / touchPinch.dist) : 0;
              touchPinch = next;
              graph.pinch(next.cx, next.cy, delta, 'move');
            }
            return;
          }
        } else if (type === 'pointerup' || type === 'pointercancel' || type === 'lostpointercapture') {
          const tracked = touches.delete(id);
          if (tracked && touchPinch) {
            const phase = type === 'pointerup' ? 'end' : 'cancel';
            graph.pinch(touchPinch.cx, touchPinch.cy, 0, phase);
            touchPinch = undefined;
            if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
            return;
          }
          if (!pointers.has(id)) {
            if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
            return;
          }
        } else if (touchPinch) {
          return;
        }
      }

      if (type === 'pointerleave' && surface.hasPointerCapture(id)) return;
      if (type === 'lostpointercapture' && !pointers.has(id)) return;
      if (type === 'pointerdown') {
        finish('end');
        event.preventDefault();
        surface.focus({preventScroll: true});
        surface.setPointerCapture(id);
        pointers.set(id, {x, y, device, button, mask: buttonMask(button)});
        graph.pointer('pointerdown', device, id, button, [x, y, 0, 0], mods);
        return;
      }
      const entry = pointers.get(id);
      const px = entry ? entry.x : x;
      const py = entry ? entry.y : y;
      if (type === 'pointermove') {
        if (entry) {
          entry.x = x;
          entry.y = y;
          // Chorded mouse release: the initially captured button was released while another button stayed held.
          if (entry.mask !== 0 && (event.buttons & entry.mask) === 0) {
            pointers.delete(id);
            if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
            graph.pointer('pointerup', device, id, entry.button, [x, y, x - px, y - py], mods);
            return;
          }
        }
        graph.pointer('pointermove', device, id, button, [x, y, x - px, y - py], mods);
        return;
      }
      if (type === 'pointerup') {
        pointers.delete(id);
        if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
        const releaseButton = entry && entry.mask !== 0 && (event.buttons & entry.mask) === 0
          ? entry.button
          : button;
        graph.pointer('pointerup', device, id, releaseButton, [x, y, x - px, y - py], mods);
        return;
      }
      pointers.delete(id);
      const phase = type === 'lostpointercapture' ? 'pointercancel' : type;
      graph.pointer(phase, device, id, entry ? entry.button : button, [x, y, x - px, y - py], mods);
    });
  }
  on(surface, 'contextmenu', (event) => event.preventDefault());

  on(surface, 'wheel', (event) => {
    if (pointers.size > 0 || touchPinch) {
      finish('end');
      return;
    }
    const [x, y] = position(event);
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? surface.clientHeight : 1;
    const dx = event.deltaX * unit, dy = event.deltaY * unit;
    const bits = modifiers(event);
    const pinch = event.ctrlKey && event.deltaMode === 0;
    const precision = pinch || (event.deltaMode === 0 && (dx !== 0 || Math.abs(dy) < 40));
    if (gesture && (!precision || gesture.pinch !== pinch)) finish('end');
    let consumed = false;
    if (precision) {
      const phase = gesture ? 'move' : 'start';
      consumed = pinch
        ? graph.pinch(x, y, -dy / 100, phase)
        : graph.trackpad_scroll(x, y, dx, dy, bits, phase);
      if (consumed || gesture) {
        gesture = {pinch, x, y, bits};
        clearTimeout(endTimer);
        endTimer = setTimeout(() => finish('end'), 120);
      }
    } else {
      consumed = graph.wheel(x, y, dx, dy, bits);
    }
    if (consumed) event.preventDefault();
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
    if (touchPinch) {
      graph.pinch(touchPinch.cx, touchPinch.cy, 0, 'cancel');
      touchPinch = undefined;
    }
    for (const id of [...pointers.keys(), ...touches.keys()]) {
      if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
    }
    pointers.clear();
    touches.clear();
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
