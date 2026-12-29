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

  for (const paired of [true, false]) {
    editor.setSource('');
    compose('compositionstart');
    compose('compositionupdate', 'ni');
    compose('compositionend', '你');
    assert(!input('beforeinput', 'insertText', '你', true), 'trailing duplicate not canceled');
    if (paired) {
      proxy().value += '你';
      input('input', 'insertText', '你');
    }
    assert(source.value === '你', 'duplicate escaped the composition transaction');
    for (const expected of ['你你', '你你你']) {
      assert(!input('beforeinput', 'insertText', '你', true), 'fresh typing not handled');
      assert(source.value === expected, 'identical text without keydown was swallowed');
    }
  }

  for (const paired of [false, true]) {
    editor.setSource('');
    compose('compositionstart');
    compose('compositionupdate', 'ni');
    if (paired) input('beforeinput', 'insertFromComposition', '你', true);
    input('input', 'insertFromComposition', '你');
    compose('compositionend', '你');
    assert(source.value === '你', 'insertFromComposition committed more than once');
    assert(!input('beforeinput', 'insertText', '你', true), 'fresh insertText not handled');
    assert(source.value === '你你', 'final composition input swallowed identical typing');
  }

  for (const phase of ['beforeinput', 'input']) {
    editor.setSource('');
    compose('compositionstart');
    compose('compositionupdate', 'ni');
    input(phase, 'insertFromComposition', '你', phase === 'beforeinput');
    compose('compositionend');
    assert(source.value === '你', `${phase} composition settlement`);
    assert(!input('beforeinput', 'insertText', '你', true), `${phase} fresh insertText not handled`);
    assert(source.value === '你你', `${phase} insertFromComposition swallowed identical typing`);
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
  editor.setSource('alpha beta gamma\n'.repeat(100));
  const nextFrame = () => new Promise(resolve => requestAnimationFrame(resolve));
  await nextFrame();
  const canvas = document.querySelector('#editor-canvas');
  const {left, top} = canvas.getBoundingClientRect();
  const mouse = (type, dy) => canvas.dispatchEvent(new PointerEvent(type, {
    pointerType: 'mouse', pointerId: 7, button: 0, isPrimary: true, clientX: left + 94, clientY: top + dy,
  }));
  const wheel = (deltaY, deltaX = 0) => canvas.dispatchEvent(new WheelEvent('wheel', {deltaX, deltaY, cancelable: true}));
  const calls = {dom_mirror: 0, pointer_move: 0, wheel: 0};
  const prototype = wasm.PlaygroundEditor.prototype;
  let live;
  const originals = {};
  for (const name of Object.keys(calls)) {
    originals[name] = prototype[name];
    prototype[name] = function(...args) {
      live = this;
      calls[name]++;
      return originals[name].apply(this, args);
    };
  }
  try {
    assert(wheel(-30), 'scroll at top should chain');
    mouse('pointerdown', 8);
    const initial = proxy().selectionEnd;
    calls.dom_mirror = 0;
    mouse('pointermove', 28);
    mouse('pointermove', 48);
    assert(!wheel(40) && !wheel(60), 'wheel not consumed');
    assert(!Object.values(calls).some(Boolean), 'raw events entered editor or mirror');
    await nextFrame();
    const line = () => Number(/Ln (\d+)/.exec(document.querySelector('#editor-cursor').textContent)?.[1]);
    assert(calls.pointer_move === 1 && calls.wheel === 1 && line() === 8, `bad coalesced drag at line ${line()}`);
    assert(!wheel(40), 'stationary drag wheel not consumed');
    await nextFrame();
    assert(line() === 10 && calls.pointer_move === 1 && calls.wheel === 2, 'stationary pointer missed scroll');
    assert(calls.dom_mirror === 0 && proxy().selectionEnd === initial, 'mid-drag IME mirror update');
    assert(!wheel(40), 'release wheel not consumed');
    mouse('pointerup', 48);
    assert(calls.dom_mirror === 1 && line() === 12 && proxy().selectionEnd === initial + 11 * 17,
      `release lost the final scroll at line ${line()}`);
    await nextFrame();
    assert(!wheel(20), 'plain wheel not consumed');
    await nextFrame();
    assert(calls.dom_mirror === 1, 'scroll copied the mirror');

    editor.setSource('alpha beta gamma\n'.repeat(100));
    await nextFrame();
    assert(!wheel(20) && !wheel(-30), 'top reversal should consume both deltas');
    assert(wheel(-1), 'excess reverse travel should chain');
    await nextFrame();
    assert(live.scroll_state()[1] === 0, 'top reversal drifted');
    const bottom = live.scroll_state()[3];
    assert(!wheel(bottom - 5), 'failed to approach bottom');
    await nextFrame();
    assert(live.scroll_state()[1] === bottom - 5, 'expected 5px of travel');
    assert(!wheel(10) && wheel(10), 'exhausted travel should chain immediately');
    await nextFrame();
    assert(live.scroll_state()[1] === bottom, 'bottom overshoot');
    assert(!wheel(-20) && !wheel(30) && !wheel(-4), 'reversal near bottom');
    await nextFrame();
    assert(live.scroll_state()[1] === bottom - 4, 'overshoot leaked into fresh travel');

    editor.setSource(('alpha beta gamma '.repeat(20) + '\n').repeat(100));
    await nextFrame();
    const [, , maxX, maxY] = live.scroll_state();
    assert(maxX > 0 && maxY > 5, 'expected both axes to scroll');
    assert(!wheel(maxY) && wheel(10, 1), 'minor drift consumed vertical overflow');
    await nextFrame();
    assert(live.scroll_state()[0] === 0, 'incidental horizontal drift was queued');
    assert(!wheel(-5) && !wheel(10, 1), 'partial primary travel should consume both axes');
    await nextFrame();
    assert(live.scroll_state()[0] === 1 && live.scroll_state()[1] === maxY, 'partial wheel travel lost');
    assert(!wheel(-5), 'failed to make room for touch');
    const pan = (type, x, y) => canvas.dispatchEvent(new PointerEvent(type, {
      pointerType: 'touch', pointerId: 8, button: 0, isPrimary: true, clientX: left + x, clientY: top + y,
    }));
    const scrollBy = window.scrollBy;
    const chained = [];
    window.scrollBy = options => chained.push(options);
    try {
      pan('pointerdown', 40, 80);
      pan('pointermove', 32, 58);
      pan('pointerup', 32, 58);
      assert(chained.length === 1 && chained[0].top === 17 && chained[0].left === 0 &&
        chained[0].behavior === 'instant', 'partial touch overflow lost');
      await nextFrame();
      assert(live.scroll_state()[0] === 9 && live.scroll_state()[1] === maxY, 'touch travel lost');
    } finally { window.scrollBy = scrollBy; }

    for (const multi of [false, true]) {
      editor.setSource(multi ? 'aaaa\naaaa' : 'aaaa');
      editor.jump({byteStart: 1, byteEnd: 1});
      await nextFrame();
      if (multi) {
        const [x, y, h] = live.caret_position();
        for (const type of ['pointerdown', 'pointerup']) canvas.dispatchEvent(new PointerEvent(type, {
          pointerType: 'mouse', pointerId: 9, button: 0, isPrimary: true, ctrlKey: true, metaKey: true,
          clientX: left + x, clientY: top + y + 1.5 * h,
        }));
      }
      const caret = proxy().selectionStart;
      assert(caret === (multi ? 6 : 1), `unexpected deletion caret ${caret}`);
      input('beforeinput', 'deleteContentBackward', null);
      proxy().value = proxy().value.slice(0, caret - 1) + proxy().value.slice(caret);
      proxy().setSelectionRange(caret - 1, caret - 1);
      input('input', 'deleteContentBackward', null);
      assert(source.value === (multi ? 'aaa\naaa' : 'aaa'), 'lost semantic multicursor deletion');
      assert(proxy().selectionStart === (multi ? 4 : 0), 'ambiguous deletion moved to end of run');
    }

    for (const [kind, caret, after, next] of [
      ['deleteContentForward', 1, 'aaa', 1],
      ['deleteWordForward', 1, 'a', 1],
      ['deleteWordBackward', 2, 'aa', 0],
    ]) {
      editor.setSource('aaaa');
      editor.jump({byteStart: caret, byteEnd: caret});
      input('beforeinput', kind, null);
      proxy().value = after;
      proxy().setSelectionRange(next, next);
      input('input', kind, null);
      assert(source.value === after && proxy().selectionStart === next, `unexpected ${kind} result`);
    }
    const metrics = live.cursor_metrics();
    assert(metrics === live.cursor_metrics() && metrics.length === 5 && metrics[0] === 1 && metrics[1] === 1,
      'cursor metrics storage or values changed');

    const nativeInsert = (data, before = true) => {
      if (before) assert(input('beforeinput', 'insertText', data), 'non-cancelable beforeinput');
      const field = proxy();
      field.value = field.value.slice(0, field.selectionStart) + data + field.value.slice(field.selectionEnd);
      input('input', 'insertText', data);
    };
    const large = Array.from({length: 4000}, (_, i) => `line ${i.toString().padStart(4, '0')} abcdef\n`).join('');
    const at = 32000;
    editor.setSource(large);
    editor.jump({byteStart: at, byteEnd: at});
    await nextFrame();
    const excerpt = proxy().value;
    calls.dom_mirror = 0;
    assert(!wheel(2400), 'large window did not scroll');
    await nextFrame();
    assert(calls.dom_mirror === 1 && proxy().value !== excerpt, 'paint left the previous excerpt installed');
    nativeInsert('Ω');
    assert(source.value === large.slice(0, at) + 'Ω' + large.slice(at), 'lost native input after a window slide');
    const edited = source.value;
    assert(!wheel(-1800), 'expected queued window change');
    nativeInsert('λ');
    assert(source.value === edited.slice(0, at + 1) + 'λ' + edited.slice(at + 1), 'lost input before queued paint');

    editor.setSource(large);
    editor.jump({byteStart: at, byteEnd: at});
    await nextFrame();
    assert(!wheel(2400), 'expected pending scroll before input-only edit');
    nativeInsert('中', false);
    assert(source.value === large.slice(0, at) + '中' + large.slice(at), 'input-only edit lost after scroll');

    editor.setSource(large);
    editor.jump({byteStart: at, byteEnd: at});
    await nextFrame();
    compose('compositionstart');
    compose('compositionupdate', 'ni');
    assert(!wheel(2400), 'expected scroll during composition');
    await nextFrame();
    live.resize(360, 180, 2);
    assert(live.prepare(), 'composition zoom skipped');
    compose('compositionend', '你');
    assert(source.value === large.slice(0, at) + '你' + large.slice(at), 'IME lost on window change');

    const dragText = 'alpha beta gamma\n'.repeat(100);
    editor.setSource(dragText);
    await nextFrame();
    mouse('pointerdown', 9);
    const anchor = proxy().selectionStart;
    mouse('pointermove', 49);
    nativeInsert('Ω', false);
    assert(!canvas.hasPointerCapture(7), 'input-only drag retained pointer capture');
    assert(source.value === dragText.slice(0, anchor) + 'Ω' + dragText.slice(anchor + 2 * 17),
      'input-only drag lost the browser edit or final selection');
    mouse('pointermove', 110);
    await nextFrame();
    assert(proxy().selectionEnd === anchor + 1, 'input-only drag stayed active');
    for (const ime of [false, true]) {
      editor.setSource(dragText);
      await nextFrame();
      mouse('pointerdown', ime ? 30 : 9);
      const start = proxy().selectionStart;
      mouse('pointermove', ime ? 70 : 49);
      assert(!wheel(40), 'wheel during drag');
      if (ime) {
        compose('compositionstart');
        compose('compositionupdate', 'ni');
        assert(!wheel(40), 'wheel during composition');
        await nextFrame();
        assert(source.value === dragText, 'preedit committed too early');
        compose('compositionend', '你');
      } else nativeInsert('!');
      assert(!canvas.hasPointerCapture(7), 'editing retained pointer capture');
      const inserted = ime ? '你' : '!';
      assert(source.value === dragText.slice(0, start) + inserted + dragText.slice(start + 4 * 17),
        `wrong drag replacement for ${inserted} at ${start}, removed ${dragText.length - source.value.length + 1}`);
      mouse('pointermove', 120);
      await nextFrame();
      assert(proxy().selectionEnd === start + 1, 'retired pointer extended selection');
    }
  } finally { Object.assign(prototype, originals); }

  const text = source.value;
  const selection = [proxy().selectionStart, proxy().selectionEnd];
  input('beforeinput', 'insertText', '!', true);
  const changed = source.value;
  assert(changed !== text, 'edit before backend switch');
  let sibling, freed = false;
  editor.setEditorBackend('wgpu', {create_shared(next) {
    sibling = next;
    return {
      present_editor() { throw new Error('simulated device loss'); },
      free() { freed = true; },
    };
  }});
  await nextFrame();
  const restored = document.querySelector('#editor-canvas');
  assert(sibling && sibling !== canvas && restored !== sibling && freed, 'device loss did not replace the canvas');
  assert(source.hidden && document.activeElement === proxy() && source.value === changed, 'backend swap lost live editor');
  proxy().dispatchEvent(new KeyboardEvent('keydown', {
    key: 'z', code: 'KeyZ', ctrlKey: true, metaKey: true, cancelable: true,
  }));
  assert(source.value === text && proxy().selectionStart === selection[0] && proxy().selectionEnd === selection[1],
    'backend swap lost undo history or selection');
  assert(!restored.dispatchEvent(new WheelEvent('wheel', {deltaX: 0, deltaY: 10, cancelable: true})),
    'replacement canvas lost wheel handler');
  await nextFrame();
  const context = CanvasRenderingContext2D.prototype;
  const upload = context.putImageData;
  const presenter = wasm.CpuPresenter.prototype;
  const invalidate = presenter.invalidate;
  let invalidations = 0;
  let uploads = 0;
  let failures = 0;
  let fullUploads = 0;
  presenter.invalidate = function() { invalidations++; return invalidate.call(this); };
  context.putImageData = function(image, x, y) {
    uploads++;
    if (failures > 0) { failures--; throw new Error('simulated upload failure'); }
    if (x === 0 && y === 0 && image.width === restored.width && image.height === restored.height) fullUploads++;
    return upload.call(this, image, x, y);
  };
  try {
    const lostEvent = new Event('contextlost', {cancelable: true});
    restored.dispatchEvent(lostEvent);
    assert(!lostEvent.defaultPrevented && invalidations === 1, 'Canvas2D automatic restoration blocked');
    restored.dispatchEvent(new Event('contextrestored'));
    await nextFrame();
    assert(invalidations === 2 && uploads === 1 && fullUploads === 1, 'context restore did not repaint the full idle frame');
    failures = 1;
    restored.dispatchEvent(new Event('contextrestored'));
    await nextFrame();
    assert(uploads === 3 && fullUploads === 2 && source.hidden, 'transient upload failure did not recover in one retry');
    editor.jump({byteStart: 2, byteEnd: 9});
    failures = 3;
    await nextFrame();
    assert(uploads === 5 && failures === 1, 'persistent upload was not bounded to one retry');
    assert(!source.hidden && !source.readOnly && restored.hidden && proxy().hidden && document.activeElement === source,
      'failed upload did not restore the focused textarea');
    assert(source.value === text && source.selectionStart === 2 && source.selectionEnd === 9,
      'textarea recovery lost the source or selection');
  } finally {
    context.putImageData = upload;
    presenter.invalidate = invalidate;
  }
  source.blur();
  return 'composition, focus retirement, clipped replacement, window freshness, drag retirement, sequential wheel clamping, GPU and Canvas2D recovery';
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
  class CanvasRenderingContext2D {
    putImageData() {}
    drawImage() {}
  }
  class Element extends EventTarget {
    constructor(id) {
      super(); this.id = id; this.value = ''; this.style = {}; this.parentElement = this;
      this.setSelectionRange(0, 0);
    }
    setSelectionRange(a, b, direction) { this.selectionStart = a; this.selectionEnd = b; this.selectionDirection = direction; }
    toggleAttribute() {}
    replaceChildren() {}
    getBoundingClientRect() { return {left: 0, top: 0, width: 420, height: 260}; }
    getContext() { return new CanvasRenderingContext2D(); }
    setPointerCapture(id) { this.capture = id; }
    hasPointerCapture(id) { return this.capture === id; }
    releasePointerCapture() { this.capture = undefined; }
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
    CanvasRenderingContext2D, PointerEvent: DomEvent, WheelEvent: DomEvent,
    ImageData: class { constructor(data, width, height) { Object.assign(this, {data, width, height}); } }, ResizeObserver: Observer, MutationObserver: Observer,
    InputEvent: DomEvent, KeyboardEvent: DomEvent, CompositionEvent: DomEvent,
    requestAnimationFrame: callback => setImmediate(callback), cancelAnimationFrame: clearImmediate, matchMedia: () => new EventTarget(),
    document: Object.assign(new EventTarget(), {
      createDocumentFragment: () => ({append() {}}),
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
