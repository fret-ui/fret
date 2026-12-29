// Run the same event traces in Chromium and Node with the web wasm-bindgen package.
function scrollDuringDrag(canvas, point, live, assert) {
  const measure = canvas.getBoundingClientRect;
  const rect = canvas.getBoundingClientRect();
  try {
    point('pointerdown', 9);
    const start = live.selection_utf16()[0];
    point('pointermove', 49);
    canvas.getBoundingClientRect = () => new DOMRect(rect.left, rect.top - 40, rect.width, rect.height);
    window.dispatchEvent(new Event('scroll'));
    point('pointerup', 49);
    assert(live.selection_utf16().join() === [start, start + 4 * 17].join(),
      'page scroll did not re-hit the stationary pointer before release');
  } finally { canvas.getBoundingClientRect = measure; }
}

async function countBoundsAllocations(canvas, run) {
  const measure = canvas.getBoundingClientRect;
  const fixed = canvas.getBoundingClientRect();
  const {DOMRect, Float32Array} = globalThis;
  const {subarray} = Float32Array.prototype;
  const counts = {rects: 0, arrays: 0, views: 0};
  const count = (ctor, key) => new Proxy(ctor, {
    construct(target, args) {
      counts[key]++;
      return Reflect.construct(target, args);
    },
  });
  try {
    // Isolate host allocations from the simulated browser's layout read.
    canvas.getBoundingClientRect = () => fixed;
    globalThis.DOMRect = count(DOMRect, 'rects');
    globalThis.Float32Array = count(Float32Array, 'arrays');
    Float32Array.prototype.subarray = function(...args) {
      counts.views++;
      return subarray.apply(this, args);
    };
    await run();
  } finally {
    Float32Array.prototype.subarray = subarray;
    Object.assign(globalThis, {DOMRect, Float32Array});
    canvas.getBoundingClientRect = measure;
  }
  return counts;
}

export async function replay(editor, wasm, font) {
  const source = document.querySelector('#source');
  const proxy = () => document.querySelector('#editor-input');
  let checks = 0;
  const assert = (ok, message) => {
    checks++;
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
  proxy().setSelectionRange(proxy().value.length, proxy().value.length);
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
    const beforeScroll = live.selection_utf16().join();
    document.querySelector('#editor-cursor').dispatchEvent(new Event('scroll'));
    await nextFrame();
    assert(calls.pointer_move === 1 && live.selection_utf16().join() === beforeScroll,
      'unrelated scroll re-hit a stationary drag');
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
    const mixed = 'first\n中\t👩‍💻e\u0301אבג tail';
    editor.setSource(mixed + ' remaining text\nlast');
    const endByte = new TextEncoder().encode(mixed).length;
    editor.jump({byteStart: endByte, byteEnd: endByte});
    const mirrorBox = document.querySelector('.editor-proxy-mirror');
    assert(mirrorBox.firstChild.data === mixed && mirrorBox.children[0].offsetLeft > 0 &&
      proxy().scrollLeft === mirrorBox.children[0].offsetLeft && proxy().scrollTop === mirrorBox.children[0].offsetTop,
      'mixed-script textarea scroll ignored measured marker');
    if (!document.defaultView) {
      Object.assign(mirrorBox.children[0], {offsetLeft: undefined, offsetTop: 0});
      editor.jump({byteStart: 0, byteEnd: 0});
      assert(proxy().scrollLeft === 0 && proxy().scrollTop === 0, 'missing marker offsets did not reset scroll');
      Object.assign(mirrorBox.children[0], {offsetLeft: 87, offsetTop: 321});
    }
    const rtl = 'first\nאבגדהمرحبا';
    editor.setSource(rtl + '\nlast');
    proxy().dir = 'rtl';
    proxy().setSelectionRange(9, rtl.length - 1, 'backward');
    proxy().dispatchEvent(new Event('selectionchange'));
    const style = getComputedStyle(proxy());
    const measured = getComputedStyle(mirrorBox);
    assert(mirrorBox.firstChild.data === rtl.slice(0, 9) && mirrorBox.lastChild.data === rtl.slice(9) &&
      proxy().selectionDirection === 'backward' && mirrorBox.dir === 'rtl', 'RTL caret lost following line context');
    assert(parseFloat(style.fontSize) >= 16 && measured.fontSize === style.fontSize && measured.font === style.font &&
      style.lineHeight === '20px' && measured.lineHeight === style.lineHeight && measured.tabSize === style.tabSize,
      'proxy and mirror need the same mobile-safe metrics');
    const longRtl = 'אבגדה'.repeat(100);
    if (!document.defaultView) mirrorBox.children[0].offsetLeft = -3017;
    editor.setSource(longRtl);
    const rtlEnd = new TextEncoder().encode(longRtl).length;
    editor.jump({byteStart: rtlEnd, byteEnd: rtlEnd});
    assert(proxy().scrollLeft < 0 && Math.abs(proxy().scrollLeft - mirrorBox.children[0].offsetLeft) <= 1,
      'RTL scroll lost the signed marker offset');
    if (!document.defaultView) mirrorBox.children[0].offsetLeft = 87;
    proxy().dir = 'ltr';
    for (const kind of ['insertText', 'insertReplacementText']) {
      editor.setSource('abc');
      editor.jump({byteStart: 1, byteEnd: 2});
      input('beforeinput', kind, 'b');
      proxy().setSelectionRange(2, 2);
      input('input', kind, 'b');
      assert(source.value === 'abc' && live.selection_utf16().join() === (kind === 'insertText' ? '2,2' : '1,2'),
        `same-text ${kind} lost its selection semantics`);
      nativeInsert('!');
      assert(source.value === (kind === 'insertText' ? 'ab!c' : 'a!c'), `wrong caret after ${kind}`);
    }
    for (const kind of ['deleteContentBackward', 'deleteContentForward', 'deleteWordBackward', 'deleteWordForward',
      'deleteByCut', 'insertLineBreak', 'insertParagraph']) {
      editor.setSource('abcd\n'.repeat(16000));
      proxy().dispatchEvent(new KeyboardEvent('keydown', {
        key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
      }));
      const p = proxy();
      assert(live.selection_utf16().join() === '0,80000' && p.selectionStart === p.value.length &&
        p.value.length < 80000, `${kind} needs a truncated full selection`);
      assert(input('beforeinput', kind, null), `non-cancelable ${kind}`);
      const expected = kind.startsWith('insert') ? '\n' : '';
      if (expected) p.value += expected;
      else if (kind.endsWith('Backward')) p.value = p.value.slice(0, kind === 'deleteWordBackward' ? -5 : -1);
      input('input', kind, null);
      assert(source.value === expected && p.value === expected, `${kind} only edited the excerpt`);
    }
    for (const [tail, corrected, data] of [['hello', 'hello', 'hello'], ['hello', 'hello!', 'hello!'],
      ['hello', 'hello!', null], ['aaaaa', 'aaaaaa', 'a'], ['aaaaa', 'aaaa', null]]) {
      const before = 'abcd\n'.repeat(15999) + tail;
      editor.setSource(before);
      proxy().dispatchEvent(new KeyboardEvent('keydown', {
        key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
      }));
      const p = proxy();
      assert(p.value.length < before.length && p.selectionStart === p.value.length, 'expected truncated placeholder');
      input('beforeinput', 'insertReplacementText', data);
      p.value = p.value.slice(0, -tail.length) + corrected;
      p.setSelectionRange(p.value.length, p.value.length);
      input('input', 'insertReplacementText', data);
      assert(source.value === before.slice(0, -tail.length) + corrected, 'autocorrect erased hidden selection');
      if (tail === corrected) assert(live.selection_utf16().join() === '0,80000', 'no-op correction dropped selection');
    }
    editor.setSource('alpha beta gamma\n'.repeat(100));
    await nextFrame();
    scrollDuringDrag(canvas, mouse, live, assert);
    const large = Array.from({length: 4000}, (_, i) => `line ${i.toString().padStart(4, '0')} abcdef\n`).join('');
    const at = 32000;
    editor.setSource(large);
    editor.jump({byteStart: at, byteEnd: at});
    await nextFrame();
    const prefix = proxy().value.slice(0, proxy().selectionEnd);
    const box = document.querySelector('.editor-proxy-mirror');
    const marker = box.children[0];
    assert(box.getAttribute('aria-hidden') === 'true' && box.firstChild.data === prefix &&
      marker.textContent === '\u200b', 'missing measured textarea prefix');
    const [, caretY, caretHeight] = live.caret_position();
    assert(prefix.split('\n').length > 30 && marker.offsetTop > 0 && marker.offsetLeft > 0 &&
      proxy().scrollTop === marker.offsetTop && proxy().scrollLeft === marker.offsetLeft &&
      parseFloat(proxy().style.top) === Math.round(caretY) &&
      Math.abs(parseFloat(proxy().style.height) - caretHeight) < 0.001, 'textarea caret offset counted twice');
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
    for (const distance of [0, 19500, -19500]) {
      const text = dragText.repeat(40);
      editor.setSource(text);
      await nextFrame();
      if (distance < 0) {
        assert(!wheel(-distance), 'failed to position reverse correction');
        await nextFrame();
      }
      mouse('pointerdown', distance < 0 ? 29 : 9);
      const p = proxy();
      const origin = live.selection_utf16()[0] - p.selectionStart;
      const from = p.selectionStart - 2;
      const start = origin + from;
      if (distance) assert(!wheel(distance), 'correction drag did not scroll');
      mouse('pointermove', distance < 0 ? 9 : 49);
      p.value = p.value.slice(0, from) + 'OK' + p.value.slice(from + 3);
      p.setSelectionRange(from + 2, from + 2);
      input('input', 'insertReplacementText', 'OK');
      assert(!canvas.hasPointerCapture(7) && source.value === text.slice(0, start) + 'OK' + text.slice(start + 3),
        `frozen correction missed its absolute range during drag ${distance}`);
      assert(live.selection_utf16().join() === [start + 2, start + 2].join(), 'correction did not place the caret');
    }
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
  return `Textarea ${checks} checks covering composition, focus retirement, clipping, scroll, drag and presenter recovery`;
}

// Exercise the native EditContext object in Chromium and the same event sequence in Node.
export async function replayEditContext(editor, wasm, font) {
  const source = document.querySelector('#source');
  const host = document.querySelector('#editor-surface');
  const canvas = document.querySelector('#editor-canvas');
  let checks = 0;
  const assert = (ok, message) => {
    checks++;
    if (!ok) throw new Error(`${message} (${document.querySelector('#source-status').textContent})`);
  };
  const nextFrame = () => new Promise(resolve => requestAnimationFrame(resolve));
  const proto = EditContext.prototype;
  const {updateSelectionBounds, updateControlBounds, updateCharacterBounds} = proto;
  const bridge = wasm.PlaygroundEditor.prototype;
  const {selection_bounds, composition_update_formatted, character_bounds} = bridge;
  const chunks = [];
  bridge.character_bounds = function(from, to) {
    chunks.push([from, to]);
    return character_bounds.call(this, from, to);
  };
  let live, control, selection, characters, mark;
  // Native EditContext consumes a snapshot. Keep earlier observations stable
  // when the host reuses its submission rectangles and typed-array views.
  const snapshot = ({x, y, width, height, left, top, right, bottom}) => ({x, y, width, height, left, top, right, bottom});
  const reports = [];
  proto.updateSelectionBounds = function(rect) {
    selection = snapshot(rect);
    reports.push(selection);
    return updateSelectionBounds.call(this, rect);
  };
  proto.updateControlBounds = function(rect) {
    control = rect;
    return updateControlBounds.call(this, rect);
  };
  proto.updateCharacterBounds = function(start, rects) {
    characters = {start, rects: rects.map(snapshot)};
    return updateCharacterBounds.call(this, start, rects);
  };
  bridge.selection_bounds = function() { live = this; return selection_bounds.call(this); };
  bridge.composition_update_formatted = function(...args) {
    mark = args;
    return composition_update_formatted.apply(this, args);
  };
  const compose = (type, data = '', target = host.editContext) =>
    target.dispatchEvent(new CompositionEvent(type, {data}));
  const update = (from, to, text, start = from + text.length, end = start, context = host.editContext) => {
    // Native textupdate fires after the user agent has applied the splice.
    context.updateText(from, to, text);
    context.updateSelection(start, end);
    context.dispatchEvent(new TextUpdateEvent('textupdate', {
      updateRangeStart: from, updateRangeEnd: to, text, selectionStart: start, selectionEnd: end,
    }));
  };
  try {
    source.value = '';
    editor.mountEditor(wasm, font);
    host.focus({preventScroll: true});
    const ec = host.editContext;
    assert(ec instanceof EditContext && !host.hidden && document.querySelector('#editor-input').hidden &&
      document.activeElement === host, 'missing focused EditContext');
    const row = 'alpha beta gamma\n';
    const doc = row.repeat(100);
    editor.setSource(doc);
    await nextFrame();
    const rect = canvas.getBoundingClientRect();
    const near = (a, b) => Math.abs(a - b) < 0.001;
    assert(control.left === rect.left && control.top === rect.top && control.width === rect.width &&
      control.height === rect.height, 'control bounds missed viewport offset');
    assert(live.selection_bounds() === live.selection_bounds() && selection.width === 2, 'caret storage or width');
    const point = (type, y, x = 92, multi = false) => canvas.dispatchEvent(new PointerEvent(type, {
      pointerType: 'mouse', pointerId: 12, button: 0, isPrimary: true, ctrlKey: multi, metaKey: multi,
      clientX: rect.left + x, clientY: rect.top + y,
    }));
    const wheel = (deltaY, target = canvas, ctrlKey = false) =>
      target.dispatchEvent(new WheelEvent('wheel', {deltaX: 0, deltaY, cancelable: true, bubbles: true, ctrlKey}));
    const outside = document.querySelector('#editor-cursor');
    const requestBounds = (rangeStart, rangeEnd) => {
      chunks.length = 0;
      ec.dispatchEvent(new CharacterBoundsUpdateEvent('characterboundsupdate', {rangeStart, rangeEnd}));
      return characters.rects;
    };
    const checkBounds = () => {
      const [x, y, w, h] = live.selection_bounds();
      assert(near(selection.left, rect.left + x) && near(selection.top, rect.top + y) &&
        near(selection.width, w) && near(selection.height, h), `wrong viewport selection ${x},${y},${w},${h}`);
    };
    assert(wheel(40, outside), 'outside wheel consumed without capture');
    assert(!wheel(150), 'scroll to drag start');
    await nextFrame();
    checkBounds();
    assert(selection.width === 0 && selection.height === 0, 'off-screen caret retained stale bounds');
    point('pointerdown', 35);
    point('pointermove', 230);
    await nextFrame();
    checkBounds();
    const [a, b] = live.selection_utf16();
    assert(Math.floor(a / row.length) === 9 && Math.floor(b / row.length) === 19, `expected lines 10..20, got ${a}..${b}`);
    const first = [...live.character_bounds(a, a + 1)];
    const last = live.character_bounds(b - 1, b);
    assert(near(selection.top, rect.top + first[1]) && near(selection.bottom, rect.top + last[1] + last[3]),
      'selection did not span exactly lines 10..20');
    assert(wheel(40, outside, true) && !wheel(40, outside), 'outside drag wheel or zoom routing');
    await nextFrame();
    checkBounds();
    assert(live.scroll_state()[1] === 190 && live.selection_utf16()[1] === b + 2 * row.length,
      'wheel over footer did not extend captured selection');
    point('pointerup', 230);
    checkBounds();
    assert(ec.selectionStart === a && ec.selectionEnd === b + 2 * row.length, 'released selection mirror');
    assert(reports.length >= 5 && reports.every(r => r.left >= rect.left && r.top >= rect.top &&
      r.right <= rect.right && r.bottom <= rect.bottom), 'reported selection escaped canvas');
    const measure = canvas.getBoundingClientRect;
    let reads = 0, shift = 0, toolbarDelta = 0, height = rect.height;
    canvas.getBoundingClientRect = () => {
      reads++;
      return new DOMRect(rect.left + shift, rect.top - shift + toolbarDelta, rect.width, height);
    };
    try {
      await nextFrame();
      assert(reads === 0, 'idle paint forced canvas layout');
      canvas.dispatchEvent(new Event('contextrestored'));
      await nextFrame();
      assert(reads === 1, 'scheduled paint missed canvas layout or measured twice');
      const old = selection;
      const requested = requestBounds(a, a + 257);
      assert(characters.start === a && requested.length === 257 && chunks.length === 3 &&
        chunks.every(([from, to], i) => from === a + i * 128 && to === Math.min(a + 257, from + 128)),
        'character bounds truncated or overran a UTF-16 chunk');
      assert(requested[0].width > 0 && requested.at(-1).x === 0 && requested.at(-1).y === 0 &&
        requested.at(-1).width === 0 && requested.at(-1).height === 0, 'offscreen glyph was translated');
      if (!document.defaultView) {
        toolbarDelta = 23;
        document.querySelector('.player-toolbar').resize();
        assert(control.top === rect.top + 23 && selection.top === old.top + 23 &&
          characters.rects[0].top === requested[0].top + 23, 'toolbar reflow left stale EditContext bounds');
        const measured = reads;
        await nextFrame();
        assert(reads === measured, 'toolbar observation scheduled idle layout');
        toolbarDelta = 0;
      }
      shift = 17;
      window.dispatchEvent(new Event('scroll'));
      assert(selection.left === old.left + shift && selection.top === old.top - shift &&
        control.top === rect.top - shift, 'scroll left stale viewport coordinates');
      assert(characters.rects !== requested && characters.rects.length === 257 &&
        characters.rects[0].left === requested[0].left + shift && characters.rects[0].top === requested[0].top - shift,
        'viewport scroll left stale character bounds');
      shift = 0;
      height = 70;
      window.dispatchEvent(new Event('resize'));
      assert(selection.bottom === rect.top + height, 'selection escaped resized canvas before paint');
      assert(characters.rects.every(r => r.height ? r.top >= rect.top && r.bottom <= rect.top + height &&
        r.left >= rect.left && r.right <= rect.right : r.x === 0 && r.y === 0 && r.width === 0),
        'character escaped resized canvas before paint');
      height = rect.height;
      window.dispatchEvent(new Event('resize'));
      checkBounds();
    } finally { canvas.getBoundingClientRect = measure; }
    update(a, ec.selectionEnd, 'rewrite');
    assert(source.value === doc.slice(0, a) + 'rewrite' + doc.slice(b + 2 * row.length), 'selection rewrite');
    editor.setSource(doc);
    await nextFrame();
    const glyph = requestBounds(2 * row.length, 2 * row.length + 1)[0];
    assert(glyph.height > 0 && !wheel(20), 'expected visible character before scroll');
    await nextFrame();
    assert(near(characters.rects[0].top, glyph.top - 20), 'wheel left stale character bounds');
    const preview = document.querySelector('#preview-wheel-target');
    let previewWheels = 0;
    const countPreview = () => { previewWheels++; };
    preview.addEventListener('wheel', countPreview);
    const capture = canvas.setPointerCapture;
    canvas.setPointerCapture = () => { throw new Error('capture refused'); };
    try {
      for (const type of ['pointerup', 'pointercancel']) {
        point('pointerdown', 24);
        const before = live.scroll_state()[1];
        const hits = previewWheels;
        assert(wheel(10, preview, true) && previewWheels === hits + 1, 'drag stole preview zoom');
        window.dispatchEvent(new PointerEvent(type, {pointerId: 99}));
        assert(!wheel(20, preview) && previewWheels === hits + 1, 'preview processed captured wheel');
        assert(!wheel(10), 'canvas drag wheel lost');
        window.dispatchEvent(new PointerEvent(type, {pointerId: 12}));
        assert(live.scroll_state()[1] === before + 30 && wheel(10, preview) && previewWheels === hits + 2,
          `wheel doubled or ${type} did not retire refused capture`);
      }
    } finally {
      canvas.setPointerCapture = capture;
      preview.removeEventListener('wheel', countPreview);
    }
    editor.setSource('');
    update(0, 0, 'x');
    update(1, 1, 'y');
    assert(source.value === 'xy', 'typing was not applied');
    host.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'z', code: 'KeyZ', ctrlKey: true, metaKey: true, cancelable: true,
    }));
    assert(source.value === '' && ec.text === '', 'typing did not coalesce into one undo');
    for (const [start, end] of [[1, 3], [3, 1]]) {
      editor.setSource('abcd');
      update(1, 3, '🌏', start, end);
      assert(source.value === 'a🌏d' && live.selection_utf16().join() === [start, end].join(),
        'directed post-edit selection lost');
      update(1, 1, '', 0, 0);
      assert(ec.selectionStart === 0 && ec.selectionEnd === 0 && live.selection_utf16().join() === '0,0',
        'selection-only update lost');
    }
    editor.setSource('aaaa');
    editor.jump({byteStart: 2, byteEnd: 2});
    update(1, 2, '');
    assert(source.value === 'aaa' && ec.selectionStart === 1, 'backward deletion');
    update(1, 2, '');
    assert(source.value === 'aa' && ec.selectionStart === 1, 'forward deletion');
    update(1, 1, '🌏');
    update(3, 3, 'x');
    update(3, 3, '', 4, 4);
    assert(source.value === 'a🌏xa' && ec.selectionStart === 4, 'typing or empty update');
    update(3, 3, '');
    assert(source.value === 'a🌏xa' && ec.selectionStart === 3 && live.selection_utf16().join() === '3,3',
      'empty update missed the new selection');
    update(0, 3, 'dictated text');
    assert(source.value === 'dictated textxa', 'dictation replacement outside selection');
    editor.jump({byteStart: 1, byteEnd: 4});
    update(1, 4, '');
    assert(source.value === 'dated textxa', 'empty replacement of selection');
    editor.setSourceReadOnly(true);
    update(0, 1, 'forbidden');
    assert(host.getAttribute('aria-readonly') === 'true' && source.value === 'dated textxa' &&
      ec.text === source.value && ec.selectionStart === 1, 'read-only mirror diverged');
    editor.setSourceReadOnly(false);
    for (const backward of [true, false]) {
      editor.setSource('aaaa\naaaa');
      editor.jump({byteStart: 1, byteEnd: 1});
      const [x, y, h] = live.caret_position();
      point('pointerdown', y + 1.5 * h, x, true);
      point('pointerup', y + 1.5 * h, x, true);
      const at = ec.selectionStart - Number(backward);
      update(at, at + 1, '');
      assert(source.value === 'aaa\naaa' && ec.selectionStart === (backward ? 4 : 5), 'multiple cursor deletion');
    }
    const large = row.repeat(4000);
    for (const backward of [false, true]) {
      for (const local of [10000, 1000]) {
        editor.setSource(large);
        await nextFrame();
        const x = live.character_bounds(4, 5)[0] + 1;
        if (backward) {
          assert(!wheel(19500), 'could not reach reverse drag anchor');
          await nextFrame();
        }
        point('pointerdown', backward ? 29 : 9, x);
        const origin = live.selection_utf16()[0] - ec.selectionStart;
        const absolute = origin + local;
        assert(origin === (backward ? 8829 : 0) && local <= ec.text.length, 'unexpected frozen drag excerpt');
        assert(!wheel(backward ? -19500 : 19500), 'cross-window drag did not scroll');
        point('pointermove', backward ? 9 : 29, x);
        await nextFrame();
        const final = live.dom_mirror();
        try {
          const inside = absolute >= final.origin_utf16() && absolute <= final.end_utf16();
          assert(final.absolute_selection().join() === (backward ? '17021,4' : '4,17021') &&
            final.origin_utf16() === (backward ? 0 : 8829) && inside === (backward ? local === 1000 : local === 10000),
            `unexpected drag extent ${final.absolute_selection()} at ${final.origin_utf16()}`);
        } finally { final.free(); }
        update(0, 0, '', local, local);
        assert(!canvas.hasPointerCapture(12) && live.selection_utf16().join() === [absolute, absolute].join() &&
          source.value === large, 'selection notification kept the cross-window drag');
        update(ec.selectionStart, ec.selectionEnd, '!');
        assert(source.value === large.slice(0, absolute) + '!' + large.slice(absolute),
          'typing after a cross-window selection notification replaced the drag');
      }
    }
    editor.setSource(large);
    editor.jump({byteStart: 32000, byteEnd: 32000});
    await nextFrame();
    const local = ec.selectionStart;
    assert(local < 32000 && !wheel(2400), 'queued scroll on bounded excerpt');
    update(local - 2, local + 1, 'word');
    assert(source.value === large.slice(0, 31998) + 'word' + large.slice(32001), 'stale window origin');
    host.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
    }));
    assert(ec.text.length < source.value.length && ec.selectionEnd <= ec.text.length, 'unbounded select all');
    update(ec.selectionStart, ec.selectionEnd, 'all');
    assert(source.value === 'all', 'clipped EditContext selection lost full replacement');
    const big = 'abcd\n'.repeat(16000);
    const selectAll = () => {
      editor.setSource(big);
      host.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
      }));
      assert(live.selection_utf16().join() === '0,80000' && ec.selectionStart === ec.selectionEnd &&
        ec.selectionEnd === ec.text.length, 'expected clipped Ctrl+A');
    };
    selectAll();
    const origin = big.length - ec.text.length;
    const sample = requestBounds(ec.text.length - 256, ec.text.length);
    assert(sample.length === 256 && sample.some(r => r.width > 0) && chunks.length === 2,
      'committed long document did not return both chunks');
    const previousPublication = characters;
    update(2, 4, '!');
    window.dispatchEvent(new Event('scroll'));
    assert(characters === previousPublication, 'text change retained stale bounds request');
    assert(source.value === big.slice(0, origin + 2) + '!' + big.slice(origin + 4), 'local edit erased Ctrl+A');
    selectAll();
    const base = ec.selectionStart;
    compose('compositionstart');
    update(base, base, '你🌏好', base + 1, base + 3);
    assert(mark[5] === 0 && mark[6] === big.length, 'Ctrl+A preedit missed committed range');
    const [invisible, firstGlyph, globe, half] = requestBounds(base - 1, base + 3);
    const rawGlyph = live.character_bounds(0, 3);
    assert(!invisible.width && firstGlyph.width > 0 && firstGlyph.x === rect.left + rawGlyph[0] &&
      globe.x === half.x && globe.width === half.width && globe.x === rect.left + rawGlyph[4],
      'clipped selection did not map the mark to display origin zero');
    await nextFrame();
    assert(selection.left === globe.left && selection.width === globe.width, 'marked selection escaped its glyph');
    compose('compositionend', '');
    const canceled = characters;
    window.dispatchEvent(new Event('scroll'));
    assert(characters === canceled && source.value === big && !live.composition_ticket(), 'cancel retained mark or bounds');
    for (const [anchor, head] of [[5001, 50003], [50003, 5001], [0, big.length]]) {
      if (head === big.length) selectAll();
      else {
        editor.setSource(big);
        live.select_utf16(anchor, head);
        canvas.dispatchEvent(new Event('contextrestored'));
        await nextFrame();
      }
      const lo = Math.min(anchor, head), hi = Math.max(anchor, head);
      const at = ec.selectionStart;
      const backward = head === lo;
      assert(at === ec.selectionEnd && at < big.length && (backward || head > at), 'missing truncated excerpt');
      compose('compositionstart');
      update(at, at, '甲');
      const accepted = mark, excerpt = ec.text;
      const gap = backward ? at + 1 : at - 1;
      const disjoint = backward ? at + 2 : at - 2;
      update(disjoint, disjoint + 1, '乙');
      const [hiddenGap] = requestBounds(gap, gap + 1);
      assert(mark === accepted && mark[1] === '甲' && ec.text === excerpt && ec.selectionStart === at + 1 &&
        [hiddenGap.x, hiddenGap.y, hiddenGap.width, hiddenGap.height].every(n => n === 0),
        'disjoint update exposed the truncated selection');
      update(0, 0, '', at, at);
      compose('compositionend', '乙');
      assert(source.value === big && live.selection_utf16().join() === [anchor, head].join(),
        'selection-only update unlocked a rejected truncated splice');
      compose('compositionstart');
      update(at, at, '甲');
      const from = backward ? at : at - 1;
      update(from, backward ? at + 2 : at + 1, '乙');
      assert(mark[5] === lo && mark[6] === hi && mark[1] === '乙', 'hidden expansion changed the committed splice');
      const pair = requestBounds(backward ? from : from - 1, backward ? from + 2 : from + 1);
      const hidden = pair[Number(backward)], shown = pair[Number(!backward)];
      assert(shown.width > 0 && shown.height > 0 && !hidden.width && !hidden.height && !hidden.x && !hidden.y,
        'overwritten excerpt overlapped the visible preedit');
      compose('compositionend', '乙');
      assert(source.value === big.slice(0, lo) + '乙' + big.slice(hi), 'expansion deleted outside a clipped selection');
      if (head !== big.length) {
        editor.setSource(big);
        live.select_utf16(anchor, head);
        canvas.dispatchEvent(new Event('contextrestored'));
        await nextFrame();
        const p = ec.selectionStart;
        update(p, p, '!', backward ? p : p - 1, backward ? p + 2 : p + 1);
        assert(live.selection_utf16().join() === '5001,5002', 'hidden endpoint escaped the inserted text');
        update(ec.selectionStart, ec.selectionEnd, '?');
        assert(source.value === big.slice(0, lo) + '?' + big.slice(hi), 'replacement removed a retained neighbor');
      }
    }
    for (const [lo, hi] of [[3, 3], [1, 2]]) {
      editor.setSource('abc');
      editor.jump({byteStart: lo, byteEnd: hi});
      compose('compositionstart');
      const initialTicket = live.composition_ticket();
      update(0, 0, '', 0, 0);
      assert(live.composition_ticket() === initialTicket && ec.text === 'abc' &&
        ec.selectionStart === lo && ec.selectionEnd === hi, 'empty notification replaced the initial mark');
      update(lo, hi, '甲');
      ec.dispatchEvent(new TextFormatUpdateEvent('textformatupdate', {textFormats: [new TextFormat({
        rangeStart: lo, rangeEnd: lo + 1, underlineStyle: 'solid', underlineThickness: 'thin',
      })]}));
      const clauses = mark[4];
      update(0, 0, '', lo, lo);
      assert(mark[1] === '甲' && mark[2] === 0 && mark[3] === 0 && mark[4] === clauses && clauses.length === 4 &&
        mark[5] === lo && mark[6] === hi, 'selection notification changed the marked splice or clauses');
      update(0, 0, '', 0, 0);
      assert(ec.selectionStart === lo && ec.selectionEnd === lo, 'outside selection moved the marked caret');
      compose('compositionend', '甲');
      assert(source.value === (lo === 3 ? 'abc甲' : 'a甲c'), 'selection notification deleted the prefix');
    }
    editor.setSource('abc');
    editor.jump({byteStart: 1, byteEnd: 2});
    compose('compositionstart');
    for (const rejected of [false, true]) {
      if (rejected) update(1, 2, '🌏', 2, 2);
      const [a, hidden, c] = requestBounds(0, 3);
      const displayed = live.character_bounds(0, 2);
      assert(ec.text === 'abc' && a.width > 0 && c.width > 0 && a.x === rect.left + displayed[0] &&
        c.x === rect.left + displayed[4] && [hidden.x, hidden.y, hidden.width, hidden.height].every(n => n === 0),
        `initial empty mark mapped hidden text to visible ink (rejected=${rejected})`);
    }
    update(0, 0, '', 1, 1);
    compose('compositionend', '甲');
    assert(source.value === 'abc', 'selection notification unlocked a rejected first splice');
    for (const at of [0, 3]) {
      editor.setSource('abc');
      editor.jump({byteStart: at, byteEnd: at});
      compose('compositionstart');
      update(at, at, '甲');
      const accepted = mark, before = ec.text;
      const from = at ? 0 : 2;
      update(from, from + 1, '乙');
      assert(mark === accepted && mark[1] === '甲' && ec.text === before, 'disjoint splice swallowed the gap');
      update(0, 0, '', at, at);
      compose('compositionend', '甲');
      assert(source.value === 'abc', 'rejected disjoint update changed the committed document');
    }
    const full = 'abc\n'.repeat(65536);
    editor.setSource(full);
    host.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'a', code: 'KeyA', ctrlKey: true, metaKey: true, cancelable: true,
    }));
    const initial = ec.text;
    compose('compositionstart');
    update(2, 3, '你');
    assert(ec.text === initial && ec.selectionStart === initial.length, 'over-budget edit was not restored');
    compose('compositionend', '你');
    assert(source.value === full && !live.composition_ticket() && live.selection_utf16().join() === '0,262144',
      'rejected preedit committed against Ctrl+A');
    for (const [old, from, to, data] of [['🌏', 1, 2, '!'], ['a\r\nb', 1, 2, '!'],
      ['a\r\nb', 2, 3, '!'], ['ok', 0, 1, '\ud800'], ['ok', 1, 2, '\udfff']]) {
      editor.setSource('abc');
      compose('compositionstart');
      update(0, 3, old);
      const accepted = live.composition_ticket();
      update(from, to, data);
      assert(ec.text === old && ec.selectionStart === old.length && live.composition_ticket() === accepted,
        'malformed splice poisoned the last accepted context');
      ec.dispatchEvent(new TextFormatUpdateEvent('textformatupdate', {textFormats: [new TextFormat({
        rangeStart: 0, rangeEnd: old.length, underlineStyle: 'solid', underlineThickness: 'thin',
      })]}));
      assert(mark[1] === old && mark[4].length === 4, 'format did not address the restored mark');
      compose('compositionend', '!');
      assert(source.value === 'abc' && ec.text === 'abc' && !live.composition_ticket(), 'format unlocked rejected text');
    }
    for (const [value, from, to] of [['a\u0301b', 1, 2], ['👩‍💻t', 2, 3], ['a\u0301b', 1, 1]]) {
      editor.setSource(value);
      compose('compositionstart');
      update(from, to, '甲');
      compose('compositionend', '甲');
      assert(source.value === value && ec.text === value, 'mid-cluster reconversion widened its splice');
    }
    for (const caret of [0, 1, 2, 3]) {
      editor.setSource('abc');
      editor.jump({byteStart: caret, byteEnd: caret});
      compose('compositionstart');
      update(0, 3, '甲');
      compose('compositionend', '甲');
      assert(source.value === '甲', `first reconversion crossed caret ${caret}`);
    }
    editor.setSource('abc');
    compose('compositionstart');
    update(0, 3, '🌏');
    update(1, 2, '!');
    update(0, 2, '乙');
    compose('compositionend', '乙');
    assert(source.value === '乙', 'valid retry did not clear rejection');
    for (const initial of ['', 'abc']) {
      editor.setSource(initial);
      update(0, 0, 'a\r\nb', 2, 2);
      assert(source.value === initial && ec.text === initial, 'accepted a split CRLF');
      update(0, 0, 'a\r\nb');
      assert(source.value === 'a\nb' + initial && live.selection_utf16().join() === '3,3', 'raw caret not normalized');
    }
    editor.setSource('abc');
    update(0, 0, 'a\r\nb', 6, 1);
    assert(live.selection_utf16().join() === '5,1', 'raw reverse selection lost suffix offset');
    for (const text of ['x'.repeat(4096), '你'.repeat(5500), 'x'.repeat(16500)]) {
      editor.setSource('z');
      compose('compositionstart');
      update(0, 0, text, text.length - 1, text.length);
      const all = requestBounds(0, text.length + 1);
      const last = all.at(-2);
      const bounds = live.selection_bounds();
      assert(all.length === text.length + 1 && chunks.length === Math.ceil(text.length / 128) + 1 &&
        last.width > 0 && last.left === rect.left + bounds[0] && near(last.width, bounds[2]), 'long mark lost final glyph');
      assert(all.at(-1).width > 0 && near(all.at(-1).left, last.right), 'suffix drifted beyond the IME window');
      if (text.length === 4096) {
        // Call character_bounds first on each new frame. Debug WASM counts
        // all Rust allocations from the cached mark refresh through the query.
        const unit = text.length - 20;
        const x = live.character_bounds(unit, unit + 1)[0];
        for (let step = 1; step <= 32; step++) {
          assert(live.wheel(-3, 0), 'expected horizontal preedit scroll');
          const moved = live.character_bounds(unit, unit + 1);
          assert(moved[2] > 0 && near(moved[0], x + 3 * step), 'cached cluster failed to follow scroll');
        }
        await nextFrame();
        const full = live.character_bounds(0, 128);
        const tail = live.character_bounds(4096, 4097);
        assert(full.length === 512 && tail.length === 4 && full.buffer === tail.buffer &&
          tail === live.character_bounds(4096, 4097), 'character queries did not reuse bounded views');
        const counts = await countBoundsAllocations(canvas, async () => {
          for (let step = 1; step <= 32; step++) {
            const previous = characters;
            const consumed = !canvas.dispatchEvent(new WheelEvent('wheel', {deltaX: 3, deltaY: 0, cancelable: true}));
            await nextFrame();
            const moved = characters.rects[unit];
            assert(consumed && characters !== previous && characters.rects.length === 4097 && moved.width > 0 &&
              near(moved.x, rect.left + x + 3 * (32 - step)), `missed character publication on frame ${step}`);
          }
        });
        assert(counts.rects === 0 && counts.arrays === 0 && counts.views === 0,
          `scroll allocated bounds objects ${JSON.stringify(counts)}`);
      }
      compose('compositionend');
    }
    editor.setSource('');
    compose('compositionstart');
    update(0, 0, 'e\u0301👩‍💻\nb', 7, 8);
    await nextFrame();
    const letters = requestBounds(0, 9);
    assert(letters.slice(0, 7).every((r, i) => r.width > 0 && r.x === letters[i < 2 ? 0 : 2].x) &&
      letters[7].width > 0 && selection.x === letters[7].x && selection.width === letters[7].width,
      'cluster or selected newline lost its geometry');
    const originalSelection = selection;
    try {
      canvas.getBoundingClientRect = () => new DOMRect(rect.left, rect.top + 40, rect.width, rect.height);
      canvas.dispatchEvent(new Event('contextrestored'));
      await nextFrame();
      assert(control.top === rect.top + 40 && selection.top === originalSelection.top + 40 &&
        characters.rects[0].top === letters[0].top + 40, 'paint ignored pure canvas movement');
      const published = characters;
      canvas.dispatchEvent(new Event('contextrestored'));
      await nextFrame();
      assert(characters === published, 'unchanged paint republished character geometry');
    } finally { canvas.getBoundingClientRect = measure; }
    compose('compositionend');
    editor.setSource(doc);
    await nextFrame();
    scrollDuringDrag(canvas, point, live, assert);
    for (const expand of [false, true]) {
      editor.setSource('abc');
      editor.jump({byteStart: 3, byteEnd: 3});
      compose('compositionstart');
      if (expand) {
        update(1, 2, 'xx');
        assert(mark[5] === 1 && mark[6] === 2, 'first reconversion range');
      }
      update(0, expand ? 4 : 3, '甲');
      assert(mark[5] === 0 && mark[6] === 3 && source.value === 'abc', 'reconversion expansion lost range');
      compose('compositionend', '甲');
      assert(source.value === '甲' && ec.text === '甲', 'reconversion committed at caret');
    }
    editor.setSource('abc');
    compose('compositionstart');
    update(0, 3, '甲');
    const ticket = live.composition_ticket();
    update(0, 1, '🌏', 1, 1);
    assert(ec.text === '甲' && live.composition_ticket() === ticket, 'invalid mark poisoned transaction');
    update(0, 1, '乙');
    assert(mark[1] === '乙' && mark[6] === 3, 'retry used rejected mark');
    compose('compositionend', '');
    assert(source.value === 'abc' && ec.text === 'abc', 'explicit empty end committed instead of canceling');
    editor.setSource('');
    compose('compositionstart');
    update(0, 0, 'a\r\nb');
    assert(live.composition_ticket() && ec.selectionStart === 4, 'CRLF mark rejected');
    const crlf = requestBounds(0, 4);
    assert(crlf.length === 4 && crlf[3].y === rect.top + live.character_bounds(2, 3)[1], 'CRLF glyph mapping');
    compose('compositionend', 'a\r\nb');
    assert(source.value === 'a\nb', 'preedit commit not normalized');
    editor.setSource('');
    compose('compositionstart');
    update(0, 0, 'x'.repeat(80));
    const formats = Array.from({length: 80}, (_, i) => new TextFormat({
      rangeStart: i, rangeEnd: i + 1, underlineStyle: 'solid', underlineThickness: 'thin',
    }));
    const formatEvent = new Event('textformatupdate');
    formatEvent.getTextFormats = () => [
      {rangeStart: 0, rangeEnd: 1, underlineStyle: 'unknown', underlineThickness: 'thin'},
      {rangeStart: 0, rangeEnd: 1, underlineStyle: 'solid', underlineThickness: 'unknown'},
      formats[0], ...formats,
    ];
    ec.dispatchEvent(formatEvent);
    assert(mark[4].length === 64 * 4 && mark[4].every((value, i) => value === (i % 4 < 2 ? (i >> 2) + i % 4 : 0)),
      'format runs were not deduplicated and capped');
    ec.dispatchEvent(new Event('compositionend'));
    assert(source.value === 'x'.repeat(80), 'missing end data lost the last mark');
    editor.setSource(doc);
    await nextFrame();
    point('pointerdown', 9);
    const selectionOnly = ec.selectionStart;
    point('pointermove', 49);
    update(selectionOnly, selectionOnly, '', 0, 0);
    assert(source.value === doc && live.selection_utf16().join() === '0,0', 'dragged text deleted by selection move');
    editor.setSource(doc);
    await nextFrame();
    point('pointerdown', 9);
    const press = ec.selectionStart;
    point('pointermove', 49);
    update(press, press, 'Ω');
    assert(!canvas.hasPointerCapture(12) && source.value === doc.slice(0, press) + 'Ω' + doc.slice(press + 2 * row.length),
      'drag input missed final selection');
    editor.setSource('abc');
    editor.jump({byteStart: 1, byteEnd: 2});
    compose('compositionstart');
    update(1, 2, '你n');
    update(2, 3, '好', 2, 3);
    const format = new TextFormat({rangeStart: 2, rangeEnd: 3, underlineStyle: 'dotted', underlineThickness: 'thick'});
    ec.dispatchEvent(new TextFormatUpdateEvent('textformatupdate', {textFormats: [format]}));
    assert(source.value === 'abc' && mark[1] === '你好' && mark[2] === 1 && mark[3] === 2 &&
      mark[4] instanceof Uint32Array && mark[4].join() === '1,2,1,1', 'relative marked clause or selection');
    ec.dispatchEvent(new CharacterBoundsUpdateEvent('characterboundsupdate', {rangeStart: 1, rangeEnd: 3}));
    const [one, two] = characters.rects;
    const raw = live.character_bounds(1, 3);
    assert(characters.start === 1 && one.width > 0 && two.x > one.x && one.x === rect.left + raw[0] &&
      one.y === rect.top + raw[1] && two.x === rect.left + raw[4], 'preedit character viewport bounds');
    editor.setEditorBackend('wgpu', {create_shared: () => ({present_editor() {}, free() {}})});
    await nextFrame();
    editor.setEditorBackend('cpu');
    await nextFrame();
    assert(document.querySelector('#editor-canvas') !== canvas && document.activeElement === host &&
      host.editContext === ec && live.composition_ticket() && source.value === 'abc', 'backend switch interrupted IME');
    compose('compositionend', '你好');
    assert(source.value === 'a你好c' && ec.text === source.value && ec.selectionEnd === 3, 'composition commit');
    for (const blur of [false, true]) {
      const old = host.editContext;
      compose('compositionstart');
      update(old.selectionStart, old.selectionEnd, '旧');
      if (blur) { host.blur(); host.focus({preventScroll: true}); }
      else editor.setSource('reset');
      const fresh = host.editContext;
      assert(old !== fresh && !live.composition_ticket(), 'interrupted context retained');
      const before = source.value;
      const at = fresh.selectionStart;
      compose('compositionstart');
      update(at, at, '新');
      update(0, 0, 'late', 4, 4, old);
      compose('compositionend', '旧', old);
      compose('compositionend', '新');
      assert(source.value === before.slice(0, at) + '新' + before.slice(at), 'retired EditContext consumed a new ticket');
    }
    host.blur();
    return `EditContext ${checks} checks covering ${reports.length} bounds reports, wheel, text, IME, backend and focus`;
  } finally {
    Object.assign(proto, {updateSelectionBounds, updateControlBounds, updateCharacterBounds});
    Object.assign(bridge, {selection_bounds, composition_update_formatted, character_bounds});
  }
}

if (typeof document === 'undefined') {
  const {readFileSync, existsSync} = await import('node:fs');
  const {getEventListeners} = await import('node:events');
  const {resolve} = await import('node:path');
  const {pathToFileURL} = await import('node:url');
  const {registerHooks} = await import('node:module');
  const local = resolve(process.env.CARGO_TARGET_DIR ?? 'target', 'editor-pkg');
  const pkg = pathToFileURL(resolve(process.argv[2] ?? (existsSync('site/pkg') ? 'site/pkg' : local)) + '/');
  // The Pages build generates this one constant. Load all production modules from disk.
  registerHooks({resolve(specifier, context, next) {
    if (specifier === './site-build.js') return {shortCircuit: true, url: 'data:text/javascript,export const hasWasm=true'};
    return next(specifier, context);
  }});
  // Read the shared proxy metrics from the production stylesheet so Node
  // also catches the mobile focus-zoom regression before a browser run.
  const css = readFileSync(new URL('../site/assets/player.css', import.meta.url), 'utf8');
  const proxyRule = /#editor-input,\s*\.editor-proxy-mirror\s*\{([^}]+)\}/.exec(css)?.[1] ?? '';
  const proxyFont = /font:\s*([^;]+)/.exec(proxyRule)?.[1];
  const [, fontSize, lineHeight] = /([\d.]+px)\/([\d.]+px)/.exec(proxyFont) ?? [];
  const tabSize = /tab-size:\s*([^;]+)/.exec(proxyRule)?.[1];
  const elements = new Map();
  class CanvasRenderingContext2D {
    putImageData() {}
    drawImage() {}
  }
  // Node EventTarget has no DOM tree. Dispatch window capture listeners before
  // the target even for non-bubbling synthetic pointer and wheel events.
  class TestWindow extends EventTarget {
    captures = new Map();
    addEventListener(type, handler, options) {
      super.addEventListener(type, handler, options);
      if (!options?.capture) return;
      if (!this.captures.has(type)) this.captures.set(type, new Set());
      const handlers = this.captures.get(type);
      handlers.add(handler);
      options.signal?.addEventListener('abort', () => handlers.delete(handler), {once: true});
    }
  }
  class Element extends EventTarget {
    dispatchEvent(event) {
      for (const fn of window.captures.get(event.type) ?? []) fn(event);
      return event.cancelBubble ? !event.defaultPrevented : super.dispatchEvent(event);
    }
    append(...children) {
      this.children = children.filter(child => child instanceof Element);
      this.firstChild = children[0];
      this.lastChild = children.at(-1);
      for (const child of children) {
        if (child.className) elements.set('.' + child.className, child);
      }
    }
    constructor(id) {
      super(); this.id = id; this.value = ''; this.style = {}; this.parentElement = this;
      this.setSelectionRange(0, 0);
    }
    setSelectionRange(a, b, direction) { this.selectionStart = a; this.selectionEnd = b; this.selectionDirection = direction; }
    setAttribute(name, value) { this[name] = value; }
    getAttribute(name) { return this[name]; }
    toggleAttribute() {}
    replaceChildren() {}
    getBoundingClientRect() { return new DOMRect(31, 67, 420, 260); }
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
      const {cancelable, bubbles, ...fields} = options;
      Object.assign(this, fields);
    }
    getModifierState() { return false; }
  }
  class Observer {
    constructor(callback) { this.callback = callback; }
    observe(target) { target.resize = () => this.callback([{target, contentRect: target.getBoundingClientRect()}]); }
  }
  Object.assign(globalThis, {
    DOMRect: class {
      constructor(x, y, width, height) { Object.assign(this, {x, y, width, height}); }
      get left() { return this.x; }
      get top() { return this.y; }
      get right() { return this.x + this.width; }
      get bottom() { return this.y + this.height; }
    },
    getComputedStyle: element => ({direction: element.dir || 'ltr', font: proxyFont,
      fontSize, lineHeight, tabSize, ...element.style}),
    window: new TestWindow(), location: new URL('https://example.org/'),
    CanvasRenderingContext2D, PointerEvent: DomEvent, WheelEvent: DomEvent,
    ImageData: class { constructor(data, width, height) { Object.assign(this, {data, width, height}); } }, ResizeObserver: Observer, MutationObserver: Observer,
    InputEvent: DomEvent, KeyboardEvent: DomEvent, CompositionEvent: DomEvent,
    requestAnimationFrame: callback => setImmediate(callback), cancelAnimationFrame: clearImmediate, matchMedia: () => new EventTarget(),
    document: Object.assign(new EventTarget(), {
      createDocumentFragment: () => ({append() {}}),
      createTextNode: data => ({data}),
      createElement: tag => Object.assign(new Element(tag), {offsetLeft: 53, offsetTop: 137}),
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
  const checkIdle = () => {
    for (const type of ['wheel', 'pointerup', 'pointercancel']) {
      if (getEventListeners(window, type).length) throw new Error(`idle window ${type} listener`);
    }
  };
  checkIdle();
  console.log(await replay(editor, wasm, font));
  checkIdle();
  elements.clear();
  globalThis.EditContext = window.EditContext = class EditContext extends EventTarget {
    #text;
    #start;
    #end;
    #bounds = [];
    #rangeStart = 0;
    constructor({text, selectionStart, selectionEnd}) {
      super();
      this.#text = text;
      this.updateSelection(selectionStart, selectionEnd);
    }
    get text() { return this.#text; }
    get selectionStart() { return this.#start; }
    get selectionEnd() { return this.#end; }
    get characterBoundsRangeStart() { return this.#rangeStart; }
    characterBounds() { return this.#bounds.slice(); }
    updateText(start, end, text) { this.#text = this.text.slice(0, start) + text + this.text.slice(end); }
    updateSelection(start, end) {
      this.#start = Math.min(start, this.text.length);
      this.#end = Math.min(end, this.text.length);
    }
    updateSelectionBounds(rect) { this.selection = rect; }
    updateControlBounds(rect) { this.control = rect; }
    updateCharacterBounds(start, rects) { this.#rangeStart = start; this.#bounds = rects.slice(); }
  };
  globalThis.TextFormat = class { constructor(fields) { Object.assign(this, fields); } };
  globalThis.TextFormatUpdateEvent = class extends DomEvent { getTextFormats() { return this.textFormats; } };
  globalThis.TextUpdateEvent = DomEvent;
  globalThis.CharacterBoundsUpdateEvent = DomEvent;
  const modern = await import('../site/demos/playground/editor.js?editcontext');
  checkIdle();
  console.log(await replayEditContext(modern, wasm, font));
  checkIdle();
}
