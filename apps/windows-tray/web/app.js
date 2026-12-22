import {ApiClient} from './api.js';
import {canCompare, nearbyRow, tailscaleRow} from './nearby.js';
import {IconCache} from './icons.js';
import {plainWords, measured, ownPlayback, actionable, problemText, engineFacts, incidentWords, mediaPath, overWatchTarget} from './diagnostics.js';
import {inspectorHTML} from './inspector.js';
import {glyph, brand, appGlyph, outputGlyph} from './glyphs.js';

const api = new ApiClient(), root = document.querySelector('#app');
const esc = value => String(value ?? '').replace(/[&<>"']/g, c => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[c]));
const params = () => new URLSearchParams(location.hash.slice(1));
const normalize = v => (['popover', 'settings', 'inspector'].includes(v) ? v : 'everything');

let view = normalize(params().get('view')), state = null, error = '', busy = false, generation = 0;
let selected = null, outputsOpen = false, search = '', lastRevision = null, visible = true;
let inputsOpen = false;
// Drafts are local to this view. A device/default change cannot start capture.
const inputDraft = {source: '', target: '', profile: 'live'};
let hover = null, hoverAnchor = null, hoverTimer = 0, noticeTimer = 0, polling = false, historyBusy = false;
let showVirtual = localStorage.getItem('showVirtualOutputs') === 'true';
// V15: the app starts its service on launch, so a missing connection reads "Starting…" while the
// tray's own service runs, and "Sound service stopped" with Restart once it has exited or failed.
// A service that runs but never answers counts as stopped after this long.
const STARTING_MS = 30000;
let service = {running: false, failure: null}, startingSince = Date.now(), shownFailure = '';
let openAtLogin = false;
async function loadLogin() {
  try { openAtLogin = !!(await api.loginItem()); } catch { openAtLogin = false; }
  if (view === 'settings') render();
}
// While a surface is showing, outputs keep the order they first appeared in (default first), so
// making one the default never moves the tile or column that was just clicked. Cleared on hide.
let outputOrder = null;
// While a slider is being dragged, and briefly after, polling doesn't redraw under the
// pointer. Only then: a slider that merely keeps focus must not freeze the inventory.
let editingUntil = 0;
const editing = () => Date.now() < editingUntil;
const watching = new Map(), histories = new Map();
const recent = JSON.parse(localStorage.getItem('recentMachines') || '[]');
document.documentElement.dataset.theme = 'dark';

// ---------------------------------------------------------------- model helpers

const machine = id => state?.machines.find(m => m.id === id);
const output = (id, mid) => state?.outputs.find(o => o.id === id && o.machine_id === mid)
  ?? state?.input_feeds?.find(o => o.id === id && o.machine_id === mid);
const isSelf = m => !!m && (m.is_self || m.id === state?.this_machine_id);
const machineName = id => { const m = machine(id); return !m ? 'Unknown computer' : isSelf(m) ? (m.platform === 'macos' ? 'This Mac' : 'This PC') : m.name; };
// "this PC" inside a sentence.
const selfWords = () => machineName(state?.this_machine_id).replace(/^This/, 'this');
const appFor = r => state.apps.find(a => a.id === r.app_id && a.machine_id === r.source_machine_id)
  ?? state.inputs?.find(a => a.id === r.app_id && a.machine_id === r.source_machine_id);
const routesFor = a => state.routes.filter(r => r.source_machine_id === a.machine_id && r.app_id === a.id);
const playing = a => a.is_playing || routesFor(a).length > 0;
const apps = () => state.apps.filter(a => !ownPlayback(a));
const index = a => state.apps.indexOf(a);
const key = a => JSON.stringify([a.machine_id, a.id]);
const clamp = v => Math.max(0, Math.min(1, Number(v) || 0));
const hasPlaces = () => typeof state?.settings?.allow_multiple_places === 'boolean';
const multiple = () => state?.settings?.allow_multiple_places === true;
const linked = m => isSelf(m) || (!!m?.connected && m.enabled !== false);

function msText(v) {
  if (!Number.isFinite(v)) return '—';
  if (v < 1) return '<1 ms';
  return `${v < 10 ? Number(v.toFixed(1)) : Math.round(v)} ms`;
}
// Peak meters read in decibels: -60 dB is empty, full scale is full.
const meterLevel = v => (v > 0.001 ? `${(Math.max(0, Math.min(1, 1 + (20 * Math.log10(v)) / 60)) * 100).toFixed(1)}%` : '0%');
const gainText = v => (v > 0.001 ? `${Math.round(20 * Math.log10(v))} dB`.replace('-', '\u2212') : '\u2212\u221e dB');

// Colour only ever means a machine. This PC is always purple; another machine is given a colour
// only once its platform is known (V18): the first Mac blue, the first other PC purple if free,
// then the next free one. A machine keeps its colour after that, so nothing changes colour when
// another machine joins. A stored colour other than purple for this PC is repaired.
const COLORS = {
  blue: ['#4b8ff0', '#ffffff'], purple: ['#9b6cf0', '#ffffff'], orange: ['#ec9a4a', '#2b1705'],
  pink: ['#e36fa5', '#ffffff'], teal: ['#3fb6c5', '#04252a'], sand: ['#d3b265', '#271e08'],
};
const UNKNOWN = ['#8a8a8a', '#ffffff'], SELF = 'purple';
const ORDER = ['orange', 'pink', 'teal', 'sand', 'blue', 'purple'];
const platformOf = m => ({macos: 'macos', darwin: 'macos', windows: 'windows', linux: 'linux'})[String(m?.platform ?? '').toLowerCase()];
const colorMap = new Map(Object.entries(JSON.parse(localStorage.getItem('machineColors') || '{}')).filter(([, c]) => COLORS[c]));
let colorKey = '';
function colorOf(id) {
  const signature = state.machines.map(m => `${m.id}:${m.platform}:${isSelf(m)}`).join('|');
  if (signature !== colorKey) {
    colorKey = signature;
    let changed = false;
    const me = state.machines.find(isSelf);
    if (me && colorMap.get(me.id) !== SELF) {
      for (const [mid, c] of [...colorMap]) if (c === SELF && mid !== me.id) colorMap.delete(mid);
      colorMap.set(me.id, SELF); changed = true;
    }
    const live = new Set(state.machines.map(m => m.id));
    const taken = () => new Set([...colorMap].filter(([mid]) => live.has(mid)).map(([, c]) => c));
    for (const m of state.machines) {
      if (isSelf(m) || colorMap.has(m.id) || !platformOf(m)) continue;
      const want = {windows: 'purple', macos: 'blue'}[platformOf(m)], used = taken();
      colorMap.set(m.id, want && !used.has(want) ? want : ORDER.find(c => !used.has(c)) ?? ORDER[colorMap.size % ORDER.length]);
      changed = true;
    }
    if (changed) localStorage.setItem('machineColors', JSON.stringify(Object.fromEntries([...colorMap].slice(-32))));
  }
  if (isSelf(machine(id))) return COLORS[SELF];
  return COLORS[colorMap.get(id)] ?? UNKNOWN;
}
const mvars = id => { const [c, ink] = colorOf(id); return `--m:${c};--m-ink:${ink}`; };

// Self first. The flyout then prefers the most recently used machines (V2).
function windowMachines() { return [...state.machines].sort((a, b) => Number(isSelf(b)) - Number(isSelf(a))); }
function flyoutMachines() {
  const rank = m => { const i = recent.indexOf(m.id); return i < 0 ? 1000 + state.machines.indexOf(m) - (linked(m) ? 500 : 0) : i; };
  return [...state.machines].sort((a, b) => Number(isSelf(b)) - Number(isSelf(a)) || rank(a) - rank(b)).slice(0, 4);
}
function visibleOutputs(machines) {
  const used = o => state.routes.some(r => r.destination_machine_id === o.machine_id && (r.output_id === o.id || (!r.output_id && o.is_default)));
  const okey = o => JSON.stringify([o.machine_id, o.id]);
  if (!outputOrder) outputOrder = new Map([...state.outputs].sort((a, b) => Number(!!b.is_default) - Number(!!a.is_default)).map((o, i) => [okey(o), i]));
  const rank = o => outputOrder.get(okey(o)) ?? 1000 + Number(!o.is_default);
  return machines.flatMap(m => state.outputs
    .filter(o => o.machine_id === m.id && (showVirtual || !o.is_virtual || used(o)))
    .sort((a, b) => rank(a) - rank(b)));
}
const forgetOutputOrder = () => { outputOrder = null; };
// V13: this machine's outputs are buttons that make them its default output; the current one has a check.
const mine = o => o.machine_id === state.this_machine_id;
function outputButton(o, cls, inner) {
  const i = state.outputs.indexOf(o), here = machineName(o.machine_id);
  if (!mine(o)) return null;
  const words = o.is_default ? `${here}'s sound plays through ${o.name}` : `Play ${here}'s sound through ${o.name}`;
  return `<button class="${cls} mine${o.is_default ? ' current' : ''}" style="${mvars(o.machine_id)}" data-default-output="${i}" aria-pressed="${!!o.is_default}" aria-label="${esc(words)}" title="${esc(words)}">${inner}</button>`;
}
const check = () => `<span class="check">${glyph('check')}</span>`;

function linkText(m) {
  if (!m) return '';
  if (!isSelf(m)) {
    if (m.enabled === false) return 'Sharing paused';
    if (!m.connected) return m.online ? 'Connecting…' : 'Asleep or offline';
  }
  if (m.media_available === false) return 'Audio unavailable · retrying';
  const n = m.network;
  const medium = n?.kind === 'ethernet' ? 'Ethernet' : n?.kind === 'wifi' ? `Wi-Fi${n.band_ghz ? ` ${n.band_ghz} GHz` : ''}` : '';
  const ping = !isSelf(m) && Number.isFinite(m.rtt_ms) ? `${msText(m.rtt_ms)} ping` : '';
  return [medium, ping].filter(Boolean).join(' · ');
}

function home(a) {
  if (typeof a.plays_home === 'boolean') return a.plays_home;
  const rs = routesFor(a);
  return !rs.length || rs.some(r => ['fallback', 'paused', 'unavailable'].includes(r.state));
}
const isHomeOutput = (a, oid) => oid === undefined || !!output(oid, a.machine_id)?.is_default;
function routeAt(a, mid, oid) {
  return routesFor(a).find(r => r.destination_machine_id === mid
    && (oid === undefined || r.output_id === oid || ((!r.output_id || r.follow_default_output) && output(oid, mid)?.is_default)));
}

// Tags appear only where two machines run an app with the same name.
function tagFor(a) {
  const same = apps().filter(o => o.name === a.name);
  if (new Set(same.map(o => o.machine_id)).size < 2) return '';
  const short = m => (m?.platform === 'windows' ? 'PC' : m?.platform === 'macos' ? 'Mac' : m?.name);
  const labels = same.map(o => short(machine(o.machine_id)));
  const mine = short(machine(a.machine_id));
  return labels.filter(l => l === mine).length > 1 ? machine(a.machine_id)?.name ?? mine : mine;
}

// ---------------------------------------------------------------- small parts

// An icon slot always holds the category glyph. The real icon is laid over it and shown
// only once it has loaded, so a slow or failed icon never leaves the slot empty.
const iconLoaded = img => { if (img.complete && img.naturalWidth > 0) img.classList.add('ready'); };
const icons = new IconCache(api, (id, url) => {
  for (const el of root.querySelectorAll('[data-icon-id]')) {
    if (el.dataset.iconId !== id) continue;
    el.querySelector('img')?.remove();
    el.insertAdjacentHTML('beforeend', `<img alt="" src="${url}">`);
    iconLoaded(el.lastElementChild);
  }
});
root.addEventListener('load', e => { if (e.target.matches?.('.app-icon img')) e.target.classList.add('ready'); }, true);
root.addEventListener('error', e => { if (e.target.matches?.('.app-icon img')) e.target.remove(); }, true);
function appIcon(a, cls = '') {
  const url = icons.get(a.icon_id);
  return `<span class="app-icon ${cls}" data-icon-id="${esc(a.icon_id ?? '')}" aria-hidden="true"><span class="glyph-tile">${glyph(appGlyph(a.category))}</span>${url ? `<img alt="" src="${url}">` : ''}</span>`;
}
const stereo = (kind, i, l, r, cls = '') => `<span class="meter ${cls}" data-meter="${kind}:${i}" aria-hidden="true"><i style="--l:${meterLevel(l)}"></i><i style="--l:${meterLevel(r)}"></i></span>`;
const mono = (i, l, r) => `<span class="meter mono" data-meter="output:${i}" aria-hidden="true"><i style="--l:${meterLevel(Math.max(l || 0, r || 0))}"></i></span>`;
const tag = a => { const t = tagFor(a); return t ? `<span class="tag" style="${mvars(a.machine_id)}">${esc(t)}</span>` : ''; };
const lock = a => (a.private ? `<span class="lock" title="Private: plays only on its own computer">${glyph('lock')}</span>` : '');
// A process without an app bundle (V18): a quiet mark, never part of its name.
const temp = a => (a.temporary ? `<span class="lock temp" title="A process without an app bundle. Where it plays isn’t remembered after it quits." aria-label="Not remembered after it quits">${glyph('clock')}</span>` : '');
// Where the app played before it was moved (V16): the output its route recorded, else its computer's default.
function originalOutput(a) {
  const r = routesFor(a).find(x => x.home_output_id && !x.home_follows_default);
  return (r && output(r.home_output_id, a.machine_id)) || state.outputs.find(o => o.machine_id === a.machine_id && o.is_default);
}
const backWords = a => `Back to ${originalOutput(a)?.name ?? 'original output'}`;

function volume(a) {
  const v = clamp(a.volume);
  return `<button class="mute" data-mute="${index(a)}" aria-pressed="${!!a.muted}" aria-label="${a.muted ? 'Unmute' : 'Mute'} ${esc(a.name)}" title="${a.muted ? 'Unmute' : 'Mute'}">${glyph(a.muted ? 'mute' : 'volume')}</button>`
    + `<input class="slider" type="range" min="0" max="1" step="0.01" value="${v}" style="--v:${(v * 100).toFixed(1)}%" data-volume="${index(a)}" aria-label="Volume for ${esc(a.name)}">`;
}

function delayDetail(route) {
  if (route?.state !== 'active') return 'Waiting for playback';
  return [mediaPath(route.stats), 'Estimated delay: ' + measured(route.stats?.delay_ms),
    overWatchTarget(route) ? 'Above Watch target' : ''].filter(Boolean).join(' · ');
}
// One place: off is an outline, at home a soft tint, away a bright pill with the delay.
function place(a, mid, oid, kind) {
  const m = machine(mid), r = routeAt(a, mid, oid), native = mid === a.machine_id && isHomeOutput(a, oid);
  const atHome = native && home(a);
  const src = machine(a.machine_id);
  const unavailable = !linked(src) || (mid !== a.machine_id && (!m || !linked(m) || m.media_available === false || src?.media_available === false || a.private || state.settings.enabled === false));
  const mode = atHome ? 'home' : r ? (r.state === 'active' ? 'away' : 'waiting') : 'off';
  const where = oid === undefined ? machineName(mid) : `${output(oid, mid)?.name ?? 'Default output'} on ${machineName(mid)}`;
  const delay = r?.state === 'active' ? msText(r.stats?.delay_ms) : '';
  const words = mode === 'home' ? `${a.name} plays on its original output, ${where}`
    : mode === 'away' ? `${a.name} plays on ${where} · ${delayDetail(r)}`
    : mode === 'waiting' ? `${a.name} is waiting for ${where}; meanwhile it plays on its original output`
    : unavailable ? (a.private && mid !== a.machine_id ? `${a.name} is private and stays on its own computer` : `${where} isn't available`)
    : `${multiple() ? 'Also play' : 'Play'} ${a.name} on ${where}`;
  const text = mode === 'away' ? (delay === '—' ? '' : esc(delay)) : mode === 'waiting' ? (r.state === 'paused' ? 'Paused' : 'Waiting') : '';
  const target = oid === undefined ? `m:${state.machines.indexOf(m)}` : `o:${state.outputs.findIndex(o => o.id === oid && o.machine_id === mid)}`;
  const monitor = kind === 'grid' && r?.state === 'active' ? ` data-monitor-route="${esc(r.id)}"` : '';
  const prefix = mode === 'away' ? ` data-delay-prefix="${esc(a.name)} plays on ${esc(where)}"` : '';
  return `<button class="place ${kind} ${mode}${overWatchTarget(r) ? ' over-target' : ''}" style="${mvars(mid)}" data-place="${index(a)}:${target}"${monitor}${prefix} aria-pressed="${mode !== 'off'}" aria-label="${esc(words)}"${monitor ? '' : ` title="${esc(words)}"`}${unavailable && mode === 'off' ? ' disabled' : ''}>${kind === 'grid' && mode === 'off' ? '<i class="ring"></i>' : ''}<span data-delay-of="${mode === 'away' ? esc(r.id) : ''}">${text}</span></button>`;
}

function problems() {
  const seen = new Set();
  const list = [...(state.problems ?? []), ...state.routes.flatMap(r => (r.problems ?? []).map(p => ({...p, route_id: p.route_id ?? r.id})))];
  const lines = list.flatMap(p => {
    const r = state.routes.find(x => x.id === p.route_id);
    const a = r ? appFor(r) : p.app_id ? state.apps.find(x => x.id === p.app_id && (!p.machine_id || x.machine_id === p.machine_id)) : null;
    if (!actionable(p, r) || (a && (!playing(a) || ownPlayback(a)))) return [];
    let text = problemText(p, r);
    if (a && !text.includes(a.name)) text = `${a.name}: ${text}`;
    if (seen.has(text)) return [];
    seen.add(text);
    return [`<p>${esc(text)}</p>`];
  });
  return lines.length ? `<div class="infobar" role="status">${glyph('warning')}<div>${lines.join('')}</div></div>` : '';
}

function serviceDown() {
  if (service.failure) return {starting: false, words: service.failure};
  if (service.running && Date.now() - startingSince < STARTING_MS) return {starting: true};
  return {starting: false, words: service.running ? "The sound service isn't answering." : ''};
}
async function readService() {
  try { service = (await api.serviceStatus()) ?? {running: false, failure: null}; } catch { service = {running: false, failure: null}; }
}

function status() {
  if (!state) return serviceDown().starting ? ['quiet', 'Starting…'] : ['off', 'Sound service stopped'];
  if (state.settings.enabled === false) return ['paused', 'Sharing paused'];
  if (state.machines.some(m => (isSelf(m) || m.connected) && m.media_available === false)) return ['paused', 'Audio unavailable · retrying'];
  const others = state.machines.filter(m => !isSelf(m)), up = others.filter(m => m.connected).length;
  if (!others.length) return ['quiet', 'No other computers yet'];
  if (!up) return ['quiet', 'Waiting for other computers'];
  return ['ok', up === others.length ? `Connected · ${up + 1} computers` : `Connected · ${up + 1} of ${others.length + 1} computers`];
}

// Inputs are not apps: no automatic monitoring, "bring everything", or
// following a default output. Use the full machine/device identity, not a
// list index which could change while a menu is open.
const inputSessions = () => state.routes.filter(r => r.app_id.startsWith('input:')
  && [r.source_machine_id, r.destination_machine_id].includes(state.this_machine_id));
const inputChoices = () => (state.inputs ?? []).filter(i => mine(i) && !inputSessions().some(r => r.source_machine_id === i.machine_id && r.app_id === i.id));
const inputTargets = () => [...(state.input_feeds ?? []), ...visibleOutputs(windowMachines())].filter(o => {
  if (o.id.startsWith('input-feed:') && inputSessions().some(r => r.output_id === o.id)) return false;
  const m = machine(o.machine_id);
  return !mine(o) && m?.online && linked(m) && !m.console_locked && m.media_available !== false && state.input_receivers?.includes(m.id);
});
function inputStrip() {
  if (!state.input_receivers?.includes(state.this_machine_id)) return '';
  const sessions = inputSessions(), devices = inputChoices(), targets = inputTargets();
  const rows = sessions.map(r => {
    const local = r.source_machine_id === state.this_machine_id;
    const peer = local ? r.destination_machine_id : r.source_machine_id, device = appFor(r);
    const name = device?.name ?? 'Audio input', out = output(r.output_id, r.destination_machine_id);
    const level = local && device ? stereo('input', state.inputs.indexOf(device), device.level_left ?? 0, device.level_right ?? 0) : '';
    const delay = r.state === 'active' ? msText(r.stats?.delay_ms) : '—';
    return `<div class="input-live" style="${mvars(peer)}"><i class="dot"></i><span class="names"><strong>${esc(name)}</strong><small>${local ? 'To' : 'From'} ${esc(machineName(peer))} · ${esc(out?.name ?? 'Output unavailable')} · ${esc(r.profile)}</small></span>`
      + `<span class="input-delay${overWatchTarget(r) ? ' over-target' : ''}" data-delay-of="${esc(r.id)}" title="${esc(delayDetail(r))}">${esc(delay)}</span>${level}`
      + `<button class="btn" data-input-stop="${esc(r.id)}" aria-label="Stop sharing ${esc(name)}">Stop</button></div>`;
  }).join('');
  let choices = '';
  if (inputsOpen) {
    const option = (value, name, current) => `<option value="${esc(value)}" ${value === current ? 'selected' : ''}>${esc(name)}</option>`;
    const valid = devices.some(i => i.id === inputDraft.source) && targets.some(o => key(o) === inputDraft.target);
    const unavailable = !state.settings.enabled ? 'Turn on sharing to send an input.'
      : !devices.length ? (sessions.some(r => r.source_machine_id === state.this_machine_id) ? 'All connected inputs are in use.' : 'Connect a microphone or audio input to this PC.')
      : !targets.length ? 'Connect another computer with input sharing and an available output.' : '';
    choices = unavailable ? `<small>${esc(unavailable)}</small>` : `<div class="input-choices">`
      + `<select aria-label="Audio input" data-input-choice="source"><option value="">Choose input</option>${devices.map(i => option(i.id, `${i.name} · ${i.channels} ch`, inputDraft.source)).join('')}</select>`
      + `<span aria-hidden="true">→</span><select aria-label="Remote output" data-input-choice="target"><option value="">Choose output</option>${targets.map(o => option(key(o), `${machineName(o.machine_id)} · ${o.name}`, inputDraft.target)).join('')}</select></div>`
      + `<div class="input-actions"><select aria-label="Delay profile" data-input-choice="profile">${['live','watch','listen'].map(p => option(p, p[0].toUpperCase() + p.slice(1), inputDraft.profile)).join('')}</select>`
      + `<small>Use headphones nearby to avoid feedback.</small><button class="btn" data-input-send ${valid ? '' : 'disabled'}>Send</button></div>`;
  }
  return `<section class="inputs"><button class="fold" data-inputs aria-expanded="${inputsOpen}">${glyph('mic')}Inputs <small>${sessions.length ? sessions.length + ' active' : 'Off'}</small>${glyph('chevron')}</button>${rows}${choices}</section>`;
}

// ---------------------------------------------------------------- the flyout

const firstComputer = () => state && !state.nearby?.paired && !state.machines.some(m => !isSelf(m));
function mainAction() {
  if (firstComputer()) return '<button class="btn primary" data-view="settings">Add a computer</button>';
  return `<button class="btn" data-bring ${state ? '' : 'disabled'} title="Play every app from your other computers on ${state ? selfWords() : 'this PC'}">Play everything on ${state ? selfWords() : 'this PC'}</button>`;
}

function flyHead() {
  const [kind, words] = status();
  return `<header class="fly-head"><span class="mark">${brand()}</span><div class="title"><h1>Any App, Any Speaker</h1><p class="status ${kind}"><i></i>${esc(words)}</p></div>`
    + `${mainAction()}</header>`;
}

function flyout() {
  const machines = flyoutMachines(), active = apps().filter(playing), idle = apps().filter(a => !playing(a));
  const os = visibleOutputs(windowMachines());
  const more = state.machines.length - machines.length;
  const rows = active.map(a => `<div class="fly-row">`
    + `<div class="who" style="${mvars(a.machine_id)}"><span class="rail"></span>${appIcon(a)}<span class="names"><strong>${esc(a.name)}${temp(a)}${lock(a)}</strong>${tag(a) || `<small>${esc(machineName(a.machine_id))}</small>`}</span></div>`
    + `<div class="vol">${volume(a)}</div>`
    + machines.map(m => `<div class="cell">${place(a, m.id, undefined, 'fly')}</div>`).join('')
    + `</div>`).join('');
  const tiles = os.map(o => {
    // The check ends the machine line, where a long output name never runs into it.
    const inner = `${glyph(outputGlyph(o.name))}<div><strong>${esc(o.name)}</strong><small><i class="dot"></i><span class="where">${esc(machineName(o.machine_id))}</span>${mine(o) && o.is_default ? check() : ''}</small></div>${mono(state.outputs.indexOf(o), o.level_left, o.level_right)}`;
    return outputButton(o, 'tile', inner) ?? `<article class="tile" style="${mvars(o.machine_id)}" title="${esc(o.name)}">${inner}</article>`;
  }).join('');
  const folded = os.length > 4;
  return `<main class="flyout">${flyHead()}<div class="fly-body">${problems()}`
    + `<section class="fly-grid${machines.length > 3 ? ' tight' : ''}" style="--cols:${machines.length}">`
    + `<div class="fly-cols"><span class="mode">${multiple() ? `${glyph('places')}More than one output per app is on` : ''}</span>${machines.map(m => `<span class="col${linked(m) ? '' : ' away'}" style="${mvars(m.id)}" title="${esc([machineName(m.id), linkText(m)].filter(Boolean).join(' · '))}"><i class="dot"></i><span>${esc(machineName(m.id))}</span></span>`).join('')}</div>`
    + `<div class="fly-rows">${rows || '<p class="empty">Nothing is playing. Apps show up in this list when they play on any of your computers.</p>'}</div>`
    + (active.length > 6 ? `<button class="more" data-more-rows>${active.length - 6} more playing</button>` : '') + `</section>`
    + (more > 0 ? `<button class="more" data-view="everything">${more} more ${more === 1 ? 'computer' : 'computers'} in Show everything</button>` : '')
    + (idle.length ? `<div class="idle"><span class="label">Not playing · ${idle.length}</span><span class="idle-icons">${idle.map(a => `<span title="${esc(a.name)}">${appIcon(a)}</span>`).join('')}</span></div>` : '')
    + inputStrip()
    + `<section class="outputs">${folded
      ? `<button class="fold" data-outputs aria-expanded="${outputsOpen}"><span>Outputs · ${os.length}</span>${glyph('chevron')}</button>`
      : `<h2>Outputs</h2>`}${!folded || outputsOpen ? `<div class="tiles" style="--n:${Math.min(4, Math.max(1, os.length))}">${tiles || '<p class="empty">No outputs reported.</p>'}</div>` : ''}</section>`
    + `</div><footer class="fly-foot"><button class="subtle" data-view="everything">${glyph('open')}Show everything</button><button class="subtle icon" data-view="settings" aria-label="Settings" title="Settings">${glyph('gear')}</button></footer></main>`;
}

// Quiet while the service comes up; one plain Restart once it has stopped (V15).
function down() {
  const now = serviceDown();
  if (now.starting || busy) return `<section class="down starting" role="status">${brand('big')}<h2>Starting…</h2><p>Your apps and speakers appear in a moment.</p></section>`;
  return `<section class="down" role="status">${brand('big')}<h2>Sound service stopped</h2>${now.words ? `<p>${esc(now.words)}</p>` : ''}`
    + `<div class="actions"><button class="btn" data-restart>Restart</button></div></section>`;
}
function flyDown() {
  return `<main class="flyout">${flyHead()}<div class="fly-body">${down()}</div></main>`;
}

// ---------------------------------------------------------------- Show everything

function machineHead(m, source = false) {
  const monitor = isSelf(m) || source ? '' : ` data-monitor-machine="${esc(m.id)}"`;
  return `<div class="mach-head${linked(m) ? '' : ' away'}" style="${mvars(m.id)}"${monitor}><i class="bar"></i><strong>${esc(machineName(m.id))}</strong><span class="link" data-link-of="${esc(m.id)}">${esc(linkText(m))}</span></div>`;
}

function sourceCell(a) {
  return `<div class="src" style="${mvars(a.machine_id)}"><span class="rail"></span>${appIcon(a, 'sm')}<span class="names"><strong title="${esc(a.name)}">${esc(a.name)}</strong>${temp(a)}${tag(a)}${lock(a)}</span>`
    + `${stereo('app', index(a), a.level_left, a.level_right)}${volume(a)}<output class="db" data-db="${index(a)}">${gainText(clamp(a.volume))}</output></div>`;
}

function everything() {
  const machines = windowMachines(), outs = visibleOutputs(machines), q = search.trim().toLowerCase();
  const list = apps().filter(a => !q || a.name.toLowerCase().includes(q));
  if (!selected || !apps().some(a => key(a) === selected)) selected = key(list.find(playing) ?? list[0] ?? {id: '', machine_id: ''});
  const groups = machines.map(m => ({m, outs: outs.filter(o => o.machine_id === m.id)})).filter(g => g.outs.length);
  const starts = new Set(groups.map(g => g.outs[0]));
  const gs = o => (starts.has(o) ? ' class="gs"' : '');
  const blanks = outs.map(o => `<td${gs(o)}></td>`).join('');
  const body = machines.map(m => {
    const mine = list.filter(a => a.machine_id === m.id), on = mine.filter(playing), off = mine.filter(a => !playing(a));
    if (!mine.length) return '';
    return `<tr class="src-group"><th>${machineHead(m, true)}</th>${blanks}</tr>`
      + on.map(a => `<tr class="app${key(a) === selected ? ' selected' : ''}" data-select="${index(a)}"><th>${sourceCell(a)}</th>${outs.map(o => `<td${gs(o)}>${place(a, o.machine_id, o.id, 'grid')}</td>`).join('')}</tr>`).join('')
      + (off.length ? `<tr class="idle-row"><th><div class="idle"><span class="label">Not playing · ${off.length}</span><span class="idle-icons">${off.map(a => `<span title="${esc(a.name)}">${appIcon(a, 'sm')}</span>`).join('')}</span></div></th>${blanks}</tr>` : '');
  }).join('');
  const grid = `<table class="grid" style="--outs:${outs.length}"><colgroup><col class="src-col">${outs.map(() => '<col>').join('')}</colgroup>`
    + `<thead><tr class="mach-row"><th class="corner" rowspan="2"><h2>Sources</h2></th>${groups.map(g => `<th class="gs" colspan="${g.outs.length}">${machineHead(g.m)}</th>`).join('')}</tr>`
    + `<tr class="out-row">${outs.map(o => {
      const inner = `<span class="icon">${mine(o) && o.is_default ? check() : ''}${glyph(outputGlyph(o.name))}</span><span class="name">${esc(o.name)}</span>${stereo('output', state.outputs.indexOf(o), o.level_left, o.level_right)}`;
      return `<th${gs(o)}>${outputButton(o, 'out-head', inner) ?? `<div class="out-head" title="${esc(o.name)}${o.is_default ? ' · default output' : ''}">${inner}</div>`}</th>`;
    }).join('')}</tr></thead>`
    + `<tbody>${body}</tbody></table>`;
  return `<section class="grid-card"><div class="grid-scroll">${grid}${list.length ? '' : `<p class="empty">${q ? 'No apps match your search.' : 'No apps are available yet.'}</p>`}</div></section>${inputStrip()}<div id="watching"></div>${strip()}`;
}

function quality(stats = {}) {
  const words = [];
  if (stats.path) words.push(mediaPath(stats));
  if (stats.bit_exact === true) words.push('Lossless');
  else if (stats.bit_exact === false) words.push(stats.resampling ? 'Resampled' : 'Converted');
  if (Number.isFinite(stats.dropouts)) words.push(`${stats.dropouts} ${stats.dropouts === 1 ? 'gap' : 'gaps'}`);
  return words.join(' · ');
}

function strip() {
  const a = apps().find(x => key(x) === selected);
  if (!a) return '';
  const rs = routesFor(a), atHome = home(a), count = rs.length + Number(atHome);
  const blocks = [
    ...(atHome ? [`<div class="spot" style="${mvars(a.machine_id)}"><strong><i class="dot"></i>${esc(machineName(a.machine_id))}</strong><small>Original output</small></div>`] : []),
    ...rs.map(r => {
      const live = r.state === 'active';
      return `<div class="spot ${live ? '' : 'waiting'}" style="${mvars(r.destination_machine_id)}"${live ? ` data-monitor-route="${esc(r.id)}"` : ''}><strong><i class="dot"></i>${esc(machineName(r.destination_machine_id))}${live ? ` · <span data-delay-of="${esc(r.id)}">${esc(msText(r.stats?.delay_ms))}</span>` : ''}</strong><small>${esc(live ? quality(r.stats) || 'Playing' : 'Waiting · on its original output meanwhile')}</small></div>`;
    }),
  ];
  const profiles = (state.profiles ?? []).filter(p => p && typeof p.id === 'string' && Number.isFinite(p.ceiling_ms));
  const delay = profiles.length ? `<div class="delay" title="Delay target, not a limit. A shorter delay responds faster. A longer one helps prevent gaps."><span class="label">Delay</span><div class="segmented" role="radiogroup" aria-label="Delay for ${esc(a.name)}">${profiles.map(p => `<button role="radio" aria-checked="${p.id === a.profile}" data-profile="${esc(p.id)}" data-app="${index(a)}">${esc(p.ceiling_ms)} ms</button>`).join('')}</div></div>` : '';
  return `<footer class="strip">${appIcon(a)}<div class="who"><strong>${esc(a.name)}${tag(a)}</strong><small>${count === 1 ? 'Plays on 1 output' : `Plays on ${count} outputs`}</small></div>`
    + `<div class="spots">${blocks.join('')}</div>${delay}<span class="sep"></span><button class="btn" data-home="${index(a)}" ${!rs.length && atHome ? 'disabled' : ''}>${glyph('back')}${esc(backWords(a))}</button></footer>`;
}

// ---------------------------------------------------------------- settings, inspector, down

function toggle(label, on, attrs, disabled = false) {
  return `<span class="toggle-wrap"><span class="state">${on ? 'On' : 'Off'}</span><button class="toggle" role="switch" aria-label="${esc(label)}" aria-checked="${!!on}" ${attrs} ${disabled ? 'disabled' : ''}><i></i></button></span>`;
}
function preferences() {
  const row = (title, text, control) => `<div class="setting"><div><strong>${title}</strong>${text ? `<p>${text}</p>` : ''}</div>${control}</div>`;
  const rules = [
    ['profile_by_app', 'Remember the delay choice for each app', ''],
    ['fallback_home', 'If an output disconnects, go back to the original output', 'Instead of stopping, the app plays on its original output until the other one is back.'],
    ['wake', 'Wake sleeping computers', 'Only computers this one has already met can be woken.'],
    ['feedback_guard', 'Feedback guard', 'Always on. It stops a sound from being sent back to where it came from.'],
  ].filter(([k]) => typeof state.rules?.[k] === 'boolean');
  return `<div class="group">`
    + (hasPlaces() ? row('Allow more than one output per app', 'Outputs aren’t synchronized yet, so two in the same room will echo.', toggle('Allow more than one output per app', multiple(), 'data-multiple')) : '')
    + row('Share sound with other computers', 'When this is off, every app plays on its original output and other computers can’t send sound to this one.', toggle('Share sound with other computers', state.settings.enabled, 'data-master'))
    + row('Show virtual outputs', 'Outputs that other software creates. Ones that are in use always show.', toggle('Show virtual outputs', showVirtual, 'data-virtual'))
    // V17: off until the person turns it on; reflects the Startup shortcut.
    + row('Open at login', '', toggle('Open at login', openAtLogin, 'data-login'))
    + `</div><h2>Rules</h2><div class="group">${rules.map(([k, title, text]) => row(title, text, toggle(title, state.rules[k], `data-rule="${k}"`, k === 'feedback_guard'))).join('')}</div>`;
}

// A pairing exchange can advance without an inventory revision. Patch only the
// changed row, keeping focus, the disclosure, settings and scroll position intact.
let forgetting;
const previous = new WeakMap();
function patch(selector, html) {
  const target = root.querySelector(selector);
  if (previous.get(target) === html) return;
  target.innerHTML = html;
  previous.set(target, html);
}
function syncSettings() {
  patch('[data-problems]', problems());
  patch('[data-preferences]', preferences());
  const panel = root.querySelector('.computers'), n = state.nearby;
  const hidden = !n && !firstComputer() && !params().has('setup');
  if (panel.hidden && !hidden) {
    panel.open = firstComputer() || params().has('setup') || (n && !['off', 'connected'].includes(n.phase));
  }
  panel.hidden = hidden;
  if (!n?.paired || n.peer !== forgetting) forgetting = undefined;
  patch('[data-computer-title]', n?.paired ? 'Nearby' : 'Add a computer');
  patch('[data-computer-summary]', n?.paired
    ? `${n.phase === 'connected' ? 'Connected to' : 'Paired with'} <bdi>${esc(n.peer || 'another computer')}</bdi>`
    : 'Ethernet, Wi-Fi or Tailscale');
  patch('[data-local]', hidden ? '' : nearbyRow(n, forgetting !== undefined, esc));
  const remote = state.machines.find(m => !isSelf(m) && m.connected && m.link === 'tailnet');
  patch('[data-remote]', hidden ? '' : tailscaleRow(n, remote, esc));
}
function settingsWindow() {
  forgetting = undefined;
  return `<main class="window">${toolbar()}<div data-problems></div><div class="window-body">
    <section class="settings"><h1>Settings</h1>
      <details class="computers" hidden>
        <summary class="fold"><span data-computer-title></span><small data-computer-summary></small>${glyph('chevron')}</summary>
        <div class="group" aria-live="polite">
          <div class="pair-row" data-local></div>
          <div class="pair-row" data-remote></div>
        </div>
      </details>
      <div data-preferences></div>
    </section>
  </div></main>`;
}
function inspector() {
  const r = state.routes.find(x => x.id === params().get('route')) ?? state.routes[0];
  return inspectorHTML(state, r, {esc, ms: msText, machine, output, appFor, facts: engineFacts, measured, incidentWords, plainWords});
}
function windowDown() { return down(); }
function toolbar() {
  if (view !== 'everything') {
    return `<header class="toolbar"><button class="subtle icon" data-view="everything" aria-label="Back to Show everything" title="Back">${glyph('back')}</button></header>`;
  }
  return `<header class="toolbar"><label class="search">${glyph('search')}<input type="search" data-search placeholder="Search apps" aria-label="Search apps" value="${esc(search)}"></label><span class="spacer"></span>`
    + (state && hasPlaces() ? `<button class="chip" data-multiple aria-pressed="${multiple()}">${glyph('places')}More than one output per app: <b>${multiple() ? 'On' : 'Off'}</b></button>` : '')
    + `${mainAction()}<button class="btn icon" data-view="settings" aria-label="Settings" title="Settings">${glyph('gear')}</button></header>`;
}

// ---------------------------------------------------------------- render

function render() {
  if (view === 'settings' && state && root.querySelector('.settings')) { syncSettings(); return; }
  const keep = sel => root.querySelector(sel)?.scrollTop ?? 0;
  const scroll = {rows: keep('.fly-rows'), body: keep('.fly-body'), grid: keep('.grid-scroll'), settings: keep('.window-body')};
  const focus = document.activeElement, focusedPlace = focus?.dataset?.place, focusedVolume = focus?.dataset?.volume;
  const searching = focus?.hasAttribute?.('data-search') ? [focus.selectionStart, focus.selectionEnd] : null;
  document.body.dataset.view = view;
  if (view === 'popover') root.innerHTML = state ? flyout() : flyDown();
  else if (view === 'settings' && state) { root.innerHTML = settingsWindow(); syncSettings(); }
  else root.innerHTML = `<main class="window">${toolbar()}${state ? `${problems()}${view === 'inspector' ? `<div class="window-body">${inspector()}</div>` : everything()}` : windowDown()}</main>`;
  const restore = (sel, top) => { const el = root.querySelector(sel); if (el) el.scrollTop = top; };
  restore('.fly-rows', scroll.rows); restore('.fly-body', scroll.body); restore('.grid-scroll', scroll.grid); restore('.window-body', scroll.settings);
  if (focusedPlace) [...root.querySelectorAll('[data-place]')].find(el => el.dataset.place === focusedPlace)?.focus({preventScroll: true});
  if (focusedVolume) root.querySelector(`[data-volume="${focusedVolume}"]`)?.focus({preventScroll: true});
  if (searching) { const el = root.querySelector('[data-search]'); el?.focus({preventScroll: true}); el?.setSelectionRange?.(...searching); }
  root.querySelectorAll('.app-icon img').forEach(iconLoaded);
  syncCards();
  fitWindow();
}

// The flyout window takes the height of its content, keeping its bottom edge
// where the tray placed it. Outside Tauri, or without the window permission, it stays as configured.
let fitted = 0;
async function fitWindow() {
  const tauriWindow = window.__TAURI__?.window, dpi = window.__TAURI__?.dpi, fly = root.querySelector('.flyout');
  if (view !== 'popover' || !fly || !tauriWindow?.getCurrentWindow || !dpi) return;
  const parts = [...fly.children].reduce((sum, el) => sum + (el.classList.contains('fly-body') ? el.scrollHeight : el.offsetHeight), 0);
  const want = Math.min(Math.ceil(parts + 2), Math.max(360, (screen.availHeight || 900) - 24));
  if (Math.abs(want - fitted) < 2) return;
  fitted = want;
  try {
    const w = tauriWindow.getCurrentWindow(), scale = await w.scaleFactor(), size = await w.innerSize();
    const height = Math.round(want * scale);
    if (Math.abs(size.height - height) < 2) return;
    const shown = await w.isVisible(), pos = shown ? await w.outerPosition() : null;
    await w.setSize(new dpi.PhysicalSize(size.width, height));
    if (pos) await w.setPosition(new dpi.PhysicalPosition(pos.x, pos.y + size.height - height));
  } catch { fitted = 0; /* Fixed size is a working fallback. */ }
}

function notice(words) {
  const el = document.querySelector('#notice');
  el.innerHTML = `<span>${esc(plainWords(words))}</span><button class="subtle icon" data-dismiss aria-label="Dismiss message">${glyph('close')}</button>`;
  el.hidden = false;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => (el.hidden = true), 6500);
}

// ---------------------------------------------------------------- data

// force: read even while hidden. The first read at load draws the first view (the native side
// keeps hidden pages hidden), and a page coming back into view reads at once, not on the next tick.
async function refresh(force = false) {
  if (busy || polling || (!force && (!visible || document.hidden))) return;
  polling = true;
  const start = generation;
  try {
    const next = await api.state();
    if (start !== generation || busy || editing() || hover) return;
    if (next.revision !== lastRevision) { icons.stateChanged(); lastRevision = next.revision; }
    if (state) for (const m of next.machines) m.rtt_ms = machine(m.id)?.rtt_ms;
    const structural = !state || state.revision !== next.revision || !!error;
    state = next; error = '';
    if (structural || view === 'settings') render();
    // A start that failed while another service answers is worth saying once, not every poll.
    const failure = await api.startupFailure();
    if (failure && failure !== shownFailure) notice(failure);
    shownFailure = failure ?? '';
  } catch (e) {
    if (start !== generation) return;
    // Just lost the service: give it the same moment to come back before calling it stopped.
    if (state) startingSince = Date.now();
    state = null; error = String(e.message ?? e);
    await readService();
    if (start === generation) render();
  } finally { polling = false; }
}

const appBody = a => ({machine_id: a.machine_id, app_id: a.id});
async function write(...steps) {
  if (busy) return;
  busy = true; generation++; root.setAttribute('aria-busy', 'true');
  try {
    for (const [action, body] of steps) state = await api.request(action, body);
    icons.stateChanged(); render();
    if (state.notice) notice(state.notice);
  } catch (e) { notice(e.message ?? e); render(); } finally { busy = false; root.removeAttribute('aria-busy'); }
}

function remember(mid) {
  const i = recent.indexOf(mid);
  if (i >= 0) recent.splice(i, 1);
  recent.unshift(mid); recent.splice(16);
  localStorage.setItem('recentMachines', JSON.stringify(recent));
}

// Off: a place moves the app there. On: places add and remove; the last one brings it home.
async function choose(a, mid, oid, forceHome = false) {
  selected = key(a);
  const current = routesFor(a).map(r => ({machine_id: r.destination_machine_id, output_id: r.follow_default_output ? null : r.output_id ?? null}));
  let destinations = [...current], native = home(a);
  const isHome = mid === a.machine_id && isHomeOutput(a, oid);
  const matches = d => d.machine_id === mid && (oid === undefined || d.output_id === oid || (!d.output_id && output(oid, mid)?.is_default));
  if (forceHome) { destinations = []; native = true; }
  else if (!multiple()) { destinations = isHome ? [] : [{machine_id: mid, output_id: oid ?? null}]; native = isHome; }
  else if (isHome) { native = !native; destinations = destinations.filter(d => !matches(d)); }
  else if (destinations.some(matches)) destinations = destinations.filter(d => !matches(d));
  else destinations.push({machine_id: mid, output_id: oid ?? null});
  if (!native && !destinations.length) native = true;
  const same = native === home(a) && JSON.stringify(destinations) === JSON.stringify(current);
  if (same && !forceHome) { render(); return; }
  if (!forceHome && !isHome) remember(mid);
  if (hasPlaces()) return write(['places', {...appBody(a), home: native, destinations, profile: null}]);
  // An older service has no /places: move with /unroute and /route, one place at a time.
  const steps = [['unroute', appBody(a)]];
  const target = destinations.at(-1);
  if (target) steps.push(['route', {...appBody(a), destination_machine_id: target.machine_id, ...(target.output_id ? {output_id: target.output_id} : {})}]);
  return write(...steps);
}

// V13: the native side sets the endpoint for every role; the service notices and confirms.
// The mark moves at once, and the next state read replaces it with the service's own.
async function makeDefault(o) {
  if (!o || !mine(o) || o.is_default || busy) return;
  busy = true; generation++;
  try {
    await api.setDefaultOutput(o.id);
    for (const x of state.outputs) if (x.machine_id === o.machine_id) x.is_default = x === o;
    render();
  } catch (e) { notice(e.message ?? e); } finally { busy = false; }
}

// ---------------------------------------------------------------- events

root.addEventListener('change', async e => {
  if (!state || busy) return;
  const el = e.target;
  if (el.dataset.inputChoice) {
    inputDraft[el.dataset.inputChoice] = el.value;
    render();
    root.querySelector(`[data-input-choice="${el.dataset.inputChoice}"]`)?.focus({preventScroll: true});
    return;
  }
  if (el.hasAttribute('data-volume')) await write(['app', {...appBody(state.apps[el.dataset.volume]), volume: Number(el.value)}]);
});
root.addEventListener('input', e => {
  const el = e.target;
  if (el.hasAttribute('data-search')) {
    search = el.value;
    const at = el.selectionStart;
    render();
    const next = root.querySelector('[data-search]');
    next.focus(); next.setSelectionRange?.(at, at);
  }
  if (el.hasAttribute('data-volume')) {
    editingUntil = Math.max(editingUntil, Date.now() + 1200);
    el.style.setProperty('--v', `${(Number(el.value) * 100).toFixed(1)}%`);
    const db = root.querySelector(`[data-db="${el.dataset.volume}"]`);
    if (db) db.textContent = gainText(Number(el.value));
  }
});
document.addEventListener('click', async e => {
  const el = e.target.closest('button');
  if (el?.hasAttribute('data-dismiss')) { document.querySelector('#notice').hidden = true; return; }
  if (el?.dataset.view) { await openView(el.dataset.view); return; }
  if (el?.hasAttribute('data-restart')) {
    if (busy) return;
    busy = true; render();
    try { await api.start(); startingSince = Date.now(); } catch { /* The stopped view shows why. */ }
    finally { busy = false; await readService(); render(); await refresh(); }
    return;
  }
  if (!state || busy) return;
  if (el?.hasAttribute('data-tailscale')) {
    if (e.isTrusted) try { await api.openTailscaleDownload(); } catch (err) { notice(err.message ?? err); }
    return;
  }
  if (el?.hasAttribute('data-forget') || el?.hasAttribute('data-keep')) {
    forgetting = el.hasAttribute('data-forget') ? state.nearby?.peer : undefined;
    syncSettings();
    return;
  }
  if (el?.dataset.nearby) {
    const action = el.dataset.nearby, n = state.nearby;
    if (!n || !e.isTrusted || e.detail > 1) return;
    if (action === 'forget' && (!n.paired || forgetting === undefined || n.peer !== forgetting)) return;
    const body = {action};
    if (action === 'approve') {
      const displayed = root.querySelector('.pair-code')?.textContent.replace(' ', '');
      if (!canCompare(n) || n.code !== displayed) return;
      body.code = displayed;
    }
    forgetting = undefined;
    await write(['nearby', body]);
    return;
  }
  if (el?.hasAttribute('data-pin')) { if (hover && watching.size < 4) watching.set(cardKey(hover), {...hover}); hover = null; syncCards(); await pollHistory(); return; }
  if (el?.dataset.unpin) { watching.delete(el.dataset.unpin); syncCards(); return; }
  if (el?.hasAttribute('data-more-rows')) { const rows = root.querySelector('.fly-rows'); rows.scrollTo({top: rows.scrollTop + rows.clientHeight >= rows.scrollHeight - 2 ? 0 : rows.scrollTop + rows.clientHeight - 48, behavior: 'smooth'}); return; }
  if (el?.hasAttribute('data-outputs')) { outputsOpen = !outputsOpen; render(); return; }
  if (el?.hasAttribute('data-inputs')) { inputsOpen = !inputsOpen; render(); return; }
  if (el?.hasAttribute('data-input-send')) {
    const source = inputChoices().find(i => i.id === inputDraft.source), target = inputTargets().find(o => key(o) === inputDraft.target);
    if (!source || !target || !state.settings.enabled) return;
    await write(['input', {action: 'send', machine_id: source.machine_id, input_id: source.id,
      destination_machine_id: target.machine_id, output_id: target.id, profile: inputDraft.profile}]);
    if (inputSessions().some(r => r.source_machine_id === source.machine_id && r.app_id === source.id)) {
      inputDraft.source = ''; inputDraft.target = ''; inputsOpen = false; render();
    }
    return;
  }
  if (el?.dataset.inputStop) {
    const route = inputSessions().find(r => r.id === el.dataset.inputStop);
    if (!route) return;
    if (route.source_machine_id === state.this_machine_id) {
      await write(['input', {action: 'stop', machine_id: route.source_machine_id, input_id: route.app_id}]);
    } else {
      await write(['unroute', {machine_id: route.source_machine_id, app_id: route.app_id,
        destination_machine_id: state.this_machine_id, output_id: route.output_id}]);
    }
    return;
  }
  if (el?.hasAttribute('data-login')) {
    busy = true;
    try { openAtLogin = !!(await api.setOpenAtLogin(!openAtLogin)); } catch (err) { notice(err.message ?? err); await loadLogin(); }
    finally { busy = false; render(); }
    return;
  }
  if (el?.hasAttribute('data-virtual')) { showVirtual = !showVirtual; localStorage.setItem('showVirtualOutputs', String(showVirtual)); render(); return; }
  if (el?.hasAttribute('data-multiple')) { await write(['settings', {allow_multiple_places: !multiple()}]); return; }
  if (el?.hasAttribute('data-master')) { await write(['settings', {enabled: !state.settings.enabled}]); return; }
  if (el?.dataset.rule) { await write(['rules', {[el.dataset.rule]: !state.rules[el.dataset.rule]}]); return; }
  if (el?.hasAttribute('data-bring')) { await write(['bring-here', {machine_id: state.this_machine_id}]); return; }
  if (el?.dataset.defaultOutput) { await makeDefault(state.outputs[el.dataset.defaultOutput]); return; }
  if (el?.hasAttribute('data-mute')) { const a = state.apps[el.dataset.mute]; await write(['app', {...appBody(a), muted: !a.muted}]); return; }
  if (el?.dataset.profile) { const a = state.apps[el.dataset.app]; if (a.profile !== el.dataset.profile) await write(['app', {...appBody(a), profile: el.dataset.profile}]); return; }
  if (el?.hasAttribute('data-home')) { const a = state.apps[el.dataset.home]; await choose(a, a.machine_id, undefined, true); return; }
  if (el?.dataset.place) {
    const [i, kind, j] = el.dataset.place.split(':'), a = state.apps[i], o = kind === 'o' ? state.outputs[j] : null;
    await choose(a, o?.machine_id ?? state.machines[j].id, o?.id);
    return;
  }
  const row = e.target.closest('[data-select]');
  if (row && !e.target.closest('input')) { selected = key(state.apps[row.dataset.select]); render(); }
});
async function openView(next) {
  hover = null; clearTimeout(hoverTimer);
  if (view === 'popover') { try { await api.open(next); } catch (e) { notice(e.message ?? e); } }
  else location.hash = new URLSearchParams({view: next});
}

// ---------------------------------------------------------------- graphs (V6)
// History is fetched only for a visible hover card or a pinned card, once a second,
// and drawn as one static path. A closed card keeps no samples.

const cardKey = c => `${c.kind}:${c.id}`;
const niceMax = v => { const p = 10 ** Math.floor(Math.log10(v)); return [1, 2, 2.5, 5, 10].map(f => f * p).find(n => n >= v) ?? 10 * p; };
function graph(c, height) {
  const samples = histories.get(cardKey(c))?.samples ?? [], field = c.kind === 'machine' ? 'rtt_ms' : 'delay_ms';
  const values = samples.filter(s => Number.isFinite(s[field]));
  if (!values.length) return `<div class="graph empty" style="--h:${height}px">Collecting…</div>`;
  const first = samples[0].t_ms, last = samples.at(-1).t_ms, max = niceMax(Math.max(...values.map(s => s[field]), 1) * 1.08), w = 280;
  let pen = false;
  const d = samples.map(s => {
    if (!Number.isFinite(s[field])) { pen = false; return ''; }
    const p = `${pen ? 'L' : 'M'}${(((s.t_ms - first) / Math.max(1, last - first)) * w).toFixed(1)} ${(height - 1 - (s[field] / max) * (height - 2)).toFixed(1)}`;
    pen = true;
    return p;
  }).join('');
  const seconds = Math.round((last - first) / 1000), span = seconds < 90 ? `${seconds} s` : `${Math.round(seconds / 60)} min`;
  return `<div class="graph" style="--h:${height}px"><span class="axis top">${esc(msText(max))}</span><svg viewBox="0 0 ${w} ${height}" preserveAspectRatio="none" role="img" aria-label="${c.kind === 'machine' ? 'Ping' : 'Delay'} over the last ${span}"><path d="${d}"/></svg><span class="axis from">${span} ago</span><span class="axis to">now</span></div>`;
}
function card(c, pinned = false) {
  const data = histories.get(cardKey(c)), samples = data?.samples ?? [], sample = samples.at(-1);
  const r = c.kind === 'route' ? state.routes.find(x => x.id === c.id) : null, stats = {...(r?.stats ?? {}), ...(sample ?? {})};
  const mid = c.kind === 'machine' ? c.id : r?.destination_machine_id;
  const sum = f => (samples.some(s => Number.isFinite(s[f])) ? samples.reduce((t, s) => t + (Number.isFinite(s[f]) ? s[f] : 0), 0) : null);
  const head = c.kind === 'machine'
    ? `<strong>${esc(machineName(c.id))}</strong><small>${esc(linkText(machine(c.id)) || 'Control link')}</small>`
    : `<strong>${esc(r ? appFor(r)?.name : 'Route ended')}</strong><small>to ${esc(r ? `${machineName(r.destination_machine_id)}${r.output_id ? ` · ${output(r.output_id, r.destination_machine_id)?.name ?? ''}` : ''}` : '')}</small>`;
  const button = pinned
    ? `<button class="subtle icon" data-unpin="${esc(cardKey(c))}" aria-label="Stop watching" title="Stop watching">${glyph('close')}</button>`
    : `<button class="subtle icon" data-pin ${watching.size >= 4 || watching.has(cardKey(c)) ? 'disabled' : ''} aria-label="Watch this graph" title="${watching.size >= 4 ? 'Watching is full (4)' : 'Watch'}">${glyph('graph')}</button>`;
  const value = c.kind === 'machine' ? stats.rtt_ms : stats.delay_ms;
  const facts = c.kind === 'machine' ? '' : `<dl class="facts"><div><dt>Network</dt><dd>${esc(msText(stats.network_ms))}</dd></div><div><dt>Buffer</dt><dd>${esc(msText(stats.buffer_ms))}</dd></div><div><dt>Output</dt><dd>${esc(msText(stats.output_ms))}</dd></div><div><dt>Jitter</dt><dd>${esc(msText(stats.jitter_ms))}</dd></div><div><dt>Gaps</dt><dd>${esc(sum('dropouts') ?? stats.dropouts ?? '—')}</dd></div><div><dt>Lost</dt><dd>${esc(sum('lost') ?? '—')}</dd></div></dl>`;
  return `<article class="card ${pinned ? 'pinned' : ''}" style="${mvars(mid)}"><header><i class="dot"></i><span class="ttl">${head}</span>${button}</header>`
    + `<p class="big"><span>${c.kind === 'machine' ? 'Ping' : 'Delay'}</span>${esc(msText(value))}</p>${graph(c, pinned ? 40 : 56)}${facts}</article>`;
}
function syncCards() {
  const strip = root.querySelector('#watching');
  if (strip) strip.innerHTML = watching.size ? `<section class="watching"><h2>Watching <small>${watching.size} of 4</small></h2><div class="cards">${[...watching.values()].map(c => card(c, true)).join('')}</div></section>` : '';
  const holder = document.querySelector('#hover-card');
  if (hover && view === 'everything' && visible && !document.hidden && state) {
    holder.hidden = false;
    holder.innerHTML = card(hover);
    const r = hoverAnchor?.getBoundingClientRect();
    if (r) {
      const h = holder.offsetHeight, below = r.bottom + 8 + h < innerHeight;
      holder.style.left = `${Math.max(8, Math.min(r.left + r.width / 2 - 150, innerWidth - 308))}px`;
      holder.style.top = `${below ? r.bottom + 8 : Math.max(8, r.top - 8 - h)}px`;
    }
  } else { holder.hidden = true; holder.innerHTML = ''; }
  const active = new Set([...(hover ? [cardKey(hover)] : []), ...watching.keys()]);
  for (const k of histories.keys()) if (!active.has(k)) histories.delete(k);
}
async function pollHistory() {
  if (historyBusy || view !== 'everything' || !visible || document.hidden || !state) return;
  const cards = new Map(watching);
  if (hover) cards.set(cardKey(hover), hover);
  if (!cards.size) return;
  historyBusy = true;
  try {
    await Promise.all([...cards].map(async ([k, c]) => {
      let data = histories.get(k);
      if (!data) { data = {samples: [], lastFetch: 0}; histories.set(k, data); }
      if (Date.now() - data.lastFetch < 900) return; // the 1 s timer may tick a little early
      data.lastFetch = Date.now();
      const body = {[`${c.kind}_id`]: c.id};
      if (data.samples.length) body.since_t_ms = data.samples.at(-1).t_ms;
      try {
        const next = await api.request('history', body);
        if (histories.get(k) !== data) return;
        const byTime = new Map(data.samples.map(s => [s.t_ms, s]));
        for (const s of next.samples ?? []) if (Number.isFinite(s.t_ms)) byTime.set(s.t_ms, s);
        data.samples = [...byTime.values()].sort((a, b) => a.t_ms - b.t_ms).slice(-600);
      } catch { /* An older service or an ended route has no history. */ }
    }));
    syncCards();
  } finally { historyBusy = false; }
}
root.addEventListener('pointerover', e => {
  if (view !== 'everything') return;
  const el = e.target.closest('[data-monitor-route],[data-monitor-machine]');
  if (!el || el.contains(e.relatedTarget)) return;
  clearTimeout(hoverTimer);
  const next = el.dataset.monitorRoute ? {kind: 'route', id: el.dataset.monitorRoute} : {kind: 'machine', id: el.dataset.monitorMachine};
  const show = () => { hoverAnchor = el; hover = next; syncCards(); void pollHistory(); };
  if (hover) show(); else hoverTimer = setTimeout(show, 250);
});
function deferHover() { clearTimeout(hoverTimer); hoverTimer = setTimeout(() => { hover = null; syncCards(); }, 180); }
root.addEventListener('pointerout', e => { const el = e.target.closest('[data-monitor-route],[data-monitor-machine]'); if (el && !el.contains(e.relatedTarget)) deferHover(); });
const holder = document.createElement('div');
holder.id = 'hover-card'; holder.hidden = true; document.body.append(holder);
holder.addEventListener('pointerenter', () => clearTimeout(hoverTimer));
holder.addEventListener('pointerleave', deferHover);

// Focus rings only after Tab (V11); a click or an opening window never shows one.
document.addEventListener('keydown', e => {
  if (e.key === 'Tab') document.body.classList.add('tabbing');
  if (e.key === 'Escape') { hover = null; syncCards(); }
  if (view === 'everything' && e.ctrlKey && ['f', 'k'].includes(e.key.toLowerCase())) { e.preventDefault(); root.querySelector('[data-search]')?.focus(); }
});
document.addEventListener('pointerdown', e => {
  document.body.classList.remove('tabbing');
  if (e.target.closest?.('[data-volume]')) editingUntil = Date.now() + 10000;
});
document.addEventListener('pointerup', () => { if (editing()) editingUntil = Date.now() + 1200; });
window.addEventListener('focus', () => document.body.classList.remove('tabbing'));
window.addEventListener('hashchange', () => { view = normalize(params().get('view')); hover = null; histories.clear(); render(); if (view === 'settings') void loadLogin(); });
window.addEventListener('blur', () => { hover = null; editingUntil = 0; syncCards(); });
document.addEventListener('visibilitychange', () => {
  hover = null;
  if (document.hidden) forgetOutputOrder();
  else { visible = true; void refresh(true); }
  syncCards();
});
window.addEventListener('pagehide', () => icons.clear());

if (window.__TAURI__) {
  await window.__TAURI__.core.invoke('set_theme', {theme: 'dark'});
  await window.__TAURI__.event.listen('open-view', e => {
    const setup = e.payload === 'setup';
    view = setup ? 'settings' : normalize(e.payload);
    location.hash = new URLSearchParams(setup ? {view, setup: 1} : {view});
    render();
    if (setup) {
      const panel = root.querySelector('.computers');
      if (panel) { panel.open = true; panel.scrollIntoView({block: 'nearest'}); }
    }
  });
  await window.__TAURI__.event.listen('service-error', e => notice(e.payload));
}
root.innerHTML = '<p class="loading">Starting…</p>';
void loadLogin();
await refresh(true);
setInterval(refresh, 2000);
setInterval(pollHistory, 1000);

// Meters, activity and delays poll at 10 Hz only while this window is visible.
let levelsBusy = false;
setInterval(async () => {
  if (levelsBusy || busy || !state || document.hidden) return;
  levelsBusy = true;
  const start = generation;
  try {
    visible = window.__TAURI__ ? await window.__TAURI__.core.invoke('meters_visible') : true;
    if (!visible) { hover = null; forgetOutputOrder(); syncCards(); return; }
    if (view === 'settings' || view === 'inspector') return;
    const next = await api.request('levels');
    if (start !== generation || !state) return;
    let changed = false;
    for (const kind of ['apps', 'inputs', 'outputs']) for (const row of next[kind] ?? []) {
      const item = state[kind].find(i => i.id === row.id && i.machine_id === row.machine_id);
      if (!item) continue;
      if (kind === 'apps' && typeof row.is_playing === 'boolean' && row.is_playing !== item.is_playing) { item.is_playing = row.is_playing; changed = true; }
      item.level_left = row.level_left; item.level_right = row.level_right;
    }
    for (const row of next.machines ?? []) {
      const m = machine(row.id);
      if (!m) continue;
      m.rtt_ms = row.rtt_ms;
      for (const el of root.querySelectorAll('[data-link-of]')) if (el.dataset.linkOf === m.id) el.textContent = linkText(m);
    }
    for (const runtime of next.routes ?? []) {
      const r = state.routes.find(x => x.id === runtime.id);
      if (!r) continue;
      if (r.state !== runtime.state) changed = true;
      Object.assign(r, runtime);
    }
    if (changed && !editing() && !hover) { render(); return; }
    for (const el of root.querySelectorAll('[data-meter]')) {
      const [kind, i] = el.dataset.meter.split(':'), item = state[kind === 'app' ? 'apps' : kind === 'input' ? 'inputs' : 'outputs'][i];
      if (!item) continue;
      const bars = el.children;
      if (bars.length === 1) bars[0].style.setProperty('--l', meterLevel(Math.max(item.level_left || 0, item.level_right || 0)));
      else { bars[0].style.setProperty('--l', meterLevel(item.level_left)); bars[1].style.setProperty('--l', meterLevel(item.level_right)); }
    }
    for (const el of root.querySelectorAll('[data-delay-of]')) {
      if (!el.dataset.delayOf) continue;
      const r = state.routes.find(x => x.id === el.dataset.delayOf);
      const place = el.closest('.place'), t = r?.state === 'active' ? msText(r.stats?.delay_ms) : '—';
      const value = t === '—' && place ? '' : t;
      if (el.textContent !== value) el.textContent = value;
      (place ?? el).classList.toggle('over-target', overWatchTarget(r));
      if (place?.dataset.delayPrefix) {
        const label = r?.state === 'active' ? place.dataset.delayPrefix + ' · ' + delayDetail(r) : 'Waiting for playback';
        if (place.getAttribute('aria-label') !== label) place.setAttribute('aria-label', label);
        if (place.hasAttribute('title') && place.title !== label) place.title = label;
      } else if (el.classList.contains('input-delay')) {
        const label = delayDetail(r);
        if (el.title !== label) el.title = label;
      }
    }
  } catch { /* State polling handles a stopped or older service. */ } finally { levelsBusy = false; }
}, 100);
