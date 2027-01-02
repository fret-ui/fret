import {canvas, capability, createFrameMeter, hasWasm, message, wasmModule} from '../../assets/flagship.js';

const select = (selector) => document.querySelector(selector);
const fallback = select('#fallback');
const workbench = select('#workbench');
const dock = select('#dockspace');
const chrome = select('#dock-chrome');
const overlayLayer = select('#dock-overlay');
const contextMenuEl = select('#dock-menu');
const layoutUndoBtn = select('#layout-undo');
const layoutRedoBtn = select('#layout-redo');
const viewport = select('#scene-viewport');
const cameraKeys = select('#camera-keys');
const outliner = select('#outliner');
const rows = select('#outliner-rows');
const fields = select('#fields');
const status = select('#workbench-status');
const telemetry = select('#telemetry');
const paneNames = {1: 'Scene', 2: 'Console', 3: 'Preview'};

function element(tag, text = '', className = '') {
  const node = document.createElement(tag);
  node.textContent = text;
  if (className) node.className = className;
  if (tag === 'button') node.type = 'button';
  return node;
}

function position(node, [left, top, width, height], layer) {
  Object.assign(node.style, {left: `${left}px`, top: `${top}px`, width: `${width}px`, height: `${height}px`, zIndex: layer});
}

function report(text) {
  status.textContent = text;
  const log = select('#studio-log');
  log.prepend(element('li', text));
  if (log.children.length > 20) log.lastElementChild.remove();
}

function bindDock(app) {
  const panes = new Map([...dock.querySelectorAll('[data-pane]')].map((pane) => [Number(pane.dataset.pane), pane]));
  const target = select('#dock-target');
  let gesture;

  function closeMenu() {
    if (contextMenuEl) {
      contextMenuEl.hidden = true;
      contextMenuEl.replaceChildren();
    }
  }

  function showMenu(menu) {
    if (!contextMenuEl || !menu || !menu.items.length) {
      closeMenu();
      return;
    }
    contextMenuEl.replaceChildren();
    for (const row of menu.items) {
      if (row.separator) {
        const sep = element('div', '', 'studio-menu-sep');
        sep.setAttribute('role', 'separator');
        contextMenuEl.append(sep);
        continue;
      }
      const btn = element('button', row.label, row.danger ? 'studio-menu-item danger' : 'studio-menu-item');
      btn.setAttribute('role', 'menuitem');
      btn.disabled = !row.enabled;
      btn.dataset.menuIndex = String(row.index);
      contextMenuEl.append(btn);
    }
    contextMenuEl.hidden = false;
    const maxX = Math.max(4, dock.clientWidth - contextMenuEl.offsetWidth - 4);
    const maxY = Math.max(4, dock.clientHeight - contextMenuEl.offsetHeight - 4);
    contextMenuEl.style.left = `${Math.min(Math.max(4, menu.x), maxX)}px`;
    contextMenuEl.style.top = `${Math.min(Math.max(4, menu.y), maxY)}px`;
  }

  function renderOverlay(overlay, popup) {
    overlayLayer.replaceChildren();
    if (overlay) {
      if (overlay.preview) {
        const box = element('div', '', 'studio-drop-preview');
        position(box, overlay.preview, 40);
        overlayLayer.append(box);
      }
      if (overlay.floating_preview) {
        const box = element('div', '', 'studio-drop-preview studio-float-preview');
        position(box, overlay.floating_preview, 41);
        overlayLayer.append(box);
      }
      if (overlay.tab_gap) {
        const bar = element('div', '', 'studio-tab-gap');
        position(bar, overlay.tab_gap, 42);
        overlayLayer.append(bar);
      }
      for (const guide of overlay.guides) {
        const btn = element('div', '', 'studio-guide');
        btn.dataset.zone = guide.zone;
        btn.toggleAttribute('data-active', guide.active);
        btn.toggleAttribute('data-disabled', !guide.enabled);
        const cue = element('span', '', 'studio-guide-cue');
        btn.append(cue);
        position(btn, guide.bounds, 43);
        overlayLayer.append(btn);
      }
      if (overlay.pill) {
        const pill = element('div', overlay.pill.hint ? `${overlay.pill.label} · ${overlay.pill.hint}` : overlay.pill.label, 'studio-drag-pill');
        pill.toggleAttribute('data-rejected', overlay.pill.rejected);
        pill.style.left = `${Math.min(Math.max(8, overlay.pill.x + 14), Math.max(8, dock.clientWidth - 180))}px`;
        pill.style.top = `${Math.min(Math.max(8, overlay.pill.y + 16), Math.max(8, dock.clientHeight - 36))}px`;
        overlayLayer.append(pill);
      }
    }
    if (popup) {
      const box = element('div', '', 'studio-overflow-popup');
      position(box, popup.bounds, 45);
      for (const row of popup.rows) {
        const item = element('div', '', 'studio-overflow-row');
        item.toggleAttribute('data-selected', row.selected);
        const label = element('span', row.pinned ? `📌 ${row.title}` : row.title);
        item.append(label);
        if (row.dirty) item.append(element('span', '', 'studio-dirty-dot'));
        box.append(item);
      }
      overlayLayer.append(box);
    }
  }

  function layout() {
    if (!dock.clientWidth || !dock.clientHeight) return;
    const state = app.dock_layout(dock.clientWidth, dock.clientHeight);
    const {panes: visible, bars, floats, splitters, overlay, popup, can_undo_layout, can_redo_layout} = state;
    if (layoutUndoBtn) layoutUndoBtn.disabled = !can_undo_layout;
    if (layoutRedoBtn) layoutRedoBtn.disabled = !can_redo_layout;
    for (const [id, pane] of panes) {
      const placement = visible.find((entry) => entry.id === id);
      pane.hidden = !placement;
      if (placement) position(pane, placement.bounds, placement.layer);
    }
    chrome.replaceChildren();
    for (const floating of floats) {
      const frame = element('div', '', 'studio-float');
      frame.toggleAttribute('data-frontmost', floating.frontmost);
      position(frame, floating.bounds, floating.layer);
      const titlebar = element('div', floating.title, 'float-handle');
      titlebar.style.height = `${Math.max(24, floating.title_bounds[3])}px`;
      frame.append(titlebar);
      chrome.append(frame);
    }
    for (const bar of bars) {
      const strip = element('div', '', 'studio-tabbar');
      strip.setAttribute('role', 'tablist');
      strip.setAttribute('aria-label', 'Dock tabs');
      position(strip, bar.bounds, bar.layer);
      for (const tab of bar.tabs) {
        const btn = element('button', '', 'studio-tab');
        btn.setAttribute('role', 'tab');
        btn.setAttribute('aria-selected', String(tab.selected));
        btn.toggleAttribute('data-pinned', tab.pinned);
        btn.style.left = `${tab.bounds[0] - bar.bounds[0]}px`;
        btn.style.top = `${tab.bounds[1] - bar.bounds[1]}px`;
        btn.style.width = `${tab.bounds[2]}px`;
        btn.style.height = `${tab.bounds[3]}px`;
        if (tab.pinned) btn.append(element('span', '📌', 'studio-tab-pin'));
        btn.append(element('span', tab.title, 'studio-tab-label'));
        if (tab.dirty) btn.append(element('span', '', 'studio-dirty-dot'));
        if (tab.closable) btn.append(element('span', '×', 'studio-tab-close'));
        strip.append(btn);
      }
      if (bar.overflow) {
        const ovBtn = element('button', '▾', 'studio-tab-overflow');
        ovBtn.setAttribute('aria-label', 'More tabs');
        ovBtn.style.left = `${bar.overflow[0] - bar.bounds[0]}px`;
        ovBtn.style.top = `${bar.overflow[1] - bar.bounds[1]}px`;
        ovBtn.style.width = `${bar.overflow[2]}px`;
        ovBtn.style.height = `${bar.overflow[3]}px`;
        strip.append(ovBtn);
      }
      chrome.append(strip);
    }
    for (const [index, splitter] of splitters.entries()) {
      const handle = element('button', '', 'studio-divider');
      handle.setAttribute('aria-label', 'Resize dock split');
      handle.dataset.handle = 'splitter';
      handle.dataset.index = index;
      handle.toggleAttribute('data-vertical', splitter.vertical);
      position(handle, splitter.bounds, 20);
      chrome.append(handle);
    }
    renderOverlay(overlay, popup);
  }

  const safe = (action) => (event) => {
    try { action(event); } catch (error) { report(message(error)); }
  };
  new ResizeObserver(safe(layout)).observe(dock);
  const point = (event) => {
    const rect = dock.getBoundingClientRect();
    return [event.clientX - rect.left, event.clientY - rect.top];
  };

  if (contextMenuEl) {
    contextMenuEl.addEventListener('click', safe((event) => {
      const item = event.target.closest('[data-menu-index]');
      if (!item || item.disabled) return;
      const changed = app.dock_menu_action(Number(item.dataset.menuIndex));
      closeMenu();
      if (changed) {
        layout();
        report('Applied dock menu action.');
      }
    }));
  }
  window.addEventListener('pointerdown', (event) => {
    if (contextMenuEl && !contextMenuEl.hidden && !contextMenuEl.contains(event.target)) {
      closeMenu();
    }
  });

  dock.addEventListener('contextmenu', safe((event) => {
    if (event.target.closest('[data-pane]') && !event.target.closest('#dock-chrome')) return;
    event.preventDefault();
    if (contextMenuEl && contextMenuEl.hidden) {
      const [x, y] = point(event);
      const res = app.dock_pointer_down(x, y, 2, event.timeStamp);
      if (res.context_menu) showMenu(res.context_menu);
    }
  }));

  dock.addEventListener('pointerdown', safe((event) => {
    if (contextMenuEl && contextMenuEl.contains(event.target)) return;
    closeMenu();
    const [x, y] = point(event);
    const res = app.dock_pointer_down(x, y, event.button, event.timeStamp);
    dock.style.cursor = res.cursor || 'default';
    if (res.context_menu) {
      showMenu(res.context_menu);
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (res.route === 'dock') {
      if (event.button === 0 || event.button === 1) {
        gesture = {id: event.pointerId, button: event.button};
        dock.setPointerCapture(event.pointerId);
      }
      event.preventDefault();
      if (res.repaint) layout();
    } else if (res.repaint) {
      layout();
    }
  }));

  dock.addEventListener('pointermove', safe((event) => {
    const [x, y] = point(event);
    const res = app.dock_pointer_move(x, y, event.shiftKey, event.altKey, event.timeStamp);
    dock.style.cursor = res.cursor || 'default';
    if (res.repaint) layout();
  }));

  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
    dock.addEventListener(type, safe((event) => {
      if (!gesture || gesture.id !== event.pointerId) return;
      const btn = gesture.button;
      gesture = undefined;
      if (type === 'pointerup') {
        const [x, y] = point(event);
        const res = app.dock_pointer_up(x, y, btn, event.timeStamp);
        dock.style.cursor = res.cursor || 'default';
        layout();
      } else {
        app.dock_pointer_cancel();
        dock.style.cursor = 'default';
        layout();
      }
    }));
  }

  for (const button of document.querySelectorAll('[data-dock]')) {
    button.addEventListener('click', safe(() => {
      const action = button.dataset.dock;
      const id = Number(target.value);
      app.dock_command(action, id);
      layout();
      report(`${paneNames[id]} layout updated.`);
    }));
  }
  if (layoutUndoBtn) {
    layoutUndoBtn.addEventListener('click', safe(() => {
      if (app.dock_layout_history(false)) {
        layout();
        report('Undid dock layout change.');
      }
    }));
  }
  if (layoutRedoBtn) {
    layoutRedoBtn.addEventListener('click', safe(() => {
      if (app.dock_layout_history(true)) {
        layout();
        report('Redid dock layout change.');
      }
    }));
  }
  chrome.addEventListener('keydown', safe((event) => {
    const handle = event.target.closest('[data-handle="splitter"]');
    if (!handle) return;
    const keys = handle.hasAttribute('data-vertical') ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown'];
    if (!keys.includes(event.key)) return;
    app.dock_adjust(Number(handle.dataset.index), event.key === keys[0] ? -16 : 16);
    layout();
    event.preventDefault();
  }));
  window.addEventListener('keydown', safe((event) => {
    if (event.key === 'Escape' && contextMenuEl && !contextMenuEl.hidden) {
      closeMenu();
      event.preventDefault();
      return;
    }
    if ((event.ctrlKey && event.key === 'Tab') || event.key === 'Escape') {
      if (app.dock_key_down(event.key, event.ctrlKey, event.shiftKey)) {
        layout();
        event.preventDefault();
      }
    }
  }));
  layout();
  return layout;
}

function bindObjects(app, onDirtyChange) {
  function renderRows() {
    const view = app.outliner(outliner.scrollTop, outliner.clientHeight);
    select('#object-count').textContent = `${view.count.toLocaleString()} rows`;
    rows.style.height = `${view.height}px`;
    const fragment = document.createDocumentFragment();
    outliner.removeAttribute('aria-activedescendant');
    for (const object of view.rows) {
      const row = element('div', '', 'object-row');
      row.id = `object-${object.id}`;
      row.dataset.object = object.id;
      row.style.top = `${object.top}px`;
      row.setAttribute('role', 'treeitem');
      const group = object.expanded != null;
      row.setAttribute('aria-level', group ? '1' : '2');
      row.setAttribute('aria-selected', String(object.id === view.selected));
      if (object.id === view.selected) outliner.setAttribute('aria-activedescendant', row.id);
      if (group) {
        row.setAttribute('aria-expanded', String(object.expanded));
        const fold = element('button', object.expanded ? '▾' : '▸', 'tree-fold');
        fold.tabIndex = -1;
        fold.setAttribute('aria-label', `${object.expanded ? 'Collapse' : 'Expand'} ${object.name}`);
        fold.dataset.fold = '';
        row.append(fold);
      } else row.dataset.depth = '2';
      row.toggleAttribute('data-invisible', !object.visible);
      row.append(element('span', object.name, 'object-name'));
      fragment.append(row);
    }
    rows.replaceChildren(fragment);
  }

  function input(field, value, channel, label) {
    const control = element('input', '', 'property-input');
    control.type = {number: 'number', flag: 'checkbox', color: 'color', text: 'text'}[value.kind];
    control.setAttribute('aria-label', label);
    control.dataset.path = field.path;
    control.dataset.kind = value.kind;
    if (channel != null) control.dataset.channel = channel;
    if (value.kind === 'flag') control.checked = value.value;
    else control.value = value.value;
    if (value.kind === 'number') control.step = 'any';
    if (value.kind === 'text') control.maxLength = 512;
    return control;
  }

  function fieldRows(field, container, child = false) {
    const row = element('div', '', 'property-row');
    row.toggleAttribute('data-child', child);
    const label = element('span', field.label);
    if (field.reason) label.title = field.reason;
    row.append(label);
    if (field.children.length) {
      row.append(element('output', String(field.children.length)));
    } else if (field.read_only) {
      const value = field.value.value;
      row.append(element('output', value == null ? '—' : String(Number.isFinite(value) ? Math.round(value * 100) / 100 : value)));
    } else if (field.channels.length && field.value.kind !== 'color') {
      const vector = element('div', '', 'property-vector');
      for (const [index, [axis, value]] of field.channels.entries()) {
        const axisLabel = element('label', axis);
        axisLabel.append(input(field, value, index, `${field.label} ${axis}`));
        vector.append(axisLabel);
      }
      row.append(vector);
    } else if (field.value.kind !== 'empty') {
      row.append(input(field, field.value, null, field.label));
    }
    container.append(row);
    for (const entry of field.children) fieldRows(entry, container, true);
  }

  function renderInspector() {
    const focused = fields.contains(document.activeElement) ? document.activeElement.dataset : {};
    const name = app.active_name();
    select('#selected-name').textContent = name;
    select('#selected-preview').textContent = name;
    const fragment = document.createDocumentFragment();
    for (const section of app.inspector()) {
      const group = element('section', '', 'property-section');
      const button = element('button', section.label);
      button.dataset.group = section.label;
      button.setAttribute('aria-expanded', String(section.expanded));
      group.append(button);
      if (section.expanded) for (const field of section.fields) fieldRows(field, group);
      fragment.append(group);
    }
    fields.replaceChildren(fragment);
    if (!fields.children.length) fields.append(element('p', 'No matching properties.', 'studio-pane-footer'));
    if (focused.path || focused.group) {
      [...fields.querySelectorAll('input, button')].find(({dataset}) => focused.group
        ? dataset.group === focused.group
        : dataset.path === focused.path && dataset.channel === focused.channel)?.focus({preventScroll: true});
    }
  }

  function refresh() { renderRows(); renderInspector(); }

  new ResizeObserver(renderRows).observe(outliner);
  outliner.addEventListener('scroll', renderRows, {passive: true});
  outliner.addEventListener('click', (event) => {
    const row = event.target.closest('[data-object]');
    if (!row) return;
    const id = Number(row.dataset.object);
    if (event.target.closest('[data-fold]')) app.toggle_group(id);
    else app.select(id);
    outliner.focus({preventScroll: true});
    refresh();
  });
  outliner.addEventListener('keydown', (event) => {
    const direction = {ArrowDown: 1, ArrowUp: -1, Home: -10000, End: 10000}[event.key];
    if (direction === undefined) return;
    outliner.scrollTop = app.step_selection(direction, outliner.scrollTop, outliner.clientHeight);
    event.preventDefault();
    refresh();
  });
  select('#property-filter').addEventListener('input', (event) => {
    app.filter(event.target.value);
    renderInspector();
  });
  fields.addEventListener('click', (event) => {
    const group = event.target.closest('[data-group]')?.dataset.group;
    if (group) { app.toggle_section(group); renderInspector(); }
  });
  fields.addEventListener('change', ({target}) => {
    const {path, kind, channel} = target.dataset;
    if (!path) return;
    try {
      const value = kind === 'flag' ? String(target.checked) : target.value;
      app.edit(path, channel == null ? undefined : Number(channel), kind, value);
      report(`Updated ${target.getAttribute('aria-label')} on ${app.active_name()}.`);
      onDirtyChange?.();
    } catch (error) { report(message(error)); }
    refresh();
  });
  for (const button of document.querySelectorAll('[data-history]')) {
    button.addEventListener('click', () => {
      const redo = button.dataset.history === 'redo';
      try { report(app.history(redo) ? (redo ? 'Edit restored.' : 'Edit undone.') : 'No edit in that direction.'); }
      catch (error) { report(message(error)); }
      refresh();
      onDirtyChange?.();
    });
  }
  refresh();
}

function bindCamera(app) {
  const reset = select('#reset-camera');
  const signals = new AbortController();
  const listen = (target, type, handler) => target.addEventListener(type, handler, {signal: signals.signal, passive: false});
  let drag;
  listen(viewport, 'pointerdown', (event) => {
    if (event.button !== 0 || drag) return;
    viewport.setPointerCapture(event.pointerId);
    viewport.focus({preventScroll: true});
    drag = {id: event.pointerId, x: event.clientX, y: event.clientY};
  });
  listen(viewport, 'pointermove', (event) => {
    if (drag?.id !== event.pointerId) return;
    app.orbit(event.clientX - drag.x, event.clientY - drag.y);
    drag.x = event.clientX;
    drag.y = event.clientY;
  });
  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
    listen(viewport, type, (event) => { if (drag?.id === event.pointerId) drag = undefined; });
  }
  listen(viewport, 'wheel', (event) => {
    app.zoom(event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? viewport.clientHeight : 1));
    event.preventDefault();
  });
  listen(viewport, 'keydown', (event) => {
    const orbit = {ArrowLeft: [-18, 0], ArrowRight: [18, 0], ArrowUp: [0, -18], ArrowDown: [0, 18]}[event.key];
    if (orbit) app.orbit(...orbit);
    else if (event.key === '+' || event.key === '=') app.zoom(-90);
    else if (event.key === '-') app.zoom(90);
    else if (event.key === 'Home') app.reset_camera();
    else return;
    event.preventDefault();
  });
  listen(reset, 'click', () => app.reset_camera());
  reset.disabled = false;
  viewport.tabIndex = 0;
  viewport.dataset.live = '';
  cameraKeys.hidden = false;
  return () => {
    signals.abort();
    reset.disabled = true;
    viewport.removeAttribute('tabindex');
    delete viewport.dataset.live;
    cameraKeys.hidden = true;
  };
}

async function liveViewport(wasm, app) {
  const element = canvas();
  const gpu = await wasm.StudioViewport.create(element);
  const resume = () => gpu.invalidate();
  document.addEventListener('visibilitychange', resume);
  window.addEventListener('pageshow', resume);
  let stopCamera;
  let retrySince;
  const meter = createFrameMeter();
  const frame = (now) => {
    try {
      if (!document.hidden && viewport.clientWidth && viewport.clientHeight) {
        const frameStart = performance.now();
        const presented = gpu.present(app);
        const frameMs = performance.now() - frameStart;
        if (presented) {
          retrySince = undefined;
          if (!stopCamera) {
            fallback.hidden = true;
            viewport.append(element);
            stopCamera = bindCamera(app);
            capability('WebGPU (GPU)', 'Scene viewport and Studio workspace are interactive.', true);
          }
          const timing = meter.sample(now, frameMs);
          if (timing.updated && telemetry) telemetry.textContent = timing.text;
        } else {
          retrySince ??= now;
          if (now - retrySince > 3000) throw new Error('The 3D viewport did not return a frame');
        }
      } else {
        retrySince = undefined;
        meter.reset();
      }
      requestAnimationFrame(frame);
    } catch (error) {
      stopCamera?.();
      document.removeEventListener('visibilitychange', resume);
      window.removeEventListener('pageshow', resume);
      gpu.free();
      element.remove();
      showViewportFallback(error);
    }
  };
  requestAnimationFrame(frame);
}

function showViewportFallback(error) {
  fallback.hidden = false;
  if (telemetry) telemetry.textContent = '';
  capability('Recorded viewport', `${message(error)}. Docking, the outliner, and inspector remain interactive.`);
}

async function start() {
  if (!hasWasm) {
    fallback.hidden = false;
    capability('Recorded fallback', 'The interactive workbench is available in the WASM build.');
    return;
  }
  capability('Starting Studio', 'Loading the scene document and dockspace.');
  const wasm = await wasmModule(new URL('./pkg/studio_web.js', import.meta.url));
  const app = new wasm.StudioWorkbench();
  viewport.append(fallback);
  workbench.hidden = false;
  const relayoutDock = bindDock(app);
  bindObjects(app, relayoutDock);
  if (!navigator.gpu) return showViewportFallback('WebGPU unavailable');
  capability('Starting WebGPU (GPU)', 'Preparing the scene viewport.');
  await liveViewport(wasm, app).catch(showViewportFallback);
}

start().catch((error) => {
  workbench.hidden = true;
  workbench.before(fallback);
  fallback.hidden = false;
  if (telemetry) telemetry.textContent = '';
  capability('Recorded fallback', message(error));
});
