function modifiers(event) {
  return Number(event.shiftKey) | Number(event.ctrlKey) << 1 | Number(event.altKey) << 2 | Number(event.metaKey) << 3;
}

function buttonMask(button) {
  return button === 0 ? 1 : button === 1 ? 4 : button === 2 ? 2 : 0;
}

function position(surface, event) {
  const bounds = surface.getBoundingClientRect();
  return [event.clientX - bounds.left, event.clientY - bounds.top];
}

export function bindStudioInput(studio, surface, signal, wake, fallback, exit) {
  const pointers = new Map();
  const touches = new Map();
  let touchPinch;
  const on = (target, type, handler, options) => target.addEventListener(type, (event) => {
    try {
      studio.sync_clock(performance.now());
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
    studio.sync_clock(performance.now());
    if (pinch) studio.pinch(x, y, 0, phase);
    else studio.trackpad_scroll(x, y, 0, 0, bits, phase);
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
      const [x, y] = position(surface, event);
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
              studio.pointer('pointercancel', entry.device, prevId, entry.button, [entry.x, entry.y, 0, 0], mods);
            }
            pointers.clear();
            touchPinch = twoTouchMetrics();
            studio.pinch(touchPinch.cx, touchPinch.cy, 0, 'start');
            return;
          }
        } else if (type === 'pointermove' && touches.has(id)) {
          touches.set(id, [x, y]);
          if (touchPinch) {
            if (touches.size === 2) {
              const next = twoTouchMetrics();
              const delta = touchPinch.dist > 1 && next.dist > 1 ? Math.log(next.dist / touchPinch.dist) : 0;
              touchPinch = next;
              studio.pinch(next.cx, next.cy, delta, 'move');
            }
            return;
          }
        } else if (type === 'pointerup' || type === 'pointercancel' || type === 'lostpointercapture') {
          const tracked = touches.delete(id);
          if (tracked && touchPinch) {
            const phase = type === 'pointerup' ? 'end' : 'cancel';
            studio.pinch(touchPinch.cx, touchPinch.cy, 0, phase);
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
        studio.pointer('pointerdown', device, id, button, [x, y, 0, 0], mods);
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
            studio.pointer('pointerup', device, id, entry.button, [x, y, x - px, y - py], mods);
            return;
          }
        }
        studio.pointer('pointermove', device, id, button, [x, y, x - px, y - py], mods);
        return;
      }
      if (type === 'pointerup') {
        pointers.delete(id);
        if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
        const releaseButton = entry && entry.mask !== 0 && (event.buttons & entry.mask) === 0
          ? entry.button
          : button;
        studio.pointer('pointerup', device, id, releaseButton, [x, y, x - px, y - py], mods);
        return;
      }
      pointers.delete(id);
      const phase = type === 'lostpointercapture' ? 'pointercancel' : type;
      studio.pointer(phase, device, id, entry ? entry.button : button, [x, y, x - px, y - py], mods);
    });
  }
  on(surface, 'contextmenu', (event) => event.preventDefault());

  on(surface, 'wheel', (event) => {
    if (pointers.size > 0 || touchPinch) {
      finish('end');
      return;
    }
    const [x, y] = position(surface, event);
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
        ? studio.pinch(x, y, -dy / 100, phase)
        : studio.trackpad_scroll(x, y, dx, dy, bits, phase);
      if (consumed || gesture) {
        gesture = {pinch, x, y, bits};
        clearTimeout(endTimer);
        endTimer = setTimeout(() => finish('end'), 120);
      }
    } else {
      consumed = studio.wheel(x, y, dx, dy, bits);
    }
    if (consumed) event.preventDefault();
  }, {passive: false});

  for (const type of ['keydown', 'keyup']) {
    on(surface, type, (event) => {
      if (event.isComposing) return;
      const key = event.code === 'Digit0' || event.code === 'Numpad0' ? '0' : event.key;
      const consumed = type === 'keydown'
        ? studio.key_down(key, event.code, modifiers(event), event.repeat)
        : studio.key_up(key, event.code, modifiers(event));
      if (consumed || [' ', 'Backspace', 'Delete'].includes(key)) event.preventDefault();
      if (type === 'keydown' && key === 'Escape') exit();
    });
  }
  function blur() {
    finish('cancel');
    if (touchPinch) {
      studio.pinch(touchPinch.cx, touchPinch.cy, 0, 'cancel');
      touchPinch = undefined;
    }
    for (const id of [...pointers.keys(), ...touches.keys()]) {
      if (surface.hasPointerCapture(id)) surface.releasePointerCapture(id);
    }
    pointers.clear();
    touches.clear();
    studio.window_focus(false);
  }
  on(window, 'blur', blur);
  on(window, 'focus', () => studio.window_focus(true));
  on(surface, 'blur', blur);
  on(surface, 'focus', () => studio.window_focus(true));
  on(document, 'visibilitychange', () => document.hidden ? blur() : studio.window_focus(document.hasFocus()));
  return on;
}
