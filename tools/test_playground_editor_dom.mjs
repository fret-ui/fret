// Run the same event traces in Chromium and Node with the web wasm-bindgen package.
export async function replay(editor, wasm, font) {
  const source = document.querySelector('#source');
  const proxy = () => document.querySelector('#editor-input');
  const assert = (ok, message) => {
    if (!ok) throw new Error(`${message} (${document.querySelector('#source-status').textContent})`);
  };
  const compose = (type, data = '', target = proxy()) =>
    target.dispatchEvent(new CompositionEvent(type, {data}));
  const input = (type, inputType, data, cancelable = false) => {
    const event = new InputEvent(type, {inputType, data, cancelable});
    // Chromium drops WebKit's insertFromComposition from the constructor dictionary.
    if (event.inputType !== inputType) Object.defineProperty(event, 'inputType', {value: inputType});
    return proxy().dispatchEvent(event);
  };
  editor.mountEditor(wasm, font);
  proxy().focus();
  compose('compositionstart');
  compose('compositionupdate', 'ni');
  compose('compositionend', '你');
  await new Promise(resolve => setTimeout(resolve, 0));
  assert(!input('beforeinput', 'insertText', '你', true), 'duplicate beforeinput not cancelled');
  proxy().value += '你';
  input('input', 'insertText', '你');
  assert(source.value === '你' && proxy().value === '你', 'delayed duplicate commit');
  proxy().dispatchEvent(new KeyboardEvent('keydown', {key: '你'}));
  input('beforeinput', 'insertText', '你', true);
  assert(source.value === '你你', 'fresh identical typing lost');

  for (const phase of ['beforeinput', 'input']) {
    editor.setSource('');
    compose('compositionstart');
    compose('compositionupdate', 'ni');
    input(phase, 'insertFromComposition', '你', phase === 'beforeinput');
    compose('compositionend');
    assert(source.value === '你', `${phase} composition settlement`);
  }
  editor.setSource('');
  compose('compositionstart');
  compose('compositionupdate', '旧');
  const retired = proxy();
  retired.blur();
  proxy().focus();
  compose('compositionend', '旧');
  compose('compositionstart');
  compose('compositionupdate', '新');
  compose('compositionend', '旧', retired);
  assert(source.value === '', 'retired composition used a fresh ticket');
  compose('compositionend');
  assert(source.value === '新', 'empty end lost the last mark');

  editor.setSource('');
  compose('compositionstart');
  compose('compositionupdate', 'stale');
  const beforeReset = proxy();
  editor.setSource('');
  compose('compositionstart');
  compose('compositionupdate', '新');
  compose('compositionend', 'stale', beforeReset);
  compose('compositionend', '新');
  assert(source.value === '新', 'document reset retained an old ticket');

  editor.setSource('ab🌏\n'.repeat(7000));
  proxy().dispatchEvent(new KeyboardEvent('keydown', {
    key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
  }));
  assert(proxy().value.length < source.value.length, 'expected a clipped mirror');
  input('beforeinput', 'insertText', '✓');
  proxy().value = proxy().value.slice(0, proxy().selectionStart) + '✓' + proxy().value.slice(proxy().selectionEnd);
  input('input', 'insertText', '✓');
  assert(source.value === '✓', 'fallback did not replace the full document');
  proxy().blur();
  return 'composition, focus retirement and clipped replacement';
}

if (typeof document === 'undefined') {
  const {readFileSync} = await import('node:fs');
  const {resolve} = await import('node:path');
  const {pathToFileURL} = await import('node:url');
  const {registerHooks} = await import('node:module');
  const pkg = pathToFileURL(resolve(process.argv[2] ?? 'site/pkg') + '/');
  // The Pages build generates this one constant. Load all production modules from disk.
  registerHooks({resolve(specifier, context, next) {
    if (specifier === './site-build.js') return {shortCircuit: true, url: 'data:text/javascript,export const hasWasm=true'};
    return next(specifier, context);
  }});
  const elements = new Map();
  class Element extends EventTarget {
    constructor(id) {
      super(); this.id = id; this.value = ''; this.style = {}; this.parentElement = this;
      this.setSelectionRange(0, 0);
    }
    setSelectionRange(a, b, direction) { this.selectionStart = a; this.selectionEnd = b; this.selectionDirection = direction; }
    toggleAttribute() {}
    getBoundingClientRect() { return {width: 420, height: 260}; }
    getContext() { return {canvas: this, putImageData() {}}; }
    focus() { document.activeElement = this; this.dispatchEvent(new Event('focus')); }
    blur() { document.activeElement = null; this.dispatchEvent(new Event('blur')); }
    cloneNode() { return new Element(this.id); }
    replaceWith(next) { elements.set(this.id, next); }
  }
  class DomEvent extends Event {
    constructor(type, options) {
      super(type, options);
      const {cancelable, ...fields} = options;
      Object.assign(this, fields);
    }
    getModifierState() { return false; }
  }
  class Observer { observe() {} }
  Object.assign(globalThis, {
    window: new EventTarget(), location: new URL('https://example.org/'),
    ImageData: class {}, ResizeObserver: Observer, MutationObserver: Observer,
    InputEvent: DomEvent, KeyboardEvent: DomEvent, CompositionEvent: DomEvent,
    requestAnimationFrame: () => 1, cancelAnimationFrame() {}, matchMedia: () => new EventTarget(),
    document: Object.assign(new EventTarget(), {
      documentElement: {dataset: {}}, hasFocus: () => true, querySelectorAll: () => [],
      querySelector(id) {
        if (!elements.has(id)) elements.set(id, new Element(id));
        return elements.get(id);
      },
    }),
  });
  const wasm = await import(new URL('fret_web_player.js', pkg));
  await wasm.default({module_or_path: readFileSync(new URL('fret_web_player_bg.wasm', pkg))});
  const editor = await import('../site/demos/playground/editor.js');
  const font = readFileSync(new URL('../kits/fret-ui-assets/assets/fret-ui-app/fonts/JetBrainsMonoVariable.ttf', import.meta.url));
  console.log(await replay(editor, wasm, font));
}
