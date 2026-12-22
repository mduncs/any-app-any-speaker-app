// Hidden windows sleep (src/sleep.rs). Run by sleep-check.ps1 against a tray in a non-interactive
// session, so nothing shows on anyone's screen. Phases: "hidden" reads both pages at launch,
// "show" opens Settings in the main window and checks it draws, "after" checks it slept again.
import {chromium} from 'playwright-core';
const [port, phase, shot] = [Number(process.argv[2]), process.argv[3], process.argv[4]];
const browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, {timeout: 20000});
const pages = browser.contexts().flatMap(c => c.pages()).filter(p => p.url().includes('index.html'));
const within = (ms, work) => Promise.race([work, new Promise(r => setTimeout(() => r('no answer (suspended)'), ms))]);
const read = page => within(3000, page.evaluate(() => ({
  view: location.hash, visibility: document.visibilityState,
  drawn: !document.querySelector('.loading'), text: document.body.innerText.slice(0, 80).replace(/\s+/g, ' ')})));
const main = pages.find(p => p.url().includes('everything')) ?? pages[0];
const out = {phase, pages: pages.length};
if (phase === 'hidden') {
  for (const page of pages) await page.waitForFunction(() => !document.querySelector('.loading'), null, {timeout: 15000}).catch(() => {});
  out.read = await Promise.all(pages.map(read));
} else if (phase === 'show') {
  await within(5000, main.evaluate(() => window.__TAURI__.core.invoke('open_view', {view: 'settings'})));
  await new Promise(r => setTimeout(r, 1500));
  out.read = await read(main);
  if (shot) out.shot = await within(5000, main.screenshot({path: shot}).then(() => shot, e => `no screenshot: ${e.message.split('\n')[0]}`));
} else {
  await new Promise(r => setTimeout(r, 1500));
  out.read = await read(main);
}
console.log(JSON.stringify(out));
await browser.close().catch(() => {});
process.exit(0);
