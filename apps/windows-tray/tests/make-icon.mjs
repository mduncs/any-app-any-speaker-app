// Draws the product glyph (one jack plug and its cable, from web/glyphs.js) into the
// tray and window icons. Original artwork; rasterised by the same headless Chrome the
// UI tests use (TRAY_TEST_BROWSER), so no image library or download is needed.
//   icons/tray.rgba  32 x 32 straight RGBA, white glyph on transparent (the tray icon)
//   icons/icon.png   32 x 32 window icon: the glyph on a dark rounded tile
//   icons/icon.ico   16, 24, 32, 48 and 256 px of the window icon
import {mkdir, writeFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import {chromium} from 'playwright-core';
import {brandPaths, brandCable, brandTurn} from '../web/glyphs.js';

const destination = new URL('../icons/', import.meta.url);
await mkdir(destination, {recursive: true});
const browser = await chromium.launch({
  executablePath: process.env.TRAY_TEST_BROWSER ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true,
  args: ['--no-first-run', '--disable-background-networking', '--mute-audio', '--disable-features=MacAppCodeSignClone'],
});
try {
  const page = await browser.newPage();
  const draw = (size, tile) => page.evaluate(async ({size, tile, paths, cable, turn}) => {
    const c = document.createElement('canvas'); c.width = c.height = size;
    const x = c.getContext('2d', {willReadFrequently: true}); // software: a first GPU canvas can read back blank on Windows
    if (tile) {
      const g = x.createLinearGradient(0, 0, 0, size); g.addColorStop(0, '#3a3a3a'); g.addColorStop(1, '#262626');
      x.fillStyle = g; x.beginPath(); x.roundRect(size * .03, size * .03, size * .94, size * .94, size * .22); x.fill();
      x.strokeStyle = 'rgba(255,255,255,.12)'; x.lineWidth = Math.max(1, size / 64); x.stroke();
    }
    const scale = tile ? size * .72 / 32 : size / 32, offset = tile ? size * .14 : 0;
    x.save(); x.translate(offset, offset); x.scale(scale, scale); x.translate(16, 16); x.rotate(turn * Math.PI / 180); x.translate(-16, -16);
    x.fillStyle = x.strokeStyle = tile ? '#ececec' : '#ffffff';
    for (const d of paths) x.fill(new Path2D(d));
    x.lineWidth = 3.2; x.lineCap = 'round'; x.lineJoin = 'round'; x.stroke(new Path2D(cable));
    x.restore();
    const png = [...atob(c.toDataURL('image/png').split(',')[1])].map(ch => ch.charCodeAt(0));
    return {png, rgba: [...x.getImageData(0, 0, size, size).data]};
  }, {size, tile, paths: brandPaths, cable: brandCable, turn: brandTurn});

  const tray = await draw(32, false);
  await writeFile(new URL('tray.rgba', destination), Buffer.from(tray.rgba));
  // Review aid: the tray bitmap as Windows shows it at 100%, 150% and 200% on a dark
  // taskbar, magnified 4x without smoothing so the pixels can be judged.
  const preview = await page.evaluate(async png => {
    const img = new Image(); img.src = `data:image/png;base64,${btoa(String.fromCharCode(...png))}`; await img.decode();
    const sizes = [16, 24, 32], small = document.createElement('canvas'); small.width = 96; small.height = 40;
    const s = small.getContext('2d'); s.fillStyle = '#1c1c1c'; s.fillRect(0, 0, 96, 40); s.imageSmoothingQuality = 'high';
    let x = 8; for (const n of sizes) { s.drawImage(img, x, (40 - n) / 2, n, n); x += n + 8; }
    const big = document.createElement('canvas'); big.width = 384; big.height = 160;
    const b = big.getContext('2d'); b.imageSmoothingEnabled = false; b.drawImage(small, 0, 0, 384, 160);
    return [...atob(big.toDataURL('image/png').split(',')[1])].map(ch => ch.charCodeAt(0));
  }, tray.png);
  await writeFile(new URL('../snapshots/tray-icon-dark.png', import.meta.url), Buffer.from(preview));
  const sizes = [16, 24, 32, 48, 256], images = [];
  for (const size of sizes) images.push(Buffer.from((await draw(size, true)).png));
  await writeFile(new URL('icon.png', destination), images[2]);
  const header = Buffer.alloc(6 + sizes.length * 16);
  header.writeUInt16LE(1, 2); header.writeUInt16LE(sizes.length, 4);
  let offset = header.length;
  images.forEach((data, i) => {
    const entry = 6 + i * 16, size = sizes[i];
    header[entry] = header[entry + 1] = size === 256 ? 0 : size;
    header.writeUInt16LE(1, entry + 4); header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(data.length, entry + 8); header.writeUInt32LE(offset, entry + 12); offset += data.length;
  });
  await writeFile(new URL('icon.ico', destination), Buffer.concat([header, ...images]));
  console.log(`Drew the jack-plug icons into ${fileURLToPath(destination)}`);
} finally { await browser.close(); }
