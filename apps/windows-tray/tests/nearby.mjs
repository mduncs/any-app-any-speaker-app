// Synthetic pairing only. Playwright intercepts every request; the download
// button calls a recorder, never a browser, daemon, discovery or audio service.
import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {chromium} from 'playwright-core';
import {fixture} from './fixture.mjs';

const web = fileURLToPath(new URL('../web/', import.meta.url));
const shots = process.env.TRAY_SETUP_SHOTS;
if (process.env.TRAY_SHOTS_ONLY === '1' && !shots) process.exit(0);
if (shots) await mkdir(shots, {recursive: true});
const browser = await chromium.launch({
  executablePath: process.env.TRAY_TEST_BROWSER ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe',
  headless: true,
  args: ['--no-first-run', '--disable-background-networking', '--mute-audio', '--disable-features=MacAppCodeSignClone'],
});
try {
  const page = await browser.newPage({viewport: {width: 920, height: 640}});
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'https://tray.test' || !/^\/[a-z]+\.(html|css|js)$/.test(url.pathname)) return route.abort();
    return route.fulfill({path: join(web, url.pathname.slice(1))});
  });
  const initial = fixture();
  initial.machines = initial.machines.filter(m => m.is_self);
  initial.apps = initial.apps.filter(a => a.machine_id === initial.this_machine_id);
  initial.outputs = initial.outputs.filter(o => o.machine_id === initial.this_machine_id);
  initial.routes = [];
  initial.nearby = {phase: 'off', paired: false, available: true, tailscale: false, code: null, peer: null, message: ''};
  await page.addInitScript(state => {
    window.test = {state, actions: [], downloads: 0};
    window.__TEST_INVOKE__ = async (command, {action, body} = {}) => {
      if (command === 'open_tailscale_download') { window.test.downloads++; return; }
      if (command !== 'api_request') return null;
      if (action === 'nearby') {
        const n = state.nearby;
        window.test.actions.push(body.action);
        if (body.action === 'approve' && (n.phase !== 'confirm' || body.code !== n.code)) throw Error('Wrong approval');
        if (body.action === 'forget') n.paired = false;
        if (!n.paired && body.action !== 'approve') { n.code = null; n.peer = null; }
        n.phase = {start: 'searching', approve: 'waiting', cancel: 'off', resume: 'reconnecting', forget: 'off'}[body.action];
      }
      return structuredClone(state);
    };
    if (location.search === '?second-launch') {
      window.__TAURI__ = {
        core: {invoke: window.__TEST_INVOKE__},
        event: {listen: async (name, f) => { window.test[name] = f; }}
      };
    }
  }, initial);
  await page.clock.install();
  const advance = async (changes, revision = false) => {
    await page.evaluate(({changes, revision}) => {
      Object.assign(window.test.state.nearby, changes);
      if (revision) window.test.state.revision++;
    }, {changes, revision});
    await page.clock.fastForward(2100);
  };
  const capture = async name => { if (shots) await page.screenshot({path: join(shots, name + '.png')}); };
  const local = page.locator('[data-local]');
  const click = action => page.click(`[data-nearby="${action}"]`);
  const actions = () => page.evaluate(() => window.test.actions);

  // Tray entry, initial instructions and no activity until a deliberate click.
  await page.goto('https://tray.test/index.html#view=popover');
  await page.setViewportSize({width: 600, height: 640});
  await page.getByRole('button', {name: 'Add a computer'}).waitFor();
  await capture('add-computer');
  await page.getByRole('button', {name: 'Add a computer'}).click();
  await page.setViewportSize({width: 920, height: 640});
  await page.waitForSelector('[data-nearby=start]');
  assert.match(await local.innerText(), /No account or internet/);
  assert.deepEqual(await actions(), []);
  await capture('setup');
  await page.evaluate(() => { window.kept = document.querySelector('[data-master]'); });
  await click('start');
  await advance({phase: 'confirm', code: '1234567', peer: '<img src=x>'});
  assert.equal(await local.locator('img, [data-nearby=approve]').count(), 0);
  await click('cancel');

  // The same inventory revision can go from searching to confirming. A later
  // revision during compare must not replace the controls or the rest of Settings.
  await click('start');
  await advance({phase: 'confirm', code: '00123456', peer: 'Studio Mac'});
  await page.waitForSelector('[data-nearby=approve]');
  assert.equal(await page.locator('.pair-code').innerText(), '0012 3456');
  await page.evaluate(() => { window.approve = document.querySelector('[data-nearby=approve]'); });
  await advance({}, true);
  await page.keyboard.press('Enter');
  assert.deepEqual(await actions(), ['start', 'cancel', 'start']);
  assert(await page.evaluate(() => window.kept.isConnected && window.approve.isConnected));
  await capture('compare');
  await click('approve');
  assert.match(await local.innerText(), /Waiting for Studio Mac/);
  assert.equal(await local.locator('[data-nearby=approve]').count(), 0);
  await advance({phase: 'connected', code: null, paired: true});
  assert.match(await local.innerText(), /Connected to Studio Mac/);
  assert.equal(await page.locator('.pair-code').count(), 0);
  await capture('connected');
  await click('cancel');
  await click('resume');
  assert.match(await local.innerText(), /Reconnecting/);
  await page.click('[data-forget]');
  await page.click('[data-keep]');
  await page.click('[data-forget]');
  await click('forget');
  assert.deepEqual(await actions(), ['start', 'cancel', 'start', 'approve', 'cancel', 'resume', 'forget']);

  // Missing helper never blocks remote setup. The fixed download command is
  // only invoked by a real click and disappears on successful sign-in.
  await advance({available: false});
  assert.match(await local.innerText(), /Reinstall/);
  assert.equal(await page.locator('[data-nearby=start]').count(), 0);
  assert.equal(await page.evaluate(() => window.test.downloads), 0);
  await page.click('[data-tailscale]');
  assert.equal(await page.evaluate(() => window.test.downloads), 1);
  await advance({tailscale: true});
  assert.equal(await page.locator('[data-tailscale]').count(), 0);
  assert.match(await page.locator('[data-remote]').innerText(), /Signed in/);
  // Starting from the Start menu also opens a collapsed setup in an
  // already-running tray. It must never start pairing on its own.
  await page.goto('https://tray.test/index.html?second-launch#view=settings');
  await page.waitForSelector('[data-nearby=start]');
  await page.evaluate(() => {
    document.querySelector('.computers').open = false;
    window.test['open-view']({payload: 'setup'});
  });
  await page.waitForSelector('[data-nearby=start]');
  assert.deepEqual(await actions(), []);
  assert.deepEqual(errors, []);
  console.log('Nearby: tray entry, explicit approval, live status, saved pairing and Tailscale fallback passed (synthetic).');
} finally {
  await browser.close();
}
