import {hasWasm} from './site-build.js';

export const params = new URLSearchParams(location.search);
export const isMac = /(Mac|iPhone|iPad|iPod)/i.test(navigator.platform || navigator.userAgent);
export const primaryModifier = (event) => isMac ? event.metaKey : event.ctrlKey;

export async function readAsset(url, as = 'text') {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Could not load ${url.pathname.split('/').pop()} (${response.status})`);
  return response[as]();
}

export function showError(status, error) {
  status.textContent = error?.message || String(error);
}

export function routeMode(mode) {
  const requested = params.get('demo');
  const route = requested === 'story' ? 'gallery' : requested;
  if (route === mode || !['playground', 'gallery'].includes(route)) return mode;
  const url = new URL(`../${route}/`, location.href);
  url.search = location.search;
  url.hash = location.hash;
  location.replace(url);
  return null;
}

export function bindPreferences(apply) {
  const choices = [...document.querySelectorAll('[data-theme-choice]')];
  const densityChoices = [...document.querySelectorAll('[data-density-choice]')];
  const scaleChoices = [...document.querySelectorAll('[data-scale-choice]')];
  const scaleSelect = document.querySelector('#text-scale');
  const rtlButton = document.querySelector('#rtl');
  const themes = ['dark', 'light', 'pine', 'hc'];
  const densities = ['compact', 'regular', 'comfortable'];
  const scales = [1, 1.25, 1.5, 2];
  let theme = params.get('theme');
  if (!themes.includes(theme)) theme = 'dark';
  let density = params.get('density');
  if (!densities.includes(density)) density = 'regular';
  let rtl = params.get('dir') === 'rtl';
  const parsedScale = Number(params.get('scale'));
  let scale = scales.includes(parsedScale) ? parsedScale : 1;
  const sync = (userInitiated = false) => {
    for (const button of choices) button.setAttribute('aria-pressed', String(button.dataset.themeChoice === theme));
    for (const button of densityChoices) button.setAttribute('aria-pressed', String(button.dataset.densityChoice === density));
    for (const button of scaleChoices) button.setAttribute('aria-pressed', String(Number(button.dataset.scaleChoice) === scale));
    if (scaleSelect) scaleSelect.value = String(scale);
    rtlButton?.setAttribute('aria-pressed', String(rtl));
    apply(theme, rtl, scale, density, userInitiated);
  };
  for (const button of choices) {
    button.addEventListener('click', () => {
      const next = button.dataset.themeChoice;
      if (themes.includes(next)) {
        theme = next;
        sync(true);
      }
    });
  }
  for (const button of densityChoices) {
    button.addEventListener('click', () => {
      const next = button.dataset.densityChoice;
      if (densities.includes(next)) {
        density = next;
        sync(true);
      }
    });
  }
  for (const button of scaleChoices) {
    button.addEventListener('click', () => {
      const next = Number(button.dataset.scaleChoice);
      if (scales.includes(next)) {
        scale = next;
        sync(true);
      }
    });
  }
  scaleSelect?.addEventListener('change', () => {
    const next = Number(scaleSelect.value);
    if (scales.includes(next)) {
      scale = next;
      sync(true);
    }
  });
  rtlButton?.addEventListener('click', () => { rtl = !rtl; sync(true); });
  window.addEventListener('message', (event) => {
    if (event.source !== window.parent && event.source !== window) return;
    let changed = false;
    if (themes.includes(event.data?.theme)) {
      theme = event.data.theme;
      changed = true;
    }
    if (densities.includes(event.data?.density)) {
      density = event.data.density;
      changed = true;
    }
    if (changed) sync(true);
  });
  sync.state = () => ({theme, rtl, scale, density});
  sync.setTheme = (next, userInitiated = false) => {
    if (themes.includes(next) && next !== theme) {
      theme = next;
      sync(userInitiated);
    }
  };
  sync(false);
  return sync;
}

export function bindCustomizerPopover() {
  const trigger = document.querySelector('#customizer-toggle');
  const popover = document.querySelector('#customizer-popover');
  if (!trigger || !popover) return;
  const setOpen = (open) => {
    popover.hidden = !open;
    trigger.setAttribute('aria-expanded', String(open));
  };
  trigger.addEventListener('click', (event) => {
    event.stopPropagation();
    setOpen(popover.hidden);
  });
  document.addEventListener('click', (event) => {
    if (!popover.hidden && !popover.contains(event.target) && event.target !== trigger) {
      setOpen(false);
    }
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !popover.hidden) {
      setOpen(false);
      trigger.focus();
    }
  });
}

export function bindCommandPalette(getItems, onSelect) {
  const trigger = document.querySelector('#cmdk-trigger');
  const modal = document.querySelector('#cmdk-modal');
  const input = document.querySelector('#cmdk-input');
  const list = document.querySelector('#cmdk-list');
  const empty = document.querySelector('#cmdk-empty');
  if (!modal || !input || !list) return {open: () => {}, close: () => {}};

  const kbd = trigger?.querySelector('kbd');
  if (kbd) kbd.textContent = isMac ? '⌘K' : 'Ctrl+K';

  let visible = [];
  let active = 0;
  let opener = null;

  const focusables = () => [...modal.querySelectorAll(
    'input:not([disabled]):not([hidden]), button:not([disabled]):not([hidden]), [tabindex]:not([tabindex="-1"]):not([hidden])'
  )].filter((el) => el.offsetParent !== null);

  const isEditable = (target) => target instanceof HTMLElement && (
    target.tagName === 'TEXTAREA' ||
    target.tagName === 'INPUT' ||
    target.tagName === 'SELECT' ||
    target.isContentEditable
  );

  const render = () => {
    const q = input.value.trim().toLowerCase();
    const items = getItems();
    visible = items.filter((item) =>
      !q || [item.title, item.category, item.id, item.hint || ''].join(' ').toLowerCase().includes(q)
    );
    active = Math.min(active, Math.max(0, visible.length - 1));
    list.replaceChildren(...visible.map((item, idx) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'cmdk-item';
      btn.setAttribute('role', 'option');
      btn.setAttribute('aria-selected', String(idx === active));
      const title = document.createElement('span');
      title.className = 'cmdk-item-title';
      title.textContent = item.title;
      const meta = document.createElement('span');
      meta.className = 'cmdk-item-meta';
      meta.textContent = item.category;
      btn.append(title, meta);
      btn.addEventListener('mouseenter', () => {
        active = idx;
        updateActive();
      });
      btn.addEventListener('focus', () => {
        active = idx;
        updateActive();
      });
      btn.addEventListener('click', () => {
        close(false);
        onSelect(item);
      });
      return btn;
    }));
    if (empty) empty.hidden = visible.length > 0;
  };

  const updateActive = () => {
    [...list.children].forEach((el, idx) => {
      el.setAttribute('aria-selected', String(idx === active));
      if (idx === active) el.scrollIntoView({block: 'nearest'});
    });
  };

  const open = () => {
    if (!modal.hidden) return;
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    modal.hidden = false;
    input.value = '';
    active = 0;
    render();
    input.focus();
  };

  const close = (restoreFocus = true) => {
    if (modal.hidden) return;
    modal.hidden = true;
    const returnTarget = opener;
    opener = null;
    if (restoreFocus && returnTarget && returnTarget.isConnected) {
      returnTarget.focus();
    }
  };

  trigger?.addEventListener('click', open);
  modal.addEventListener('click', (event) => {
    if (event.target === modal) close(true);
  });
  input.addEventListener('input', () => {
    active = 0;
    render();
  });
  modal.addEventListener('keydown', (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
    if (event.key === 'Tab') {
      const items = focusables();
      if (!items.length) {
        event.preventDefault();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
      return;
    }
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      if (visible.length) {
        active = (active + 1) % visible.length;
        updateActive();
      }
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      if (visible.length) {
        active = (active - 1 + visible.length) % visible.length;
        updateActive();
      }
    } else if (event.key === 'Enter' && document.activeElement === input && visible[active]) {
      event.preventDefault();
      const chosen = visible[active];
      close(false);
      onSelect(chosen);
    }
  });
  document.addEventListener('keydown', (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
      if (modal.hidden && isEditable(event.target)) return;
      event.preventDefault();
      if (modal.hidden) open();
      else close(true);
    }
  });
  return {open, close};
}

function modifiers(event) {
  return Number(event.shiftKey) | (Number(event.ctrlKey) << 1) | (Number(event.altKey) << 2) |
    (Number(event.metaKey) << 3) | (Number(event.getModifierState('CapsLock')) << 4) |
    (Number(event.getModifierState('NumLock')) << 5);
}

async function fetchWasmWithProgress(wasmUrl, onProgress) {
  const response = await fetch(wasmUrl);
  if (!response.ok) throw new Error(`Could not load WASM runtime (${response.status})`);
  const total = Number(response.headers.get('content-length')) || 0;
  if (!response.body || typeof ReadableStream !== 'function') {
    onProgress?.({phase: 'compiling', ratio: 0.9, label: 'Compiling WebAssembly…', detail: ''});
    return response;
  }
  let loaded = 0;
  const reader = response.body.getReader();
  const stream = new ReadableStream({
    async pull(controller) {
      const {done, value} = await reader.read();
      if (done) {
        onProgress?.({
          phase: 'compiling',
          ratio: 0.92,
          label: 'Compiling WebAssembly…',
          detail: `${(loaded / 1048576).toFixed(1)} MB`,
        });
        controller.close();
        return;
      }
      loaded += value.byteLength;
      const ratio = total > 0
        ? Math.min(0.88, (loaded / total) * 0.88)
        : Math.min(0.82, 0.08 + loaded / (20 * 1048576));
      const mb = (loaded / 1048576).toFixed(1);
      const detail = total > 0
        ? `${mb} / ${(total / 1048576).toFixed(1)} MB (${Math.min(100, Math.round((loaded / total) * 100))}%)`
        : `${mb} MB`;
      onProgress?.({phase: 'downloading', ratio, label: 'Loading WebGPU / Canvas2D runtime…', detail});
      controller.enqueue(value);
    },
    cancel(reason) {
      return reader.cancel(reason);
    },
  });
  return new Response(stream, {
    status: response.status,
    statusText: response.statusText,
    headers: {'Content-Type': 'application/wasm'},
  });
}

export function formatFrameTime(sample) {
  const ms = sample?.frameMs;
  if (ms == null || !Number.isFinite(ms)) return '— ms';
  return ms < 10 ? `${ms.toFixed(2)} ms` : `${ms.toFixed(1)} ms`;
}

const CJK_RE = /[\u3000-\u9FFF\uF900-\uFAFF]/;

export class PlayerView {
  static async load(mode, onSample = () => {}, onProgress = null) {
    if (!hasWasm) return null;
    const moduleUrl = new URL('../demos/playground/pkg/fret_web_player.js', import.meta.url);
    const wasmUrl = new URL('../demos/playground/pkg/fret_web_player_bg.wasm', import.meta.url);
    const uiFont = new URL('./fonts/InterVariable.ttf', import.meta.url);
    const monoFont = new URL('./fonts/JetBrainsMonoVariable.ttf', import.meta.url);
    onProgress?.({phase: 'starting', ratio: 0.04, label: 'Loading WebGPU / Canvas2D runtime…', detail: ''});
    const [wasm, trackedWasm, inter, mono] = await Promise.all([
      import(moduleUrl),
      onProgress ? fetchWasmWithProgress(wasmUrl, onProgress) : Promise.resolve(undefined),
      readAsset(uiFont, 'arrayBuffer'),
      readAsset(monoFont, 'arrayBuffer'),
    ]);
    await (trackedWasm ? wasm.default({module_or_path: trackedWasm}) : wasm.default());
    onProgress?.({phase: 'ready', ratio: 0.98, label: 'Initializing WebGPU…', detail: ''});
    const monoBytes = new Uint8Array(mono);
    const player = new wasm.WebPlayer(new Uint8Array(inter), monoBytes, mode, isMac);
    return new PlayerView(wasm, player, onSample, monoBytes);
  }

  constructor(wasm, player, onSample, monoBytes) {
    this.monoBytes = monoBytes;
    this.wasm = wasm;
    this.player = player;
    this.onSample = onSample;
    this.surface = document.querySelector('#surface');
    this.ime = document.querySelector('#ime-input');
    this.toggle = document.querySelector('#backend-toggle');
    this.backendName = document.querySelector('#backend-name');
    this.status = document.querySelector('#player-status');
    this.placeholder = document.querySelector('#player-placeholder');
    this.lastSampleAt = -Infinity;
    this.activeFrameMsSum = 0;
    this.activeFrameCount = 0;
    this.lastActiveFrameMs = null;
    this.pointers = new Map();
    this.cjkFontPromise = null;
    this.cjkFontLoaded = false;
    this.lastSource = null;
    this.toggle.addEventListener('pointerdown', (event) => event.preventDefault());
    this.toggle.addEventListener('click', (event) => {
      const opt = event.target?.closest?.('[data-opt]')?.dataset.opt;
      const target = (opt === 'wgpu' || opt === 'cpu')
        ? opt
        : (this.active?.kind === 'wgpu' ? 'cpu' : 'wgpu');
      this.setBackend(target);
    });
    this.bindInput();
    this.measure();
  }

  async ensureCjkFont(source) {
    if (
      this.cjkFontLoaded ||
      !source ||
      !CJK_RE.test(source) ||
      typeof this.player.register_font !== 'function'
    ) {
      return false;
    }
    if (!this.cjkFontPromise) {
      const cjkUrl = new URL('../demos/three-kingdoms/fonts/NotoSansSC-Menu.ttf', import.meta.url);
      this.cjkFontPromise = readAsset(cjkUrl, 'arrayBuffer')
        .then((buf) => {
          this.player.register_font(new Uint8Array(buf));
          this.cjkFontLoaded = true;
          return true;
        })
        .catch(() => {
          this.cjkFontPromise = null;
          return false;
        });
    }
    return this.cjkFontPromise;
  }

  loadFresh(source) {
    this.player.reset?.();
    this.lastSampleAt = -Infinity;
    this.activeFrameMsSum = 0;
    this.activeFrameCount = 0;
    this.lastActiveFrameMs = null;
    return this.loadSource(source);
  }

  loadSource(source) {
    this.lastSource = source;
    if (!this.cjkFontLoaded && CJK_RE.test(source)) {
      this.ensureCjkFont(source).then((registered) => {
        if (registered && this.lastSource === source) {
          this.player.reload(source);
        }
      });
    }
    this.measure();
    const result = this.player.reload(source);
    if (!result.diagnostics.length) {
      this.frameError = null;
      this.syncEditor();
      if (!this.started) {
        this.started = true;
        this.player.window_focus(!document.hidden && document.hasFocus());
        requestAnimationFrame((now) => this.frame(now));
        const requested = params.get('backend');
        this.setBackend(requested === 'cpu' ? 'cpu' : 'wgpu');
      }
    }
    return result;
  }

  async makeBackend(kind) {
    const canvas = document.createElement('canvas');
    canvas.setAttribute('aria-hidden', 'true');
    const renderer = kind === 'wgpu' ? await this.wasm.GpuPresenter.create(canvas) : new this.wasm.CpuPresenter(canvas);
    return {kind, canvas, renderer, remaining: 3000};
  }

  async setBackend(kind, note = '') {
    if (this.switching || (this.active?.kind === kind && !note)) return;
    this.switching = true;
    this.toggle.disabled = true;
    this.status.textContent = kind === 'wgpu' ? 'Requesting WebGPU (GPU)…' : 'Starting Canvas2D (CPU)…';
    try {
      if (kind === 'wgpu') {
        try {
          if (!navigator.gpu) throw new Error('WebGPU is unavailable');
          this.pending = await this.makeBackend('wgpu');
        } catch (error) {
          note = error?.message || 'WebGPU could not start';
          if (this.active?.kind === 'cpu') {
            this.status.textContent = `${note}. Canvas2D (CPU) remains active.`;
            return;
          }
        }
      }
      this.pending ??= await this.makeBackend('cpu');
      this.pending.note = note;
    } catch (error) {
      this.showFallback(error);
    } finally {
      if (!this.pending) this.finishSwitch();
    }
  }

  finishSwitch() {
    this.switching = false;
    this.toggle.disabled = false;
  }

  showFallback(error) {
    showError(this.status, error);
    if (!this.active) {
      this.placeholder.hidden = false;
      this.placeholder.querySelector('p').textContent = 'The renderer could not start. Use the backend button to retry.';
    }
  }

  measure() {
    const width = this.surface.clientWidth;
    const height = this.surface.clientHeight;
    if (!width || !height) return;
    this.player.resize(width, height, window.devicePixelRatio || 1);
  }

  reportDraw(renderer) {
    const draw = renderer.present(this.player);
    if (!draw) return false;
    this.drawCalls = draw.draw_calls;
    this.psoSwitches = draw.pso_switches;
    draw.free();
    return true;
  }

  present(now) {
    const pending = this.pending;
    if (pending) {
      try {
        if (this.reportDraw(pending.renderer)) {
          this.active?.canvas.replaceWith(pending.canvas);
          this.active?.renderer.free();
          this.active = pending;
          if (!pending.canvas.isConnected) this.surface.prepend(pending.canvas);
          this.placeholder.hidden = true;
          this.pending = null;
          this.finishSwitch();
          const name = pending.kind === 'wgpu' ? 'WebGPU (GPU)' : 'Canvas2D (CPU)';
          this.surface.dataset.backend = pending.kind;
          this.backendName.textContent = name;
          this.toggle.dataset.activeBackend = pending.kind;
          this.toggle.setAttribute('aria-label', `GPU (WebGPU) ⇄ CPU (Canvas2D). Active renderer ${name}`);
          this.status.textContent = pending.note ? `${pending.note}. Rendering with ${name}.` : `Rendering with ${name}.`;
          this.lastSampleAt = -Infinity;
          this.activeFrameMsSum = 0;
          this.activeFrameCount = 0;
          this.lastActiveFrameMs = null;
          try { this.onBackendChange?.(this.active); }
          catch (error) { showError(this.status, error); }
          return true;
        }
        pending.remaining -= Math.min(50, now - (this.previousFrame ?? now));
        if (pending.remaining <= 0) throw new Error('The canvas never returned a frame');
      } catch (error) {
        pending.renderer.free();
        this.pending = null;
        this.finishSwitch();
        if (pending.kind === 'wgpu' && this.active?.kind !== 'cpu') {
          this.setBackend('cpu', error?.message || 'WebGPU presentation failed');
        } else {
          this.showFallback(error);
        }
      }
    }
    if (this.active && !this.active.failed) {
      try {
        return this.reportDraw(this.active.renderer);
      } catch (error) {
        this.active.failed = true;
        if (this.active.kind === 'wgpu' && !this.pending && !this.switching) {
          this.setBackend('cpu', error?.message || 'WebGPU presentation failed');
        } else {
          this.showFallback(error);
        }
      }
    }
    return false;
  }

  frame(now) {
    if (!document.hidden) {
      try {
        const frameStart = performance.now();
        this.measure();
        const tick = this.player.frame(now);
        const repainted = tick.repainted;
        const cpu = tick.tick_cpu_us;
        const bytes = tick.steady_alloc_bytes;
        const wakeParked = tick.wake_parked;
        const drawCommands = tick.draw_commands;
        const glyphCount = tick.glyph_count;
        const liveNodes = tick.live_nodes;
        tick.free();
        const wasPending = Boolean(this.pending);
        const presented = this.present(now);
        const frameMs = performance.now() - frameStart;
        if (repainted || (wasPending && presented) || (this.lastActiveFrameMs == null && presented)) {
          this.activeFrameMsSum += frameMs;
          this.activeFrameCount += 1;
          this.lastActiveFrameMs = frameMs;
        }
        if (repainted && this.surface.contains(document.activeElement)) this.syncEditor();
        this.sampleFrames = (this.sampleFrames ?? 0) + 1;
        const elapsed = now - this.lastSampleAt;
        if (elapsed >= 180) {
          const fps = elapsed > 0 && Number.isFinite(elapsed)
            ? Math.round(1000 * this.sampleFrames / elapsed)
            : 0;
          const activeFps = elapsed > 0 && Number.isFinite(elapsed) && this.activeFrameCount > 0
            ? Math.round(1000 * this.activeFrameCount / elapsed)
            : 0;
          const avgFrameMs = this.activeFrameCount > 0
            ? this.activeFrameMsSum / this.activeFrameCount
            : this.lastActiveFrameMs;
          const animating = this.activeFrameCount >= 2 || (!wakeParked && this.activeFrameCount > 0);
          this.sampleFrames = 0;
          this.activeFrameMsSum = 0;
          this.activeFrameCount = 0;
          this.lastSampleAt = now;
          this.onSample({
            frameMs: avgFrameMs,
            lastFrameMs: this.lastActiveFrameMs,
            animating,
            activeFps,
            fps,
            cpu,
            bytes,
            repainted,
            wakeParked,
            drawCommands,
            glyphCount,
            liveNodes,
            drawCalls: this.drawCalls,
            psoSwitches: this.psoSwitches,
          });
        }
        if (this.frameError) {
          this.frameError = null;
          this.status.textContent = 'Live frame recovered.';
        }
      } catch (error) {
        const message = error?.message || String(error);
        if (this.frameError !== message) showError(this.status, error);
        this.frameError = message;
      }
    }
    this.previousFrame = now;
    requestAnimationFrame((next) => this.frame(next));
  }

  syncEditor() {
    if (!this.surface.contains(document.activeElement)) return;
    const editor = this.player.editor();
    if (this.composition && this.composition.token !== editor?.token) this.composition.valid = false;
    if (editor) {
      const [x, y, height] = editor.rect;
      this.ime.style.left = `${x}px`;
      this.ime.style.top = `${y}px`;
      this.ime.style.height = `${height}px`;
      this.ime.inputMode = editor.purpose;
      if (document.activeElement !== this.ime) this.ime.focus({preventScroll: true});
    } else if (document.activeElement === this.ime && !this.composition) {
      this.surface.focus({preventScroll: true});
    }
  }

  bindInput() {
    const surface = this.surface;
    const ime = this.ime;
    // Fixed viewports can shrink to fit a narrow pane. Input uses logical pixels.
    const coordinates = (event) => {
      const rect = surface.getBoundingClientRect();
      return [(event.clientX - rect.left) * surface.clientWidth / rect.width,
        (event.clientY - rect.top) * surface.clientHeight / rect.height];
    };
    const pointer = (event, phase, xy = [], delta = [], button = event.button) =>
      this.player.pointer(event.pointerType, event.pointerId, phase, button, xy, delta);
    for (const phase of ['pointerdown', 'pointermove', 'pointerup']) {
      surface.addEventListener(phase, (event) => {
        if (!this.active) return;
        const xy = coordinates(event);
        const prior = this.pointers.get(event.pointerId);
        const delta = prior ? xy.map((value, axis) => value - prior.xy[axis]) : [0, 0];
        if (phase === 'pointerdown' && !surface.contains(document.activeElement)) surface.focus({preventScroll: true});
        // Mouse chording sends button transitions as pointermove while another button stays down.
        let consumed = false;
        if (phase === 'pointermove' && prior && prior.buttons !== event.buttons) {
          const masks = [1, 4, 2, 8, 16];
          for (const [i, mask] of masks.entries()) {
            if ((prior.buttons ^ event.buttons) & mask) {
              consumed = pointer(event, event.buttons & mask ? 'pointerdown' : 'pointerup', xy, delta, i) || consumed;
            }
          }
        }
        if (phase === 'pointerup') this.pointers.delete(event.pointerId);
        else this.pointers.set(event.pointerId, {xy, buttons: event.buttons, kind: event.pointerType});
        consumed = pointer(event, phase, xy, delta) || consumed;
        if (phase === 'pointerdown') {
          try { surface.setPointerCapture(event.pointerId); } catch { /* A synthetic event has no native capture. */ }
        }
        if (consumed) event.preventDefault();
        this.syncEditor();
      });
    }
    for (const eventName of ['pointercancel', 'lostpointercapture', 'pointerleave']) {
      surface.addEventListener(eventName, (event) => {
        if (eventName === 'lostpointercapture' && !this.pointers.has(event.pointerId)) return;
        if (eventName !== 'pointerleave' || !surface.hasPointerCapture(event.pointerId)) this.pointers.delete(event.pointerId);
        pointer(event, eventName === 'pointerleave' ? 'pointerleave' : 'pointercancel');
      });
    }
    surface.addEventListener('wheel', (event) => {
      if (!this.active) return;
      const units = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? surface.clientHeight : 1;
      if (this.player.wheel(...coordinates(event),
        event.deltaX * units, event.deltaY * units, modifiers(event))) event.preventDefault();
    }, {passive: false});
    surface.addEventListener('contextmenu', (event) => event.preventDefault());
    for (const type of ['keydown', 'keyup']) {
      surface.addEventListener(type, (event) => {
        if (!this.active || event.isComposing || event.keyCode === 229) return;
        if (type === 'keydown' && event.key === 'Escape' && event.shiftKey) {
          event.preventDefault();
          const toolbarTarget = [
            document.querySelector('#customizer-toggle'),
            document.querySelector('#preset'),
            document.querySelector('#explorer-toggle'),
            this.toggle,
          ].find((el) => el && !el.disabled && !el.hidden);
          toolbarTarget?.focus();
          return;
        }
        const flags = this.player.keyboard(event.key, event.code, modifiers(event), type === 'keydown', event.repeat);
        const insert = (flags & 2) && [...event.key].length === 1 && !(event.metaKey || (event.ctrlKey && !event.getModifierState('AltGraph')));
        if ((flags & 1) && !insert && !(flags & 4)) event.preventDefault();
        this.syncEditor();
      });
    }
    ime.addEventListener('compositionstart', () => {
      const token = this.player.editor()?.token;
      this.composition = {token, valid: Boolean(token)};
    });
    ime.addEventListener('compositionupdate', (event) => {
      const current = this.composition;
      if (!current?.valid || this.player.editor()?.token !== current.token) return;
      this.player.preedit(event.data);
      this.composition.token = this.player.editor()?.token;
      this.syncEditor();
    });
    ime.addEventListener('compositionend', (event) => {
      const current = this.composition;
      this.composition = null;
      if (current?.valid && this.player.editor()?.token === current.token) {
        if (event.data) this.player.text_commit(event.data);
        else this.player.cancel_ime();
      }
      ime.value = '';
      this.syncEditor();
    });
    ime.addEventListener('input', (event) => {
      if (event.isComposing || this.composition || /Composition/.test(event.inputType || '')) return;
      if (event.inputType === 'insertFromPaste' || event.inputType === 'deleteByCut') {
        ime.value = '';
        return;
      }
      const text = event.data ?? ime.value;
      if (text) this.player.text_commit(text);
      // Mobile keyboards can emit deletion as input without a keydown.
      if (event.inputType === 'deleteContentBackward' || event.inputType === 'deleteContentForward') {
        const key = event.inputType === 'deleteContentBackward' ? 'Backspace' : 'Delete';
        this.player.keyboard(key, key, 0, true, false);
        this.player.keyboard(key, key, 0, false, false);
      }
      ime.value = '';
      this.syncEditor();
    });
    surface.addEventListener('paste', (event) => {
      if (this.composition) {
        event.preventDefault();
        return;
      }
      const data = event.clipboardData;
      if (!this.active || !data?.types.includes('text/plain')) return;
      if (this.player.paste(data.getData('text/plain'))) {
        event.preventDefault();
        this.syncEditor();
      }
    });
    for (const type of ['copy', 'cut']) {
      surface.addEventListener(type, (event) => {
        if (this.composition) {
          event.preventDefault();
          return;
        }
        const data = event.clipboardData;
        if (!this.active || !data) return;
        if (this.player.copy_or_cut(type === 'cut', (text) => data.setData('text/plain', text))) {
          event.preventDefault();
          this.syncEditor();
        }
      });
    }
    const blur = () => {
      for (const [id, pointer] of this.pointers) {
        this.player.pointer(pointer.kind, id, 'pointercancel', 0, [], []);
        if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
      }
      this.pointers.clear();
      this.composition = null;
      this.player.window_focus(false);
      ime.value = '';
    };
    const resume = () => {
      if (document.hidden) return;
      this.player.window_focus(document.hasFocus());
      if (!this.active?.failed) this.active?.renderer.invalidate();
      this.pending?.renderer.invalidate();
    };
    window.addEventListener('blur', blur);
    window.addEventListener('focus', resume);
    window.addEventListener('pagehide', blur);
    window.addEventListener('pageshow', resume);
    document.addEventListener('visibilitychange', () => document.hidden ? blur() : resume());
  }
}
