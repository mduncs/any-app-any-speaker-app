// Silent UI checks: a loopback fake API, an injected bridge and headless Chrome with audio muted.
// No daemon, capture or output is ever started. TRAY_SHOTS_ONLY=1 stops after the snapshots.
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {readFile, mkdir, writeFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import {join, dirname} from 'node:path';
import {chromium} from 'playwright-core';
import {visualFixture, multipleFixture, ICONS} from './visual-fixture.mjs';
import {measured, actionable, ownPlayback, overWatchTarget, mediaPath} from '../web/diagnostics.js';
import {IconCache} from '../web/icons.js';
import {paths} from '../web/glyphs.js';

// ---------------------------------------------------------------- unit checks
assert.equal(measured(null), 'Not measured');
assert.equal(actionable({code: 'not_bit_exact'}), false);
const watch = {state:'active',profile:'watch',destination_machine_id:'a',effective_machine_id:'a',stats:{delay_ms:112}};
assert(overWatchTarget(watch));
assert(!actionable({code:'delay_ceiling'}, watch));
assert(!actionable({code:'peer_unavailable'}, watch));
assert(actionable({code:'peer_unavailable'}, {...watch,state:'fallback'}));
assert(actionable({code:'dropouts'}, watch));
assert(actionable({code:'future'}, watch));
assert.equal(mediaPath({path:'wireguard-cable'}), 'WireGuard cable');
assert.equal(mediaPath({path:'wireguard-nearby'}), 'Nearby · WireGuard');
assert(ownPlayback({name: 'audio-routed'}));
// Bounded blob cache: repeated reads share one fetch, evictions revoke URLs.
{
  let fetches = 0, changed = 0;
  const cache = new IconCache({request: async () => { fetches++; return [137, 80, 78, 71]; }}, () => changed++, 2);
  for (const id of ['0000000000000001', '0000000000000002', '0000000000000003']) { cache.get(id); cache.get(id); await new Promise(r => setTimeout(r, 0)); }
  assert.equal(fetches, 3); assert.equal(cache.entries.size, 2); assert.equal(changed, 3); assert(!cache.entries.has('0000000000000001'));
  cache.clear(); assert.equal(cache.entries.size, 0);
}

// ---------------------------------------------------------------- fake API
const base = dirname(dirname(fileURLToPath(import.meta.url))), snapshots = join(base, 'snapshots');
await mkdir(snapshots, {recursive: true}); await mkdir(join(base, 'test-results'), {recursive: true});
let state = visualFixture(), down = false, reject = null, starts = 0, t = 120000;
// V15: what the native side reports about the tray's own service while the API doesn't answer.
let serviceRunning = false, serviceFailure = null;
const PORT_TAKEN = 'The sound service stopped because another program is using a port it needs. Close the other sound service or free that port, then Restart.';
// V13: the injected bridge stands in for the native default-output setter and only records.
const defaults = []; let refuseDefault = null;
// V17: the bridge records "Open at login" and never touches Startup.
const logins = []; let loginOn = false;
const history = [], requests = [], iconBytes = new Map(), SLOW_ICON = 'a1c00000000000fe', MISSING_ICON = 'a1c00000000000ff', BLANK_ICON = 'a1c00000000000fd';
let levelReads = 0;
const reply = (res, code, data) => { res.writeHead(code, {'Content-Type': 'application/json'}); res.end(JSON.stringify(data)); };
const routeFor = (a, d, i) => ({id: `${a.id}-${d.machine_id}-${i}`, source_machine_id: a.machine_id, app_id: a.id, destination_machine_id: d.machine_id, output_id: d.output_id, follow_default_output: d.output_id === null, profile: a.profile, state: 'active', effective_machine_id: d.machine_id, effective_output_id: d.output_id, stats: {delay_ms: 61, network_ms: 3, buffer_ms: 40, output_ms: 18, jitter_ms: 1.2, dropouts: 0, bit_exact: true}, problems: []});
const server = createServer(async (req, res) => {
  try {
    if (req.url === '/_test/start') { starts++; down = false; serviceRunning = true; serviceFailure = null; return reply(res, 200, null); }
    if (req.url === '/_test/service') return reply(res, 200, {running: serviceRunning, failure: serviceFailure});
    if (req.url === '/_test/login') {
      let raw = ''; for await (const c of req) raw += c;
      if (raw) { loginOn = JSON.parse(raw).on; logins.push(loginOn); }
      return reply(res, 200, loginOn);
    }
    if (req.url === '/_test/default') {
      let raw = ''; for await (const c of req) raw += c;
      const {id} = JSON.parse(raw); defaults.push(id);
      if (refuseDefault) return reply(res, 409, {error: {message: refuseDefault}});
      // As the service would: it notices the new default and reports it.
      for (const o of state.outputs) if (o.machine_id === state.this_machine_id) o.is_default = o.id === id;
      state.revision++;
      return reply(res, 200, null);
    }
    if (req.url.startsWith('/v1/')) {
      assert.equal(req.headers.authorization, 'Bearer fixture-only');
      if (down) return reply(res, 503, {error: {message: 'The sound service is not responding.'}});
      let raw = ''; for await (const c of req) raw += c;
      const body = raw ? JSON.parse(raw) : null, url = new URL(req.url, 'http://fixture'), path = url.pathname;
      requests.push({path, method: req.method, body});
      if (path === '/v1/history') {
        const q = Object.fromEntries(url.searchParams); history.push(q);
        const point = (tm, i) => (q.machine_id ? {t_ms: tm, rtt_ms: 2.1 + Math.sin(i / 3) * .6 + (i % 7 === 0 ? 1.4 : 0)} : {t_ms: tm, delay_ms: 138 + Math.sin(i / 4) * 5 + (i % 11 === 0 ? 9 : 0), network_ms: 3, buffer_ms: 117, output_ms: 18, jitter_ms: 1.2, lost: 0, late: 0, dropouts: 0});
        t += 1000;
        return reply(res, 200, {interval_ms: 1000, capacity: 600, samples: q.since_t_ms ? [point(t, t / 1000)] : Array.from({length: 90}, (_, i) => point(t - (89 - i) * 1000, i))});
      }
      if (path.startsWith('/v1/icons/')) {
        const id = path.slice(10), bytes = iconBytes.get(id === SLOW_ICON ? 'a1c0000000000001' : id);
        if (id === SLOW_ICON) await new Promise(r => setTimeout(r, 1500));
        return bytes ? reply(res, 200, bytes) : reply(res, 404, {error: {message: 'No icon.'}});
      }
      if (path === '/v1/levels') { levelReads++; return reply(res, 200, {apps: state.apps, inputs: state.inputs, outputs: state.outputs, routes: state.routes, machines: state.machines.map(m => ({id: m.id, rtt_ms: m.is_self ? null : m.id === 'air' ? 6.4 : 2.1}))}); }
      if (req.method === 'POST') {
        if (reject) return reply(res, 409, {error: {message: reject}});
        const a = state.apps.find(x => x.id === body.app_id && x.machine_id === body.machine_id);
        if (path === '/v1/input') {
          const input = state.inputs.find(i => i.id === body.input_id && i.machine_id === body.machine_id);
          assert(input && input.machine_id === state.this_machine_id);
          state.routes = state.routes.filter(r => r.app_id !== input.id);
          if (body.action === 'send') {
            state.routes.push(routeFor({...input, profile: body.profile},
              {machine_id: body.destination_machine_id, output_id: body.output_id}, 0));
          }
        }
        if (path === '/v1/places') {
          assert.equal(typeof body.home, 'boolean'); assert(Array.isArray(body.destinations));
          assert(state.settings.allow_multiple_places || Number(body.home) + body.destinations.length <= 1);
          state.routes = state.routes.filter(r => !(r.app_id === a.id && r.source_machine_id === a.machine_id));
          a.plays_home = body.home || !body.destinations.length;
          body.destinations.forEach((d, i) => state.routes.push(routeFor(a, d, i)));
        }
        if (path === '/v1/app') Object.assign(a, body);
        if (path === '/v1/settings') {
          Object.assign(state.settings, body);
          if (body.allow_multiple_places === false) for (const app of state.apps) {
            const routes = state.routes.filter(r => r.source_machine_id === app.machine_id && r.app_id === app.id);
            if (routes.length) { state.routes = state.routes.filter(r => !routes.includes(r) || r === routes.at(-1)); app.plays_home = false; }
          }
        }
        if (path === '/v1/rules') Object.assign(state.rules, body);
        if (path === '/v1/bring-here') state.notice = 'Moved 5 apps to this PC. Discord is private and stayed on its computer.';
        state.revision++;
      }
      return reply(res, 200, state);
    }
    const file = req.url.split('?')[0] === '/' ? 'index.html' : req.url.split('?')[0].slice(1);
    if (!/^(index\.html|app\.js|api\.js|nearby\.js|diagnostics\.js|icons\.js|inspector\.js|glyphs\.js|style\.css)$/.test(file)) { res.writeHead(404); return res.end(); }
    res.writeHead(200, {'Content-Type': file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'text/html'});
    res.end(await readFile(join(base, 'web', file)));
  } catch (e) { console.error(e); reply(res, 500, {error: {message: e.message}}); }
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}`;

let browser, checks = 0;
const errors = [], shots = [];
try {
  browser = await chromium.launch({
    executablePath: process.env.TRAY_TEST_BROWSER ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true,
    // MacAppCodeSignClone: on a Mac, a killed headless Chrome otherwise leaves a 1.4 GB clone behind. Harmless on Windows.
    args: ['--no-first-run', '--disable-background-networking', '--mute-audio', '--disable-features=MacAppCodeSignClone'],
    env: {...process.env, TEMP: join(base, 'test-results'), TMP: join(base, 'test-results')},
  });
  const context = await browser.newContext({deviceScaleFactor: 1});
  await context.addInitScript(() => {
    window.__TEST_INVOKE__ = async (command, args = {}) => {
      const {action, body} = args;
      if (command === 'start_daemon') { const r = await fetch('/_test/start'); return r.json(); }
      if (command === 'startup_failure') return null;
      if (command === 'service_status') return (await fetch('/_test/service')).json();
      if (command === 'login_item_status') return (await fetch('/_test/login')).json();
      if (command === 'set_open_at_login') return (await fetch('/_test/login', {method: 'POST', body: JSON.stringify({on: args.on})})).json();
      if (command === 'set_default_output') {
        const r = await fetch('/_test/default', {method: 'POST', body: JSON.stringify({id: args.id})});
        if (!r.ok) throw Error((await r.json()).error.message); return null;
      }
      let path = `/v1/${action}`, method = body ? 'POST' : 'GET';
      if (action === 'history') { path += `?${new URLSearchParams(body)}`; method = 'GET'; }
      if (action === 'icon') { path = `/v1/icons/${body.icon_id}`; method = 'GET'; }
      const r = await fetch(path, {method, headers: {Authorization: 'Bearer fixture-only', 'Content-Type': 'application/json'}, body: method === 'POST' ? JSON.stringify(body) : undefined});
      const data = await r.json(); if (!r.ok) throw Error(data.error.message); return data;
    };
  });
  const page = await context.newPage();
  page.on('pageerror', e => errors.push(e.message));

  // Stand-in app icons: a gradient tile with one of our glyphs, encoded by the browser as PNG.
  await page.goto("about:blank");
  const drawn = await page.evaluate(({icons, paths}) => Object.fromEntries(Object.entries(icons).map(([id, [a, b, g]]) => {
    // A software canvas: on Windows the first GPU-backed canvas can read back blank.
    const c = document.createElement('canvas'); c.width = c.height = 128; const x = c.getContext('2d', {willReadFrequently: true});
    const grad = x.createLinearGradient(0, 0, 0, 128); grad.addColorStop(0, a); grad.addColorStop(1, b);
    x.fillStyle = grad; x.beginPath(); x.roundRect(8, 8, 112, 112, 26); x.fill();
    x.save(); x.translate(26, 26); x.scale(76 / 24, 76 / 24); x.strokeStyle = '#fff'; x.lineWidth = 1.9; x.lineCap = x.lineJoin = 'round'; x.stroke(new Path2D(paths[g])); x.restore();
    const d = x.getImageData(0, 0, 128, 128).data; let painted = 0; for (let i = 3; i < d.length; i += 4) if (d[i] > 0) painted++;
    return [id, {painted: painted / 16384, bytes: [...atob(c.toDataURL('image/png').split(',')[1])].map(ch => ch.charCodeAt(0))}];
  })), {icons: ICONS, paths});
  for (const [id, {painted, bytes}] of Object.entries(drawn)) { assert(painted > .5, `fixture icon ${id} drew blank`); assert(bytes.length <= 49152); iconBytes.set(id, bytes); }
  // A fully transparent icon: it loads fine and paints nothing, which the pixel check must catch.
  iconBytes.set(BLANK_ICON, await page.evaluate(() => { const c = document.createElement('canvas'); c.width = c.height = 128; return [...atob(c.toDataURL('image/png').split(',')[1])].map(ch => ch.charCodeAt(0)); }));

  run: {
  const FLY = {width: 600, height: 1000}, WIN = {width: 1280, height: 820};
  async function go(view = 'everything', size) {
    await page.setViewportSize(size ?? (view === 'popover' ? FLY : WIN));
    await page.goto(`${url}/?case=${Math.random()}#view=${view}`);
    await page.waitForSelector(down ? '.down' : view === 'popover' ? '.fly-row, .fly-rows .empty' : view === 'settings' ? '.settings' : view === 'inspector' ? '.detail' : '.grid');
    await page.mouse.move(2, 2);
  }
  // A slot is empty only if it has neither a loaded icon nor the glyph under it.
  const emptySlots = () => page.evaluate(() => [...document.querySelectorAll('.app-icon')].filter(el => !el.querySelector('img.ready') && !el.querySelector('.glyph-tile')).length);
  // Snapshots wait until every icon has loaded and been painted; the fixture serves them all.
  async function icons() {
    const missing = () => page.evaluate(() => [...document.querySelectorAll('[data-icon-id]')].filter(el => el.dataset.iconId && !el.querySelector('img.ready')).map(el => el.dataset.iconId));
    await page.waitForFunction(() => [...document.querySelectorAll('[data-icon-id]')].every(el => !el.dataset.iconId || el.querySelector('img.ready')), null, {timeout: 8000})
      .catch(async () => assert.fail(`icons never loaded: ${[...new Set(await missing())].join(', ')}`));
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    assert.equal(await emptySlots(), 0);
    await paintedSlots();
  }
  // Judge pixels, not markup: every visible icon slot in a real screenshot must differ from
  // the background behind it (its corner pixel; icons and glyph tiles are rounded).
  async function paintedSlots() {
    const png = (await page.screenshot()).toString('base64');
    const blank = await page.evaluate(async png => {
      const img = new Image(); img.src = `data:image/png;base64,${png}`; await img.decode();
      const c = document.createElement('canvas'); c.width = img.naturalWidth; c.height = img.naturalHeight;
      const x = c.getContext('2d', {willReadFrequently: true}); x.drawImage(img, 0, 0);
      const k = img.naturalWidth / innerWidth;
      return [...document.querySelectorAll('.app-icon')].flatMap(el => {
        const r = el.getBoundingClientRect(), hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        if (!r.width || !hit || !el.contains(hit)) return []; // scrolled out of view or covered
        const d = x.getImageData(Math.round(r.left * k), Math.round(r.top * k), Math.max(1, Math.round(r.width * k)), Math.max(1, Math.round(r.height * k))).data;
        let ink = 0; for (let i = 0; i < d.length; i += 4) if (Math.abs(d[i] - d[0]) + Math.abs(d[i + 1] - d[1]) + Math.abs(d[i + 2] - d[2]) > 24) ink++;
        const share = ink / (d.length / 4);
        return share < .08 ? [`${el.closest('.fly-row, tr, .idle, .strip')?.querySelector('strong')?.textContent ?? el.dataset.iconId} (${(share * 100).toFixed(1)}% painted)`] : [];
      });
    }, png);
    assert.deepEqual(blank, [], `icon slots that paint nothing: ${blank.join(', ')}`);
  }
  async function shot(name, selector) {
    const file = join(snapshots, `${name}.png`);
    if (selector) await page.locator(selector).screenshot({path: file}); else await page.screenshot({path: file});
    shots.push(`${name}.png`);
  }
  const place = (i, mid) => `.fly-row [data-place="${i}:m:${state.machines.findIndex(m => m.id === mid)}"]`;
  const lastPlaces = () => requests.filter(r => r.path === '/v1/places').at(-1)?.body;

  // Input choices never post until Send, and Stop stays visible with the fold closed.
  state = visualFixture();
  state.input_receivers = ['pc', 'mac'];
  state.inputs = [
    {machine_id: 'pc', id: 'input:usb', name: 'USB Microphone', channels: 1, sample_rate: 48000, level_left: .25, level_right: .25},
    {machine_id: 'pc', id: 'input:line', name: 'Line In', channels: 2, sample_rate: 48000},
  ];
  await go('popover'); await icons();
  await page.locator('[data-inputs]').click();
  const sendInput = page.locator('[data-input-send]');
  assert(await sendInput.isDisabled());
  await page.selectOption('[data-input-choice=source]', 'input:usb');
  assert(await sendInput.isDisabled());
  await page.selectOption('[data-input-choice=target]', JSON.stringify(['mac', 'headphones']));
  assert(!requests.some(r => r.path === '/v1/input'));
  await sendInput.click();
  await page.waitForSelector('[data-input-stop]');
  const inputDelay = page.locator('.input-delay');
  assert.equal(await inputDelay.innerText(), '61 ms');
  const activeInput = state.routes.find(r => r.app_id === 'input:usb');
  Object.assign(activeInput.stats, {delay_ms:24.2, path:'wireguard-cable'});
  await page.waitForFunction(() => document.querySelector('.input-delay')?.textContent === '24 ms');
  assert.match(await inputDelay.getAttribute('title'), /WireGuard cable/);
  const inputWrites = () => requests.filter(r => r.path === '/v1/input').map(r => r.body);
  assert.deepEqual(inputWrites(), [{action: 'send', machine_id: 'pc', input_id: 'input:usb',
    destination_machine_id: 'mac', output_id: 'headphones', profile: 'live'}]);
  await page.locator('[data-inputs]').click(); await page.mouse.move(2, 2);
  await shot('flyout-inputs-dark', '.flyout');
  await page.locator('[data-input-stop]').click();
  await page.waitForSelector('[data-input-stop]', {state: 'detached'});
  assert.deepEqual(inputWrites().at(-1), {action: 'stop', machine_id: 'pc', input_id: 'input:usb'});
  assert.deepEqual(errors, []); checks += 6;
  if (process.env.TRAY_INPUTS_ONLY) { console.log('Input chooser, send and stop: passed'); break run; }

  // ---------------------------------------------------------------- snapshots
  state = visualFixture(); await go('popover'); await icons(); await shot('flyout-two-machines-dark', '.flyout');
  // V13: a click on this PC's Headphones tile, through the recording bridge. The check moves; the tiles stay put.
  await page.locator('.tile[data-default-output]:not(.current)').first().click(); await page.mouse.move(2, 2); await page.waitForTimeout(80);
  assert.deepEqual(defaults, ['headset']); assert.match(await page.locator('.tile.current').innerText(), /Headphones/);
  assert.match(await page.locator('.tile').first().innerText(), /Desk speakers/, 'the clicked tile keeps its place');
  await shot('flyout-output-switched-dark', '.flyout'); defaults.length = 0;
  state = visualFixture(true); await go('popover'); await icons(); await shot('flyout-three-machines-nine-apps-dark', '.flyout');
  await page.locator('[data-outputs]').click(); await page.mouse.move(2, 2); await page.waitForTimeout(80); await icons(); await shot('flyout-outputs-open-dark', '.flyout');
  state = multipleFixture(); await go('popover'); await icons(); await shot('flyout-multiple-places-dark', '.flyout');
  // Everyday states: a machine asleep, a route waiting for it, a muted app, a private app, one problem.
  state = visualFixture(true);
  Object.assign(state.machines[2], {online: false, connected: false});
  state.routes.push({...state.routes[0], id: 'firefox-to-air', app_id: 'firefox', source_machine_id: 'mac', destination_machine_id: 'air', output_id: null, state: 'fallback', effective_machine_id: 'mac', retry_after_ms: 4000});
  state.apps.find(a => a.id === 'firefox' && a.machine_id === 'mac').plays_home = true;
  Object.assign(state.apps.find(a => a.id === 'spotify'), {muted: true});
  state.problems = [{code: 'peer_unavailable', route_id: 'firefox-to-air', machine_id: 'air', message: `${state.machines[2].name} is asleep or offline. Firefox plays on its original output until it is back.`}];
  await go('popover'); await icons(); await shot('flyout-states-dark', '.flyout');
  state = visualFixture(true); await go(); await icons(); await page.waitForTimeout(250); await shot('show-everything-dark');
  await page.locator('.grid [data-monitor-route="music-to-pc"]').hover(); await page.waitForSelector('#hover-card .graph path'); await page.waitForTimeout(150); await shot('hover-card-dark');
  await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2);
  await page.locator('[data-monitor-machine="mac"]').first().hover(); await page.waitForSelector('#hover-card [data-pin]'); await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2);
  await page.locator('[data-monitor-machine="air"]').first().hover(); await page.waitForSelector('#hover-card [data-pin]'); await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2);
  await page.waitForTimeout(1300); await shot('watching-strip-dark');
  state = multipleFixture(); await go(); await icons(); await page.waitForTimeout(200); await shot('show-everything-multiple-places-dark');
  await go('everything', {width: 920, height: 640}); await icons(); await shot('show-everything-smallest-dark');
  state = visualFixture(); await go('settings'); await shot('settings-dark');
  state = JSON.parse(await readFile(join(base, 'tests/fixtures/state.json'), 'utf8')); await go('inspector'); await shot('inspector-dark');
  // V15: the service coming up, then stopped with one Restart (no Start anywhere).
  down = true; serviceRunning = true; await go('popover'); await shot('flyout-starting-dark', '.flyout');
  serviceRunning = false; serviceFailure = PORT_TAKEN; await go('popover'); await page.waitForSelector('[data-restart]'); await shot('flyout-stopped-dark', '.flyout');
  down = false; serviceFailure = null;
  if (process.env.TRAY_SHOTS_ONLY) { console.log(JSON.stringify({snapshots: shots, pageErrors: errors}, null, 2)); assert.deepEqual(errors, []); break run; }

  // ---------------------------------------------------------------- icons never leave an empty slot
  state = visualFixture(); state.apps[0].icon_id = SLOW_ICON; state.apps[2].icon_id = MISSING_ICON; await go('popover');
  const slot = i => page.locator('.fly-row .app-icon').nth(i);
  assert.equal(await emptySlots(), 0); assert.equal(await slot(0).locator('.glyph-tile').isVisible(), true, 'the glyph shows while an icon is on its way'); checks += 2;
  await page.waitForSelector('.fly-row:first-child .app-icon img.ready', {timeout: 5000});
  assert.equal(await slot(0).locator('.glyph-tile').isVisible(), false, 'the arrived icon replaces the glyph');
  assert.equal(await slot(2).locator('img.ready').count(), 0); assert.equal(await slot(2).locator('.glyph-tile').isVisible(), true, 'a missing icon keeps the glyph');
  assert.equal(await emptySlots(), 0); checks += 4;
  state = visualFixture(); state.apps[0].icon_id = BLANK_ICON; await go('popover');
  await page.waitForSelector('.fly-row:first-child .app-icon img.ready');
  await assert.rejects(paintedSlots(), /icon slots that paint nothing: Music/, 'the pixel check catches a slot that paints nothing'); checks++;

  // ---------------------------------------------------------------- flyout behaviour
  history.length = 0; requests.length = 0;
  state = visualFixture(); await go('popover'); await page.waitForTimeout(1100);
  assert.equal(await page.locator('.fly-row').count(), 6);
  assert.equal(await page.locator('.fly-row .tag').count(), 2, 'tags only on the duplicate Firefox rows');
  assert.equal(await page.locator('.fly-cols .col').first().innerText(), 'This PC');
  assert.equal(await page.locator('.fly-row .place.home').count(), 4);
  assert.equal(await page.locator('.fly-row .place.away').count(), 2);
  assert.equal(await page.locator('.tile').count(), 4, 'four outputs sit in one row; the virtual one stays hidden');
  assert.equal(history.length, 0, 'the flyout never asks for history');
  checks += 7;
  await page.locator(place(0, 'mac')).click(); await page.waitForTimeout(120);
  assert.deepEqual(lastPlaces(), {machine_id: 'mac', app_id: 'music', home: true, destinations: [], profile: null}); checks++;
  await page.locator(place(0, 'pc')).click(); await page.waitForTimeout(120);
  assert.equal(state.apps[0].plays_home, false); assert.equal(state.routes.filter(r => r.app_id === 'music').length, 1); checks += 2;
  assert.equal(await page.locator(place(3, 'pc')).isDisabled(), true, 'a private app cannot leave its machine'); checks++;
  // No focus ring after a click (V11); Tab brings it back.
  await page.locator(place(1, 'pc')).click(); await page.waitForTimeout(120);
  assert.equal(await page.evaluate(() => document.body.classList.contains('tabbing')), false);
  assert.equal(await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle), 'none'); checks += 2;
  await page.locator('[data-volume="0"]').fill('0.42'); await page.locator('[data-volume="0"]').dispatchEvent('change'); await page.waitForTimeout(120);
  assert.equal(state.apps[0].volume, .42); checks++;
  // Polling may reorder the inventory while a slider is held: the held slider keeps its app.
  const slider = page.locator('[data-volume="0"]'), box = await slider.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2); await page.mouse.down();
  state.apps.reverse(); state.revision++; await page.waitForTimeout(2200);
  await slider.evaluate(el => { el.value = '0.31'; el.dispatchEvent(new Event('change', {bubbles: true})); }); await page.mouse.up(); await page.waitForTimeout(120);
  assert.equal(requests.filter(r => r.path === '/v1/app').at(-1).body.app_id, 'music'); checks++;
  // A slider that only keeps focus doesn't freeze the inventory.
  state.apps.push({...state.apps.find(a => a.id === 'spotify'), id: 'vlc', name: 'VLC media player', icon_id: null}); state.revision++;
  await page.waitForFunction(() => document.body.innerText.includes('VLC media player'), null, {timeout: 6000}); checks++;

  state = visualFixture(true); await go('popover');
  assert.equal(await page.locator('.fly-row').count(), 9);
  assert(await page.locator('.fly-rows').evaluate(el => el.scrollHeight > el.clientHeight), 'more than six rows scroll');
  assert(await page.locator('.fly-rows').evaluate(el => el.clientHeight <= 6 * 49 + 1));
  assert.equal(await page.locator('.tile').count(), 0, 'six outputs fold into one line');
  await page.locator('[data-outputs]').click(); assert.equal(await page.locator('.tile').count(), 6); checks += 5;

  // More than one place: pills add and remove; removing the last brings the app home.
  state = visualFixture(true); state.settings.allow_multiple_places = true; state.apps[0].plays_home = true; await go('popover');
  assert.match(await page.locator('.fly-cols .mode').innerText(), /More than one output per app is on/);
  await page.locator(place(0, 'air')).click(); await page.waitForTimeout(120);
  assert.equal(state.routes.filter(r => r.app_id === 'music').length, 2); assert.equal(state.apps[0].plays_home, true);
  await page.locator(place(0, 'mac')).click(); await page.waitForTimeout(120); assert.equal(state.apps[0].plays_home, false);
  await page.locator(place(0, 'pc')).click(); await page.waitForTimeout(120);
  await page.locator(place(0, 'air')).click(); await page.waitForTimeout(120);
  assert.equal(state.apps[0].plays_home, true); assert.equal(state.routes.filter(r => r.app_id === 'music').length, 0); checks += 6;

  // ---------------------------------------------------------------- this PC's output (V13)
  state = visualFixture(); await go('popover'); defaults.length = 0;
  assert.equal(await page.locator('button.tile[data-default-output]').count(), 2, "only this PC's tiles are buttons");
  assert.equal(await page.locator('article.tile').count(), 2, "the Mac's tiles only show");
  assert.equal(await page.locator('.tile.current .check').count(), 1);
  await page.locator('.tile.current').click(); await page.waitForTimeout(120);
  assert.deepEqual(defaults, [], 'the current default sends nothing'); checks += 4;
  refuseDefault = 'Windows didn’t switch this PC’s output.';
  await page.locator('.tile[data-default-output]:not(.current)').click(); await page.waitForSelector('#notice:not([hidden])');
  assert.match(await page.locator('#notice').innerText(), /didn’t switch/); assert.match(await page.locator('.tile.current').innerText(), /Desk speakers/, 'a refusal leaves the mark');
  refuseDefault = null; defaults.length = 0; checks += 2;
  state = visualFixture(true); await go(); const heads = await page.locator('.grid .out-head').allInnerTexts();
  assert.equal(await page.locator('.grid button.out-head').count(), 2, "only this PC's headers are buttons");
  await page.locator('.grid button.out-head:not(.current)').click(); await page.waitForTimeout(120);
  assert.deepEqual(defaults, ['headset']); assert.match(await page.locator('.grid .out-head.current').innerText(), /Headphones/);
  assert.deepEqual(await page.locator('.grid .out-head').allInnerTexts(), heads, 'columns keep their order');
  await page.waitForTimeout(2200); assert.match(await page.locator('.grid .out-head.current').innerText(), /Headphones/, 'the service confirms the mark');
  checks += 5; defaults.length = 0;

  // ---------------------------------------------------------------- plain words (V16), marks and colours (V18)
  const BANNED = /\b(home|here|places?|devices?|machines?)\b/i;
  for (const [fixture, where] of [[visualFixture, 'popover'], [() => visualFixture(true), 'everything'], [multipleFixture, 'everything'], [visualFixture, 'settings']]) {
    state = fixture(); await go(where);
    const words = await page.evaluate(() => [document.body.innerText, ...[...document.querySelectorAll('[title],[aria-label]')].flatMap(el => [el.title, el.getAttribute('aria-label')])].join('\n'));
    assert(!BANNED.test(words), `${where} says "${words.match(BANNED)?.[0]}"`); checks++;
  }
  state = visualFixture(true); await go();
  assert.equal(await page.locator('.grid .temp').count(), 1, 'one quiet mark, beside the unbundled process'); assert.equal(await page.locator('.grid .names strong').filter({hasText: 'sample-audio'}).count(), 1);
  assert.match(await page.locator('[data-home]').innerText(), /Back to AirPods Pro/); checks += 3;
  // This PC is purple even when an earlier version stored another colour for it; a machine whose
  // platform isn't known yet has no colour of its own and isn't stored.
  await page.evaluate(() => localStorage.setItem('machineColors', JSON.stringify({pc: 'orange', mac: 'purple'})));
  state = visualFixture(); state.machines.push({...state.machines[1], id: 'new', name: 'New computer', platform: 'unknown'}); await go('popover');
  const colors = await page.evaluate(() => Object.fromEntries([...document.querySelectorAll('.fly-cols .col')].map(el => [el.innerText.trim(), el.style.getPropertyValue('--m')])));
  assert.equal(colors['This PC'], '#9b6cf0'); assert.equal(colors['Mac mini'], '#4b8ff0'); assert.equal(colors['New computer'], '#8a8a8a');
  assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('machineColors'))), {pc: 'purple', mac: 'blue'}); checks += 4;
  // V17: Open at login is off by default; the switch goes through the recording bridge only.
  state = visualFixture(); loginOn = false; logins.length = 0; await go('settings');
  const login = page.locator('[role=switch][data-login]');
  assert.equal(await login.getAttribute('aria-checked'), 'false');
  await login.click(); await page.waitForFunction(() => document.querySelector('[data-login]')?.getAttribute('aria-checked') === 'true');
  await page.locator('[role=switch][data-login]').click(); await page.waitForFunction(() => document.querySelector('[data-login]')?.getAttribute('aria-checked') === 'false');
  assert.deepEqual(logins, [true, false]); checks += 2;

  // ---------------------------------------------------------------- Show everything
  state = visualFixture(true); await go();
  assert.equal(await page.locator('.grid tr.app').count(), 9);
  assert.equal(await page.locator('.grid .out-head').count(), 6);
  assert.equal(await page.locator('.grid .tag').count(), 2);
  assert.equal(await page.locator('[data-meter="app:0"] i').count(), 2, 'stereo meter per app');
  assert.equal(await page.locator('.grid-scroll').evaluate(el => el.scrollHeight <= el.clientHeight), true, 'three machines and nine apps fit without scrolling');
  assert.equal(await page.locator('html').evaluate(el => el.scrollWidth <= innerWidth), true);
  checks += 6;
  // Delay labels come only from State's profiles.
  assert.deepEqual(await page.locator('.segmented button').allTextContents(), ['500 ms', '100 ms', '25 ms']);
  await page.locator('.segmented [data-profile="watch"]').click(); await page.waitForTimeout(120); assert.equal(state.apps[0].profile, 'watch'); checks += 2;
  // A specific non-home output on the app's own machine is a valid place.
  await page.locator(`.grid [data-place="0:o:${state.outputs.findIndex(o => o.machine_id === 'mac' && o.id === 'headphones')}"]`).click(); await page.waitForTimeout(120);
  assert.equal(lastPlaces().destinations[0].output_id, 'headphones'); checks++;
  // Bring home from the bottom strip.
  await page.locator('[data-home="0"]').click(); await page.waitForTimeout(120); assert.deepEqual(lastPlaces(), {machine_id: 'mac', app_id: 'music', home: true, destinations: [], profile: null}); checks++;

  // ---------------------------------------------------------------- graphs
  state = visualFixture(true); await go(); history.length = 0;
  await page.locator('.grid [data-monitor-route="music-to-pc"]').hover(); await page.waitForSelector('#hover-card .graph path');
  const before = history.length; await page.waitForTimeout(2100);
  assert(history.length > before, 'an open card takes one point a second'); assert(history.some(q => q.since_t_ms)); assert.equal(await page.locator('#hover-card .graph svg path').count(), 1, 'one static line'); checks += 3;
  await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2); await page.waitForTimeout(250);
  assert.equal(await page.locator('.watching .card').count(), 1); checks++;
  for (const id of ['mac', 'air']) { await page.locator(`[data-monitor-machine="${id}"]`).first().hover(); await page.waitForSelector('#hover-card [data-pin]'); await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2); }
  await page.locator('.grid [data-monitor-route="steam-to-mac"]').hover(); await page.waitForSelector('#hover-card [data-pin]'); await page.locator('#hover-card [data-pin]').click(); await page.mouse.move(2, 2);
  assert.equal(await page.locator('.watching .card').count(), 4);
  await page.locator('.grid [data-monitor-route="music-to-pc"]').hover(); await page.waitForSelector('#hover-card [data-pin]');
  assert.equal(await page.locator('#hover-card [data-pin]').isDisabled(), true, 'at most four pinned cards'); checks += 2;
  await page.mouse.move(2, 2); await page.waitForTimeout(250); await page.locator('[data-unpin]').first().click(); await page.waitForTimeout(1100);
  assert.equal(await page.locator('.watching .card').count(), 3); checks++;
  assert.equal(await page.locator('[data-monitor-machine="pc"]').count(), 0, 'this machine has no ping card'); checks++;
  // Leaving the grid stops every history request, pinned cards included.
  await page.locator('[data-view="settings"]').click(); await page.waitForSelector('.settings'); await page.waitForTimeout(200);
  const stopped = history.length; await page.waitForTimeout(1250); assert.equal(history.length, stopped); checks++;
  await page.locator('[role=switch][data-multiple]').click(); await page.waitForTimeout(120);
  assert.equal(state.settings.allow_multiple_places, true); assert.match(await page.locator('.setting').first().innerText(), /echo/); checks += 2;

  // ---------------------------------------------------------------- limits and older services
  state = visualFixture(); for (let i = 0; i < 4; i++) state.machines.push({...state.machines[1], id: `extra${i}`, name: `Machine ${i}`});
  await go('popover'); assert.equal(await page.locator('.fly-cols .col').count(), 4); assert.match(await page.locator('.more').innerText(), /2 more computers/); checks += 2;
  // An older service omits the new fields: no delay choice, no places switch, nothing undefined.
  state = JSON.parse(await readFile(join(base, 'tests/fixtures/state.json'), 'utf8')); await go();
  assert.equal(await page.locator('.segmented').count(), 0); assert.equal(await page.locator('[data-multiple]').count(), 0);
  assert(!/undefined|NaN|null/.test(await page.locator('body').innerText())); checks += 3;
  await go('popover'); assert(!/undefined|NaN|null/.test(await page.locator('body').innerText()));
  const own = state.apps.findIndex(a => a.id === 'test:music' && a.machine_id === 'surface-source');
  await page.locator(`.fly-row [data-place="${own}:m:0"]`).click(); await page.waitForTimeout(150);
  assert.equal(requests.filter(r => r.method === 'POST').at(-1).path, '/v1/unroute', 'without /places the tray moves with /unroute and /route'); checks += 2;
  state = visualFixture(); state.profiles[0].ceiling_ms = 650; await go(); assert.match(await page.locator('.segmented').innerText(), /650 ms/); checks++;
  // Problems: each once, by app name, only when actionable.
  state.problems = [{code: 'route_failed', route_id: state.routes[0].id, message: 'Destination unavailable.'}];
  state.routes[0].problems = [{code: 'route_failed', message: 'Destination unavailable.'}, {code: 'not_bit_exact', message: 'Normal conversion.'}]; state.revision++;
  await go(); assert.equal(await page.locator('.infobar p').count(), 1); assert.match(await page.locator('.infobar').innerText(), /Music: Destination unavailable/); checks += 2;
  state = visualFixture(); state.apps.push({...state.apps[0], id: 'audio-routed', name: 'audio-routed'}); await go(); assert.equal(await page.locator('.grid tr.app').count(), 6); checks++;
  state = visualFixture(); state.apps[0].name = '<img src=x onerror="window.injected=true">'; await go();
  assert.equal(await page.evaluate(() => window.injected), undefined); assert.match(await page.locator('body').innerText(), /<img/); checks += 2;
  state = visualFixture(); reject = 'Music is private and must stay at home.'; await go('popover'); await page.locator(place(0, 'mac')).click();
  await page.waitForSelector('#notice:not([hidden])'); assert.match(await page.locator('#notice').innerText(), /Music is private/); reject = null; checks++;
  // V15: no Start anywhere. While the tray's own service comes up the flyout is quiet; once it
  // has stopped, one Restart. Losing a running service reads as starting again, not stopped.
  down = true; serviceRunning = true; await go('popover');
  assert.match(await page.locator('.status').innerText(), /Starting/); assert.equal(await page.locator('.down button').count(), 0);
  assert.equal(await page.locator('[data-bring]').isDisabled(), true); checks += 3;
  serviceRunning = false; serviceFailure = PORT_TAKEN; await page.waitForSelector('[data-restart]', {timeout: 5000});
  assert.match(await page.locator('.down').innerText(), /Sound service stopped[\s\S]*another program is using a port/);
  assert.equal(await page.locator('.down button').count(), 1); assert.match(await page.locator('.status').innerText(), /stopped/);
  assert(!/Start sound service|Try again/.test(await page.locator('body').innerText())); checks += 4;
  await page.locator('[data-restart]').click(); await page.waitForSelector('.fly-row'); assert.equal(starts, 1); checks++;
  down = true; await page.waitForSelector('.down.starting', {timeout: 5000}); assert.equal(await page.locator('.down button').count(), 0); checks++;
  serviceRunning = false; await go(); assert.equal(await page.locator('.window [data-restart]').count(), 1, 'the window offers the same Restart'); checks++;
  down = false;
  state = visualFixture(); await go(); await page.locator('[data-bring]').click(); await page.waitForSelector('#notice:not([hidden])');
  assert.equal(requests.filter(r => r.path === '/v1/bring-here').length, 1); checks++;
  // Pointer focus has no ring; keyboard navigation gets one.
  await page.keyboard.press('Tab'); assert.equal(await page.locator('body').evaluate(el => el.classList.contains('tabbing')), true);
  assert.notEqual(await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle), 'none');
  await page.mouse.click(2, 2); assert.equal(await page.locator('body').evaluate(el => el.classList.contains('tabbing')), false); checks += 3;

  assert.deepEqual(errors, []); assert(levelReads > 0);
  const result = {checks, snapshots: shots, requests: requests.length, historyReads: history.length, levelReads, browser: await browser.version(), pageErrors: errors, audio: 'Only isolated fixtures, muted headless browser; no daemon, capture or output started.'};
  await writeFile(join(base, 'test-results/ui.json'), JSON.stringify(result, null, 2));
  console.log(JSON.stringify(result, null, 2));
  }
} finally { await browser?.close(); await new Promise(r => server.close(r)); }
