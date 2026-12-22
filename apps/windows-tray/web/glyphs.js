// Original line glyphs on a 24-unit grid, drawn for Fluent's 1.5 px stroke weight.
// No icon fonts or external artwork. Colour comes from `currentColor`.

function gearPath() {
  // Eight rounded teeth around a ring, generated so the spacing stays exact.
  const points = [];
  for (let i = 0; i < 8; i++) {
    const a = (i * 45 * Math.PI) / 180, at = (r, d) => [12 + r * Math.cos(a + (d * Math.PI) / 180), 12 + r * Math.sin(a + (d * Math.PI) / 180)];
    points.push(at(7.4, -15), at(9.6, -8.5), at(9.6, 8.5), at(7.4, 15));
  }
  const p = points.map(([x, y], i) => `${i ? 'L' : 'M'}${x.toFixed(2)} ${y.toFixed(2)}`).join('');
  return `${p}Z M12 8.9a3.1 3.1 0 1 1 0 6.2a3.1 3.1 0 0 1 0-6.2z`;
}

export const paths = {
  mic: 'M8 6a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0z M5 11v1a7 7 0 0 0 14 0v-1 M12 19v3 M9 22h6',
  volume: 'M4.5 9.25h2.75L11.5 5.5v13l-4.25-3.75H4.5a1 1 0 0 1-1-1v-3.5a1 1 0 0 1 1-1z M15 9.5a3.6 3.6 0 0 1 0 5 M17.6 7a7.2 7.2 0 0 1 0 10',
  mute: 'M4.5 9.25h2.75L11.5 5.5v13l-4.25-3.75H4.5a1 1 0 0 1-1-1v-3.5a1 1 0 0 1 1-1z M15.5 9.75l4.5 4.5 M20 9.75l-4.5 4.5',
  gear: gearPath(),
  open: 'M10 4.75H6.25a1.5 1.5 0 0 0-1.5 1.5v11.5a1.5 1.5 0 0 0 1.5 1.5h11.5a1.5 1.5 0 0 0 1.5-1.5V14 M13.5 4.75h5.75v5.75 M19 5l-7.5 7.5',
  search: 'M10.5 4.25a6.25 6.25 0 1 1 0 12.5a6.25 6.25 0 0 1 0-12.5z M15.25 15.25 19.75 19.75',
  speaker: 'M7.25 3.25h9.5a1.5 1.5 0 0 1 1.5 1.5v14.5a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5V4.75a1.5 1.5 0 0 1 1.5-1.5z M12 10.75a3.4 3.4 0 1 1 0 6.8a3.4 3.4 0 0 1 0-6.8z M12 6.5v.01',
  headphones: 'M4.25 15.5V12a7.75 7.75 0 0 1 15.5 0v3.5 M4.25 14.25h2.5a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-1a1.5 1.5 0 0 1-1.5-1.5z M19.75 14.25h-2.5a1 1 0 0 0-1 1v4a1 1 0 0 0 1 1h1a1.5 1.5 0 0 0 1.5-1.5z',
  laptop: 'M5.25 6.5a1.5 1.5 0 0 1 1.5-1.5h10.5a1.5 1.5 0 0 1 1.5 1.5V15H5.25z M3 18.5h18',
  monitor: 'M4.5 4.25h15a1.5 1.5 0 0 1 1.5 1.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 14.75v-9a1.5 1.5 0 0 1 1.5-1.5z M8.75 20h6.5 M12 16.25V20',
  graph: 'M4 19.25h16 M5 15l4-4.75 3.5 3 6.5-7',
  close: 'M6.5 6.5l11 11 M17.5 6.5l-11 11',
  check: 'M5.25 12.5l4.25 4.25 9.25-9.5',
  clock: 'M12 4.25a7.75 7.75 0 1 1 0 15.5a7.75 7.75 0 0 1 0-15.5z M12 7.75V12l2.75 1.75',
  chevron: 'M6.5 9.5 12 15l5.5-5.5',
  back: 'M19 12H5.5 M11 6l-6 6 6 6',
  home: 'M4.25 10.75 12 4.5l7.75 6.25 M6.25 9.25v9.25a1 1 0 0 0 1 1H10v-5.25h4v5.25h2.75a1 1 0 0 0 1-1V9.25',
  warning: 'M10.7 4.75a1.5 1.5 0 0 1 2.6 0l7.25 12.75a1.5 1.5 0 0 1-1.3 2.25H4.75a1.5 1.5 0 0 1-1.3-2.25z M12 9.5v4 M12 16.6v.01',
  places: 'M6.75 4.75h10.5a2.5 2.5 0 0 1 0 5H6.75a2.5 2.5 0 0 1 0-5z M6.75 14.25h10.5a2.5 2.5 0 0 1 0 5H6.75a2.5 2.5 0 0 1 0-5z',
  lock: 'M7.75 10.75V8a4.25 4.25 0 0 1 8.5 0v2.75 M6.75 10.75h10.5a1 1 0 0 1 1 1v7.5a1 1 0 0 1-1 1H6.75a1 1 0 0 1-1-1v-7.5a1 1 0 0 1 1-1z',
  music: 'M9 17.75V6.25l10-2v11.5 M9 17.75a2.5 2.5 0 1 1-5 0a2.5 2.5 0 0 1 5 0z M19 15.75a2.5 2.5 0 1 1-5 0a2.5 2.5 0 0 1 5 0z M9 9.5l10-2',
  browser: 'M12 3.25a8.75 8.75 0 1 1 0 17.5a8.75 8.75 0 0 1 0-17.5z M3.5 12h17 M12 3.25c-2.4 2.4-3.5 5.3-3.5 8.75s1.1 6.35 3.5 8.75 M12 3.25c2.4 2.4 3.5 5.3 3.5 8.75s-1.1 6.35-3.5 8.75',
  game: 'M7.75 7h8.5A4.75 4.75 0 0 1 21 11.75v2a3.25 3.25 0 0 1-5.75 2.1L14 14.5h-4l-1.25 1.35A3.25 3.25 0 0 1 3 13.75v-2A4.75 4.75 0 0 1 7.75 7z M7.75 9.75v3.25 M6.1 11.4h3.3 M15.5 10.4v.01 M17.25 12.4v.01',
  call: 'M6.6 3.75h2.1l1.4 3.9-2.1 1.3a10.4 10.4 0 0 0 5.1 5.1l1.3-2.1 3.85 1.4v2.1a2.3 2.3 0 0 1-2.5 2.3A13.6 13.6 0 0 1 4.3 6.25a2.3 2.3 0 0 1 2.3-2.5z',
  video: 'M4.75 5.25h14.5a1.5 1.5 0 0 1 1.5 1.5v10.5a1.5 1.5 0 0 1-1.5 1.5H4.75a1.5 1.5 0 0 1-1.5-1.5V6.75a1.5 1.5 0 0 1 1.5-1.5z M10.25 9.25v5.5l4.5-2.75z',
  podcast: 'M12 3.5a3 3 0 0 1 3 3v4.75a3 3 0 0 1-6 0V6.5a3 3 0 0 1 3-3z M6.25 11a5.75 5.75 0 0 0 11.5 0 M12 16.75v3.75',
  app: 'M5.25 4.25h13.5a1 1 0 0 1 1 1v13.5a1 1 0 0 1-1 1H5.25a1 1 0 0 1-1-1V5.25a1 1 0 0 1 1-1z M4.25 8.25h15.5',
};

export function glyph(name, cls = '') {
  return `<svg class="glyph ${cls}" aria-hidden="true" viewBox="0 0 24 24"><path d="${paths[name] ?? paths.app}"/></svg>`;
}

// The product glyph: one jack plug and its cable, filled so it survives 16 px.
// Drawn upright on a 32-unit grid, then turned 45 degrees so the tip points up and right.
export const brandPaths = [
  'M14.1 3.4a1.9 1.9 0 0 1 3.8 0V6.6h-3.8z',
  'M12.9 7.8h6.2V11h-6.2z',
  'M12.6 12.2h6.8a1 1 0 0 1 1 1v4.6a3 3 0 0 1-3 3h-2.8a3 3 0 0 1-3-3v-4.6a1 1 0 0 1 1-1z',
  'M13.6 20.4h4.8l-.8 2.6h-3.2z',
];
export const brandCable = 'M16 22.6v1.8c0 2.8-1.5 4.6-4 6';
export const brandTurn = 45;

export function brand(cls = '') {
  return `<svg class="brand-glyph ${cls}" aria-hidden="true" viewBox="0 0 32 32"><g transform="rotate(${brandTurn} 16 16)">${brandPaths.map(d => `<path d="${d}"/>`).join('')}<path class="cable" d="${brandCable}"/></g></svg>`;
}

const categoryGlyph = {music: 'music', podcast: 'podcast', browser: 'browser', video: 'video', game: 'game', call: 'call', instrument: 'music'};
export const appGlyph = category => categoryGlyph[category] ?? 'app';

export function outputGlyph(name = '') {
  const n = name.toLowerCase();
  if (/head(phone|set)|airpods|buds|earphone/.test(n)) return 'headphones';
  if (/macbook|laptop|notebook|built-?in/.test(n)) return 'laptop';
  if (/display|monitor|hdmi|\btv\b|displayport/.test(n)) return 'monitor';
  return 'speaker';
}
