// One local pairing at a time. The sound service owns the exchange and saved
// trust. Never persist a code, derive it from the peer, or assume it is numeric.
import {glyph} from './glyphs.js';
import {plainWords} from './diagnostics.js';

const hasCode = n => typeof n.code === 'string' && /^[0-9]{8}$/.test(n.code);
export const canCompare = n => n?.phase === 'confirm' && !n.paired && n.available && hasCode(n);
const digits = n => hasCode(n)
  ? `<output class="pair-code" aria-label="Pairing code">${n.code.slice(0, 4)} ${n.code.slice(4)}</output>` : '';

const button = (action, label, style = 'btn') =>
  `<button type="button" class="${style}" data-nearby="${action}">${label}</button>`;
const cancel = button('cancel', 'Cancel');
const forget = '<button type="button" class="subtle" data-forget>Forget…</button>';
const show = '<button class="btn" data-view="everything">Show everything</button>';
const row = (title, text, actions = '', digits = '') =>
  `<div><strong>${title}</strong>${digits}<p>${text}</p></div><div class="pair-actions">${actions}</div>`;

export function nearbyRow(n, confirmingForget, esc) {
  if (!n) return row('Nearby', 'Update Any App, Any Speaker on both computers to pair over Ethernet or Wi-Fi.');
  const peer = `<bdi>${esc(n.peer || 'the other computer')}</bdi>`;
  const why = n.message && esc(plainWords(n.message));
  if (n.paired && confirmingForget) {
    return row(`Forget ${peer}?`, 'This removes the pairing from this PC. To use Nearby again, forget this PC on the other computer and pair again.',
      button('forget', 'Forget pairing') + '<button class="btn" data-keep>Keep pairing</button>');
  }
  if (!n.available) {
    return row('Nearby unavailable', why || 'Reinstall Any App, Any Speaker on this PC to restore the Nearby helper.', n.paired ? forget : '');
  }
  switch (n.phase) {
    case 'searching':
      return row('Searching nearby…', 'Start Nearby on the other computer too. Check the Ethernet cable or use the same Wi-Fi, not a guest network. Allow the app through the firewall on your private network.', cancel);
    case 'confirm':
      if (!canCompare(n)) return row('No code to compare', 'Cancel and start Nearby again on both computers.', cancel);
      return row(`Compare with ${peer}`, 'Approve on both computers only if all eight digits match. If they differ, cancel.',
        button('approve', 'Codes match · Approve') + cancel, digits(n));
    case 'waiting':
      return row(`Waiting for ${peer}`, 'You approved on this PC. Approve the matching code on the other computer too.', cancel, digits(n));
    case 'connecting':
      return row(`Connecting to ${peer}…`, 'Keep the app open on both computers.', cancel);
    case 'connected':
      return row(`Nearby · Connected to ${peer}`, 'Choose an app and where to play it in Show everything.',
        show + button('cancel', 'Disconnect') + forget);
    case 'reconnecting':
      return row(`Reconnecting to ${peer}…`, why || 'Open the app on both computers and check the Ethernet cable or Wi-Fi.', cancel + forget);
    case 'error':
      return row('Nearby couldn’t connect', why || 'Check the Ethernet cable or Wi-Fi and open the app on both computers.',
        n.paired ? button('resume', 'Reconnect') + forget : button('start', 'Try again') + cancel);
    case 'off':
      if (n.paired) return row(`Nearby · Paired with ${peer}`, 'Disconnected. You can reconnect without comparing codes again.',
        button('resume', 'Reconnect') + forget);
      return row('Nearby · Ethernet or Wi-Fi', 'Connect an Ethernet cable or join the same Wi-Fi. Open Any App, Any Speaker and start Nearby on both computers. No account or internet needed.',
        button('start', 'Start Nearby', 'btn primary'));
    default:
      return row('Nearby', 'Update Any App, Any Speaker on both computers to manage this pairing.');
  }
}

export function tailscaleRow(n, remote, esc) {
  if (n?.tailscale && remote) return row(`Tailscale · Connected to <bdi>${esc(remote.name)}</bdi>`,
    'Your computers found each other automatically.', show);
  if (n?.tailscale) return row('Tailscale · Signed in', 'Use the same Tailscale account on the other computer and open Any App, Any Speaker there. It will appear automatically.');
  return row('On different networks? Use Tailscale', 'Install Tailscale if needed, sign in with the same account on both computers and open Any App, Any Speaker on both. They’ll connect automatically.',
    `<button class="btn" data-tailscale>Download Tailscale ${glyph('open')}</button>`);
}
