import {initSync, WorkerCompiler} from './pkg/streaming_ui_web.js';

// Keep package compilation off the input and rendering thread.
let font;
let compiler;
let generation;
self.onmessage = ({data}) => {
  try {
    if (data.font) {
      initSync({module: data.module});
      font = data.font;
      return;
    }
    if (generation !== data.generation) {
      compiler?.free();
      compiler = new WorkerCompiler(font);
      generation = data.generation;
    }
    const bytes = compiler.push(data.end);
    self.postMessage({generation, end: data.end, bytes}, [bytes.buffer]);
  } catch (error) {
    self.postMessage({error: error.message});
  }
};
