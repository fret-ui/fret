import {fallbackToImage, start} from '../../assets/showcase.js';

function setup(app, listen, surface) {
  const motion = document.querySelector('#motion');
  const shake = document.querySelector('#shake');
  const add = document.querySelector('#add');
  const undo = document.querySelector('#undo');
  const volume = document.querySelector('#volume');
  const telemetry = document.querySelector('#telemetry');
  const tilt = new Set();
  listen(surface, 'pointerdown', (event) => {
    if (event.shiftKey || event.button === 2) tilt.add(event.pointerId);
  });
  const shortcuts = new Map([[' ', 'add'], ['Enter', 'add'], ['Backspace', 'undo'], ['r', 'reset'], ['R', 'reset']]);
  let last;
  return {
    status: 'Each glass adds 250 ml.',
    pointer(phase, kind, id, button, xy, delta) {
      if (!tilt.has(id)) return false;
      if (phase === 'pointermove') app.tilt(...delta);
      else if (phase !== 'pointerdown') tilt.delete(id);
      return true;
    },
    keyboard(key, code, modifiers, down, repeat) {
      if ((modifiers & 14) || !shortcuts.has(key)) return false;
      if (down && !repeat) app.command(shortcuts.get(key));
      return true;
    },
    update(timing) {
      const count = app.doses();
      const reduced = app.reduced();
      if (timing && telemetry) {
        const readout = reduced ? `${timing.ms.toFixed(1)} ms/frame` : (timing.updated ? timing.text : null);
        if (readout && telemetry.textContent !== readout) telemetry.textContent = readout;
      }
      const label = (count / 4).toFixed(2) + ' / 2.00 L' + (reduced ? ' · 0 Hz idle' : '');
      if (last === label) return;
      last = volume.value = label;
      add.disabled = count === 8;
      undo.disabled = count === 0;
      shake.disabled = reduced || count === 0;
      motion.setAttribute('aria-pressed', String(reduced));
    },
  };
}

start(new URL('./pkg/water_tracker_web.js', import.meta.url), [528, 528], setup).catch(fallbackToImage);
