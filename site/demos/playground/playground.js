import {PlayerView, bindCommandPalette, bindPreferences, params, readAsset, routeMode, showError} from '../../assets/player.js';

import {displayLines, jump, report, selectSample} from './editor.js';
import {bindViewport, sidebar, playable, previewParams, storyFile, storyManifest} from '../../assets/stories.js';

const source = document.querySelector('#source');
const color = document.querySelector('#syntax-color');
const diagnostics = document.querySelector('#diagnostics');
const status = document.querySelector('#source-status');
let noticeTimer;
new MutationObserver(() => {
  if (!status.textContent) return;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => { status.textContent = ''; }, 3000);
}).observe(status, {childList: true});
const preset = document.querySelector('#preset');
const apply = document.querySelector('#apply');
const guardStatus = document.querySelector('#guard-status');
const guardButtons = [...document.querySelectorAll('[data-guard]')];
const storageKey = 'fret.playground.v1';
let officialSource = null;
const maxBytes = 256 * 1024;
const encoder = new TextEncoder();
const number = new Intl.NumberFormat('en', {maximumFractionDigits: 1});

function utf16Offsets(text) {
  const points = [0];
  let byte = 0;
  let offset = 0;
  for (const char of text) {
    const cp = char.codePointAt(0);
    byte += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    offset += char.length;
    points[byte] = offset;
  }
  return points;
}

function highlight(ranges, offsets) {
  if (!ranges.length) {
    color.textContent = source.value;
    displayLines();
    return;
  }
  const nodes = document.createDocumentFragment();
  let previous = 0;
  const text = source.value;
  for (const token of ranges) {
    const start = offsets[token.start];
    const end = offsets[token.end];
    if (start == null || end == null || start < previous || end <= start) continue;
    if (start > previous) nodes.append(text.slice(previous, start));
    const tokenSpan = document.createElement('span');
    tokenSpan.className = `tok-${token.class}`;
    tokenSpan.textContent = text.slice(start, end);
    nodes.append(tokenSpan);
    previous = end;
  }
  nodes.append(text.slice(previous));
  color.replaceChildren(nodes);
  displayLines();
}

function showDiagnostics(entries, offsets = []) {
  report(entries.length);
  if (!entries.length) {
    diagnostics.textContent = 'No diagnostics';
    return;
  }
  const lines = new Set();
  diagnostics.replaceChildren(...entries.map((entry) => {
    const canSelect = !entry.file && offsets[entry.start] != null;
    const start = offsets[entry.start];
    const line = canSelect ? source.value.slice(0, start).split('\n').length : null;
    if (line) lines.add(line);
    const row = document.createElement(canSelect ? 'button' : 'div');
    row.className = 'diagnostic';
    const file = entry.file || (offsets.length ? 'demo.fret' : 'Guard candidate');
    row.textContent = [file, line && 'Line ' + line, entry.code, entry.message].filter(Boolean).join(' · ');
    if (canSelect) {
      row.type = 'button';
      row.addEventListener('click', () => {
        jump(start, offsets[entry.end], line);
      });
    }
    return row;
  }));
  if (lines.size) displayLines(lines);
}

function showPatch(report) {
  document.querySelector('#last-patch').textContent = report
    ? `Last Patch: Preserved ${report.preserved} | Reset ${report.reset}`
    : 'Initial mount';
  document.querySelector('#survivors').hidden = !report?.nodes.length;
  const details = document.querySelector('#patch-resources');
  if (!report) {
    details.textContent = 'Make an edit to see retained nodes and active sessions.';
    return;
  }
  const outcome = (value) => value == null ? 'Inactive' : value ? 'Preserved' : 'Reset';
  details.textContent = [
    `Focus ${outcome(report.focus_preserved)}`,
    `Draft ${outcome(report.draft_preserved)}`,
    `IME ${outcome(report.ime_preserved)}`,
    `Scroll ${report.scroll_preserved}/${report.scroll_total}`,
    `${report.entering} entering, ${report.removed} removed`,
  ].join(' · ');
  document.querySelector('#survivor-list').replaceChildren(...report.nodes.map((node) => {
    const row = document.createElement('li');
    const name = document.createElement('code');
    name.textContent = node.name;
    const state = document.createElement('span');
    state.textContent = node.outcome;
    row.append(name, state);
    return row;
  }));
}

async function transform(stream, data) {
  const output = new Blob([data]).stream().pipeThrough(stream).getReader();
  const chunks = [];
  let size = 0;
  try {
    for (;;) {
      const {done, value} = await output.read();
      if (done) break;
      size += value.length;
      if (size > maxBytes + 1024) throw new Error('Shared source exceeds the editor size limit.');
      chunks.push(value);
    }
  } catch (error) {
    await output.cancel().catch(() => {});
    throw error;
  } finally {
    output.releaseLock();
  }
  return new Uint8Array(await new Blob(chunks).arrayBuffer());
}

async function sharedCode() {
  const encoded = new URLSearchParams(location.hash.slice(1)).get('code');
  if (encoded == null) return null;
  if (encoded.length > (maxBytes + 1024) * 1.34 || !/^[A-Za-z0-9_-]+$/.test(encoded)) {
    throw new Error('Invalid shared source.');
  }
  const bytes = Uint8Array.from(atob(encoded.replaceAll('-', '+').replaceAll('_', '/')), (ch) => ch.charCodeAt(0));
  const expanded = await transform(new DecompressionStream('deflate-raw'), bytes);
  if (expanded.length > maxBytes) throw new Error('Shared source exceeds the editor size limit.');
  return new TextDecoder('utf-8', {fatal: true}).decode(expanded);
}

function setSelection(url) {
  url.searchParams.delete('story');
  url.searchParams.delete('preset');
  if (preset.value.startsWith('story:')) url.searchParams.set('story', preset.value.slice(6));
  else url.searchParams.set('preset', preset.value);
}

async function share(preferences) {
  const bytes = encoder.encode(source.value);
  if (!bytes.length || bytes.length > maxBytes) throw new Error('Enter up to 256 KiB of source to share.');
  const compressed = await transform(new CompressionStream('deflate-raw'), bytes);
  let binary = '';
  for (let i = 0; i < compressed.length; i += 8192) binary += String.fromCharCode(...compressed.subarray(i, i + 8192));
  const url = new URL(location.href);
  setSelection(url);
  previewParams(url, preferences, document.querySelector('#viewport').value);
  url.hash = `code=${btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')}`;
  history.replaceState(null, '', url);
  try {
    await navigator.clipboard.writeText(url.href);
    status.textContent = 'Share link copied';
  } catch {
    status.textContent = 'Share link is in the address bar';
  }
}

function restore() {
  try { return JSON.parse(localStorage.getItem(storageKey)); } catch { return null; }
}

function save() {
  try {
    const payload = officialSource !== null && source.value === officialSource
      ? {preset: preset.value}
      : {preset: preset.value, code: source.value};
    localStorage.setItem(storageKey, JSON.stringify(payload));
  } catch { /* Storage is optional. */ }
}

function reorderMeters(text) {
  const meters = /(^[ \t]+\/\/ Meter order begins\.\n)([ \t]+Meter &[\s\S]+?\n)([ \t]+Meter &[\s\S]+?\n)(?=[ \t]+\/\/ Meter order ends\.$)/m;
  return text.replace(meters, (_block, beginning, first, second) => `${beginning}${second}${first}`);
}

function guardCandidate(text, kind) {
  const anchor = '        // Guard test anchor.';
  if (!text.includes(anchor)) throw new Error('The preset’s guard test anchor has been removed.');
  if (kind === 'gpu') {
    const indent = (depth) => '    '.repeat(depth + 2);
    const nested = Array.from({length: 16}, (_, depth) =>
      `${indent(depth)}frame(w: .fill, h: .fill, backdrop_blur: 18dp) {\n`).join('');
    const close = Array.from({length: 16}, (_, depth) => `${indent(15 - depth)}}\n`).join('');
    return text.replace(anchor, `${nested}${close}${anchor}`);
  }
  return text.replace(/(@fret\(1\)[^\S\n]*\n)/, '$1\nextern readonly private_gauge: Secret<Int> = "demo.private_gauge"\n')
    .replace(anchor, `        frame &private_probe(w: private_gauge * 1dp, h: 8dp, bg: #fa0)\n${anchor}`);
}

async function main() {
  if (!routeMode('playground')) return;
  const auto = document.querySelector('#auto-apply');
  const samples = [...preset.options].map(({text, value}) => ({category: 'Playground presets', title: text, id: value}));
  bindViewport(document.querySelector('#viewport'));
  const knownPreset = (key) => [...preset.options].some((option) => option.value === key);
  const {stories, messages} = await storyManifest().catch((error) => {
    showError(status, error);
    return {stories: [], messages: {}};
  });
  const gallery = new Map(stories.map((story) => ['story:' + story.id, story]));
  for (const [key, story] of gallery) {
    samples.push({...story, id: key});
    document.querySelector('#gallery-presets').append(new Option(story.title, key));
  }
  const loadPreset = (key) => gallery.has(key)
    ? storyFile(gallery.get(key).source)
    : readAsset(new URL('./presets/' + key + '.fret', import.meta.url));
  const saved = restore();
  const storyKey = 'story:' + params.get('story');
  const requested = gallery.has(storyKey) ? storyKey : params.get('preset');
  if (knownPreset(requested)) preset.value = requested;
  else if (knownPreset(saved?.preset)) preset.value = saved.preset;

  const official = await loadPreset(preset.value);
  officialSource = official;
  let incoming;
  try { incoming = await sharedCode(); } catch (error) { showError(status, error); }
  const resume = saved?.preset === preset.value && typeof saved.code === 'string' && saved.code !== official;
  const initial = incoming ?? (resume ? saved.code : official);
  source.value = initial;
  highlight([], []);
  save();

  let view;
  let debounce;
  let faulted = false;
  let faultCheck;
  let loadGeneration = 0;
  const syncGuards = () => {
    const game = preset.value === 'game-hud';
    for (const button of guardButtons) button.disabled = !view || !game;
  };
  // Try the complete module first. Only on a sample-budget rejection, retry
  // without the two original Gallery effects. Preserve editor byte offsets, and
  // compute syntax highlights from the unmodified editor source whenever the
  // compiled module was rewritten (e.g. Fluent t("...") expansion or effect strip).
  function loadPreview(text, highlights = true) {
    const module = playable(text, messages);
    let rewritten = module !== text;
    let result = view.loadSource(module, highlights && !rewritten);
    if (preset.value === 'story:primitives' &&
        result.diagnostics.some(({message}) => message.includes('OffscreenSamples'))) {
      const effects = [
        'drop_shadow: { x: 0dp, y: 6dp, blur: 6px, color: $ui.shadow },',
        'filter_blur: 10px,',
      ];
      const reduced = module.split('\n').map((line) =>
        effects.includes(line.trim()) ? ' '.repeat(line.length) : line).join('\n');
      if (reduced !== module) {
        rewritten = true;
        result = view.loadSource(reduced, false);
      }
    }
    if (highlights && rewritten) {
      result.highlights = view.player.highlight(text);
    }
    return result;
  }
  let staticBuild = false;
  function staticPreview() {
    const story = gallery.get(preset.value);
    const image = document.querySelector('#gallery-fallback');
    image.hidden = !story;
    if (story) {
      image.src = '../gallery/previews/' + story.id + '.png';
      image.alt = story.title;
    }
    const message = document.querySelector('#player-placeholder p');
    message.hidden = !!story;
    message.textContent = 'Live preview requires a WASM build. You can still edit and share the source.';
    document.querySelector('#backend-name').textContent = 'Static';
    document.querySelector('#player-status').textContent = 'Static preview';
    diagnostics.textContent = 'Live diagnostics require the WASM player.';
    report(0, 'Static build · Diagnostics unavailable');
  }
  const update = () => {
    clearTimeout(debounce);
    if (staticBuild) staticPreview();
    if (!view) return null;
    try {
      const result = loadPreview(source.value);
      const offsets = utf16Offsets(source.value);
      highlight(result.highlights, offsets);
      showDiagnostics(result.diagnostics, offsets);
      if (!result.diagnostics.length) showPatch(result.survivors);
      return result;
    } catch (error) {
      report(1);
      showError(diagnostics, error);
      return null;
    }
  };
  const preferences = bindPreferences((theme, rtl, scale, density) => {
    view?.player.preferences(theme, rtl);
    try {
      view?.player.set_text_scale?.(scale);
    } catch (error) {
      showError(status, error);
    }
    try {
      view?.player.set_density?.(density);
    } catch (error) {
      showError(status, error);
    }
  });
  auto.addEventListener('change', () => {
    clearTimeout(debounce);
    if (auto.checked) update();
  });
  source.addEventListener('input', () => {
    highlight([], []);
    save();
    clearTimeout(debounce);
    if (!view) return;
    diagnostics.textContent = 'Apply changes to refresh diagnostics.';
    report(0, 'Unapplied changes · Apply with Ctrl+S');
    if (auto.checked) debounce = setTimeout(update, 200);
  });
  document.addEventListener('keydown', (event) => {
    const shortcut = event.key.toLowerCase() === 's' || (event.target === source && event.key === 'Enter');
    if (shortcut && (event.metaKey || event.ctrlKey) && !event.isComposing) {
      event.preventDefault();
      update();
    }
  });
  apply.addEventListener('click', update);
  let activeKey = preset.value;
  const reloadOfficialPreset = async () => {
    clearTimeout(debounce);
    const generation = ++loadGeneration;
    source.readOnly = true;
    try {
      const text = await loadPreset(preset.value);
      if (generation !== loadGeneration) return;
      activeKey = preset.value;
      officialSource = text;
      selectSample(activeKey);
      source.value = text;
      source.scrollTop = source.scrollLeft = 0;
      const url = new URL(location.href);
      setSelection(url);
      url.hash = '';
      history.replaceState(null, '', url);
      faulted = false;
      faultCheck = null;
      view?.player.shield_max(100);
      guardStatus.textContent = 'Select a check to exercise the running HUD.';
      guardButtons.at(-1).textContent = '0 / 0 Telemetry Resilience';
      highlight([], []);
      save();
      syncGuards();
      update();
    } catch (error) {
      if (generation === loadGeneration) {
        preset.value = activeKey;
        showError(status, error);
      }
    } finally {
      if (generation === loadGeneration) source.readOnly = false;
    }
  };
  preset.addEventListener('change', reloadOfficialPreset);
  document.querySelector('#reset-preset').addEventListener('click', reloadOfficialPreset);
  document.querySelector('#share').addEventListener('click', () => share(preferences.state()).catch((error) => showError(status, error)));
  sidebar(samples, ({id}) => {
    if (id === preset.value) return;
    preset.value = id;
    return reloadOfficialPreset();
  }, status);
  bindCommandPalette(
    () => samples,
    ({id}) => {
      if (id === preset.value) return;
      preset.value = id;
      reloadOfficialPreset();
    },
  );
  selectSample(preset.value);

  for (const button of guardButtons) {
    button.addEventListener('pointerdown', (event) => event.preventDefault());
    button.addEventListener('click', () => {
      try {
        clearTimeout(debounce);
        const kind = button.dataset.guard;
        if (kind === 'reskin') {
          const revised = reorderMeters(source.value);
          if (revised === source.value) throw new Error('The two marked meter declarations are required for this check.');
          if (!view.surface.contains(document.activeElement)) view.surface.focus({preventScroll: true});
          if (!view.player.focus_callsign()) throw new Error('The callsign editor is missing from the running HUD.');
          view.syncEditor();
          source.value = revised;
          save();
          const result = update();
          if (result?.diagnostics.length === 0) {
            guardStatus.textContent = result.survivors?.focus_preserved
              ? 'Meter order swapped. Callsign focus survived the patch.'
              : 'Meter order swapped. The patch did not preserve callsign focus.';
          } else {
            guardStatus.textContent = 'The reskin was rejected. See Diagnostics.';
          }
        } else if (kind === 'fault') {
          faulted = !faulted;
          faultCheck = faulted ? {previous: view.player.zero_divisor_faults()} : null;
          view.player.shield_max(faulted ? 0 : 100);
          button.textContent = faulted ? 'Restore shield maximum' : '0 / 0 Telemetry Resilience';
          guardStatus.textContent = faulted ? 'Shield maximum set to zero. Sampling the next tick…' : 'Shield maximum restored to 100.';
        } else {
          const result = view.loadSource(guardCandidate(source.value, kind), false);
          showDiagnostics(result.diagnostics);
          if (!result.diagnostics.length) {
            showPatch(result.survivors);
            guardStatus.textContent = 'Unexpected acceptance. Apply the source to restore the HUD.';
            return;
          }
          const rejected = result.diagnostics.some(({code, message}) => kind === 'gpu'
            ? /BackdropBlurs|NestingDepth|OffscreenSamples|GPU effects require finite/.test(message)
            : code === 'E501' || /E501:|secret.*(layout|observable|geometry)/i.test(message));
          guardStatus.textContent = rejected
            ? kind === 'gpu'
              ? 'GPU admission rejected the blur stack. The running HUD stays mounted.'
              : 'The compiler rejected the private gauge as a width binding.'
            : 'The candidate was rejected for a different reason. See Diagnostics.';
        }
      } catch (error) { showError(guardStatus, error); }
    });
  }

  const tickCpu = document.querySelector('#tick-cpu');
  const alloc = document.querySelector('#alloc-bytes');
  const draw = document.querySelector('#draw-calls');
  const drawCommandsEl = document.querySelector('#draw-commands');
  const pso = document.querySelector('#pso-switches');
  const wakeState = document.querySelector('#wake-state');
  view = await PlayerView.load('playground', ({cpu, bytes, repainted, wakeParked, drawCommands, drawCalls, psoSwitches}) => {
    tickCpu.textContent = `${number.format(cpu)} µs`;
    if (!repainted) alloc.textContent = `${number.format(bytes)} B`;
    draw.textContent = drawCalls == null ? '—' : number.format(drawCalls);
    if (drawCommandsEl) drawCommandsEl.textContent = drawCommands == null ? '—' : number.format(drawCommands);
    pso.textContent = psoSwitches == null ? '—' : number.format(psoSwitches);
    if (wakeState) {
      wakeState.textContent = wakeParked ? 'Parked' : 'Active';
      wakeState.dataset.parked = String(Boolean(wakeParked));
    }
    if (faultCheck) {
      const faults = view.player.zero_divisor_faults() - faultCheck.previous;
      guardStatus.textContent = faults > 0
        ? `The runtime recorded ${faults} ZeroDivisor faults. The shield shows its fallback. The callsign and pulse controls remain live.`
        : 'Shield maximum is zero. No ZeroDivisor faults were reported this tick.';
      faultCheck = null;
    }
  });
  syncGuards();
  if (view) {
    apply.disabled = false;
    preferences();
    const result = update();
    if (result?.diagnostics.length) {
      // An unfinished draft still opens alongside a running preset.
      const generation = loadGeneration;
      const fallback = await loadPreset(preset.value);
      if (generation !== loadGeneration || !document.querySelector('#drawer-toggle').hasAttribute('data-error')) return;
      const running = loadPreview(fallback, false);
      if (!running.diagnostics.length) showPatch(null);
      else showError(document.querySelector('#player-status'), new Error(running.diagnostics[0].message));
    }
  } else {
    staticBuild = true;
    auto.checked = false;
    auto.disabled = true;
    staticPreview();
  }
}

main().catch((error) => {
  showError(document.querySelector('#player-status'), error);
  document.querySelector('#player-placeholder p').textContent = 'The Fret player could not load.';
});
