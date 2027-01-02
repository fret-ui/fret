import {fallbackToImage, start} from '../../assets/showcase.js';

function setup(app, listen, surface, font, signal) {
  const worker = new Worker(new URL('./compiler.js', import.meta.url), {type: 'module'});
  signal.addEventListener('abort', () => worker.terminate());
  worker.postMessage({font, module: app.worker_module()}, [font.buffer]);
  let busy = false;
  let requested = 0;
  let generation = app.generation();
  listen(worker, 'error', (event) => {
    busy = false;
    throw new Error(event.message || 'Stream compiler unavailable');
  });
  listen(worker, 'messageerror', () => {
    busy = false;
    throw new Error('Stream compiler response could not be decoded');
  });
  listen(worker, 'message', ({data}) => {
    busy = false;
    if (data?.error) {
      if (data.init || data.generation === app.generation()) {
        throw new Error(data.error);
      }
      return;
    }
    app.receive(data.generation, data.end, data.bytes);
  });
  const speed = document.querySelector('#speed');
  const pause = document.querySelector('#pause');
  const telemetry = document.querySelector('#telemetry');
  const drag = document.querySelector('#drag');
  let lastMs = null;
  listen(speed, 'change', () => app.speed(Number(speed.value)));
  return {
    status: 'Move Planner · Live compiler',
    update(timing) {
      // As in the desktop compiler thread, coalesce tokens while a compile is in flight.
      if (generation !== app.generation()) {
        generation = app.generation();
        requested = 0;
      }
      if (!busy && app.playing() && app.end() > requested) {
        busy = true;
        requested = app.end();
        worker.postMessage({generation, end: requested});
      }
      const label = app.complete() ? 'Complete' : app.playing() ? 'Pause' : 'Resume';
      if (pause.textContent !== label) pause.textContent = label;
      if (pause.disabled !== app.complete()) pause.disabled = app.complete();
      if (Number(speed.value) !== app.rate()) speed.value = String(app.rate());
      if (timing && (timing.updated || lastMs == null)) lastMs = timing.ms;
      const frameTime = lastMs == null ? '' : ` · ${lastMs.toFixed(1)} ms/frame`;
      const progress = `${app.tokens()} tokens · ${app.publications()} publications${frameTime}`;
      if (telemetry.textContent !== progress) telemetry.textContent = progress;
      const count = app.preserved();
      if (drag.hidden !== !count) drag.hidden = !count;
      const badge = 'Drag preserved · ' + count;
      if (count && drag.textContent !== badge) drag.textContent = badge;
    },
  };
}

start(new URL('./pkg/streaming_ui_web.js', import.meta.url), [820, 1220], setup).catch(fallbackToImage);
