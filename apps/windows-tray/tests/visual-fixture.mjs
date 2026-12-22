// Invented inventory for the visual build's snapshots, shaped like renders 18, 19 and 23.
// Explicitly fake: no daemon, capture or output is involved.
import {fixture} from './fixture.mjs';

// Generic stand-in icons drawn by the test (gradient tile + one of our glyphs).
// Names are the apps people really run; the artwork is never theirs.
export const ICONS = {
  'a1c0000000000001': ['#f2566f', '#b81d4f', 'music'],
  'a1c0000000000002': ['#ff9a3c', '#c2366b', 'browser'],
  'a1c0000000000003': ['#2a3f63', '#101a2c', 'game'],
  'a1c0000000000004': ['#6f7cf6', '#4752c4', 'call'],
  'a1c0000000000005': ['#2fd06a', '#14843d', 'music'],
  'a1c0000000000006': ['#3ba2ef', '#1666b8', 'app'],
  'a1c0000000000007': ['#35c3d6', '#1a6fd1', 'browser'],
  'a1c0000000000008': ['#5ab0ff', '#2b6fe0', 'app'],
  'a1c0000000000009': ['#c467f5', '#7a2fd0', 'podcast'],
  'a1c000000000000a': ['#5ed46b', '#239a3a', 'video'],
  'a1c000000000000b': ['#7d8590', '#3c4249', 'video'],
  'a1c000000000000c': ['#ff7a59', '#d63c2f', 'app'],
};

const base = fixture();
const stats = (delay, extra = {}) => ({...base.routes[0].stats, delay_ms: delay, network_ms: 3, buffer_ms: Math.max(4, delay - 22), output_ms: 18, bit_exact: true, resampling: false, ...extra});
const app = (machine_id, id, name, category, icon, extra = {}) => ({machine_id, id, name, category, profile: {game: 'live', call: 'live', browser: 'watch', video: 'watch'}[category] ?? 'listen', volume: .7, muted: false, private: false, is_playing: true, plays_home: true, level_left: .32, level_right: .29, icon_id: icon, ...extra});
const route = (id, app_id, from, to, output_id, delay, extra = {}) => ({id, source_machine_id: from, app_id, destination_machine_id: to, output_id, profile: 'listen', state: 'active', effective_machine_id: to, effective_output_id: output_id, follow_default_output: output_id === null, stats: stats(delay), problems: [], ...extra});

export function visualFixture(three = false) {
  const s = {
    revision: 7, this_machine_id: 'pc',
    machines: [
      {id: 'pc', name: 'STUDIO-PC-4K7Q2ZM', platform: 'windows', address: '100.64.0.1', online: true, connected: true, enabled: true, is_self: true, user_id: 'fake-user', mac_address: null, link: 'local', network: {kind: 'ethernet', band_ghz: null}},
      {id: 'mac', name: 'Mac mini', platform: 'macos', address: '100.64.0.2', online: true, connected: true, enabled: true, is_self: false, user_id: 'fake-user', mac_address: null, link: 'tailnet', network: {kind: 'wifi', band_ghz: null}},
    ],
    apps: [
      // Music, Spotify and QuickTime read −12 dB, −40 dB and −∞ dB, the widest volume labels (V14).
      app('mac', 'music', 'Music', 'music', 'a1c0000000000001', {plays_home: false, volume: .2512, level_left: .52, level_right: .47}),
      app('mac', 'firefox', 'Firefox', 'browser', 'a1c0000000000002', {volume: .62}),
      app('pc', 'steam', 'Steam', 'game', 'a1c0000000000003', {plays_home: false, volume: .74}),
      app('mac', 'discord', 'Discord', 'call', 'a1c0000000000004', {private: true, volume: .9}),
      app('pc', 'spotify', 'Spotify', 'music', 'a1c0000000000005', {volume: .01, level_left: .47, level_right: .43}),
      app('pc', 'firefox', 'Firefox', 'browser', 'a1c0000000000002', {volume: .6, level_left: .16, level_right: .19}),
      app('pc', 'code', 'Visual Studio Code', 'unknown', 'a1c0000000000006', {is_playing: false, level_left: 0, level_right: 0}),
      app('pc', 'edge', 'Microsoft Edge', 'browser', 'a1c0000000000007', {is_playing: false, level_left: 0, level_right: 0}),
      app('mac', 'mail', 'Mail', 'unknown', 'a1c0000000000008', {is_playing: false, level_left: 0, level_right: 0}),
      app('pc', 'figma', 'Figma', 'unknown', 'a1c000000000000c', {is_playing: false, level_left: 0, level_right: 0}),
    ],
    outputs: [
      {machine_id: 'pc', id: 'speakers', name: 'Desk speakers', is_default: true, is_virtual: false, sample_rate: 48000, level_left: .42, level_right: .4},
      {machine_id: 'pc', id: 'headset', name: 'Headphones', is_default: false, is_virtual: false, sample_rate: 48000, level_left: 0, level_right: 0},
      // AirPods are the Mac's default output, as when md saw the glitches (V18).
      {machine_id: 'mac', id: 'headphones', name: 'Headphones', is_default: false, is_virtual: false, sample_rate: 48000, level_left: 0, level_right: 0},
      {machine_id: 'mac', id: 'airpods', name: 'AirPods Pro', is_default: true, is_virtual: false, sample_rate: 48000, level_left: .3, level_right: .28},
      {machine_id: 'pc', id: 'steam-virtual', name: 'Steam Streaming Speakers', is_default: false, is_virtual: true, sample_rate: 48000, level_left: 0, level_right: 0},
    ],
    routes: [
      route('music-to-pc', 'music', 'mac', 'pc', 'speakers', 143),
      route('steam-to-mac', 'steam', 'pc', 'mac', 'headphones', 18, {profile: 'live'}),
    ],
    rules: {profile_by_app: true, fallback_home: true, wake: true, feedback_guard: true, ducking: false, follow_me: false},
    settings: {enabled: true, allow_multiple_places: false},
    profiles: [{id: 'listen', ceiling_ms: 500}, {id: 'watch', ceiling_ms: 100}, {id: 'live', ceiling_ms: 25}],
    sharing_confirmation_required: false,
    problems: [],
  };
  s.routes[1].stats.buffer_ms = 5;
  if (three) {
    // A long hostname, which must end in "…" in a narrow column, never be cut in the middle (V18).
    s.machines.push({id: 'air', name: 'Studio MacBook Air', platform: 'macos', address: '100.64.0.3', online: true, connected: true, enabled: true, is_self: false, user_id: 'fake-user', mac_address: null, link: 'tailnet', network: {kind: 'wifi', band_ghz: null}});
    s.apps.splice(6, 0,
      app('air', 'podcasts', 'Podcasts', 'podcast', 'a1c0000000000009', {volume: .66, level_left: .3, level_right: .27}),
      // An unbundled process, named by its executable, with the quiet temporary mark (V18).
      app('air', 'pid:812', 'sample-audio', 'unknown', null, {temporary: true, volume: .8, level_left: .22, level_right: .2}),
      app('air', 'quicktime', 'QuickTime Player', 'video', 'a1c000000000000b', {volume: 0, level_left: .26, level_right: .25}));
    s.outputs.push(
      {machine_id: 'air', id: 'speakers', name: 'MacBook Air Speakers', is_default: true, is_virtual: false, sample_rate: 48000, level_left: .3, level_right: .28},
      {machine_id: 'air', id: 'earbuds', name: 'AirPods', is_default: false, is_virtual: false, sample_rate: 48000, level_left: 0, level_right: 0});
  }
  return s;
}

// Render 19: more than one place on; Music plays at home and in two other places.
export function multipleFixture() {
  const s = visualFixture(true);
  s.settings.allow_multiple_places = true;
  s.apps.find(a => a.id === 'music').plays_home = true;
  s.routes.push(route('music-to-air', 'music', 'mac', 'air', null, 48));
  s.routes.push(route('spotify-to-mac', 'spotify', 'pc', 'mac', null, 212));
  return s;
}
