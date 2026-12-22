export function plainWords(value) {
  const message=String(value?.message ?? value ?? "That change couldn't be completed.");
  if (/os error|HRESULT|0x[0-9a-f]{6,}|\b(?:panic|stack trace)\b|forcibly closed|connection reset/i.test(message))
    return 'The connection to the sound service or destination was interrupted. Apps play on their original outputs while it reconnects.';
  return message;
}
export const measured=(value,unit=' ms')=> {
  if (!Number.isFinite(value)) return 'Not measured';
  if (unit.trim()==='ms') return Math.abs(value)<1?'under 1 ms':`${Math.abs(value)>=10?Math.round(value):value.toFixed(1)} ms`;
  return `${['ppm','%'].includes(unit.trim())?Math.round(value):value}${unit}`;
};
export const ownPlayback=app=>[app.id,app.bundle_id,app.executable,app.name].some(value=>/^(?:.*[/\\])?audio-routed(?:\.exe)?$|^(?:[a-z0-9-]+\.)+audio-routed$/i.test(value ?? ''));
export function mediaPath(stats = {}) {
  if (stats.path === 'wireguard-cable') return 'WireGuard cable';
  if (stats.path === 'wireguard-nearby') return 'Nearby · WireGuard';
  if (stats.path === 'tailnet') return 'Tailscale' + (stats.direct == null ? '' : stats.direct ? ' · direct' : ' · relayed');
  if (stats.path === 'local') return 'Local output';
  return stats.path || 'Not measured';
}
export const overWatchTarget = r => r?.profile === 'watch' && r.state === 'active'
  && Number.isFinite(r.stats?.delay_ms) && r.stats.delay_ms > (r.stats.ceiling_ms ?? 100);
export function actionable(problem,route) {
  if (['not_bit_exact','forced_correction'].includes(problem.code)) return false;
  if (route?.state === 'active' && ((route.effective_machine_id && route.effective_machine_id === route.destination_machine_id) || route.stats?.device_frames > 0)) {
    if (['peer_unavailable','route_media_unavailable','retry_backoff'].includes(problem.code)) return false;
    if (problem.code === 'delay_ceiling' && route.profile === 'watch' && Number.isFinite(route.stats?.delay_ms)) return false;
  }
  if (problem.code==='delay_ceiling' && route?.profile==='listen' && route.state==='active') {
    const required=route.stats?.required_ms ?? route.stats?.engine?.required_ms;
    return !Number.isFinite(required) || required>(route.stats?.ceiling_ms ?? 500);
  }
  return true; // New codes must never silently disappear.
}
export function problemText(problem,route) {
  if (problem.code==='not_bit_exact') return 'Playback includes sample conversion, mixing or timing adjustments.';
  if (problem.code==='forced_correction') return route?.stats?.forced_corrections===1?'Timing was adjusted once to keep playback in step.':'Timing was adjusted to keep playback in step.';
  if (problem.code==='delay_ceiling' && !actionable(problem,route)) {
    if (route.profile === 'watch') return overWatchTarget(route) ? 'Above the Watch delay target.' : 'Within the Watch delay target.';
    return 'Extra delay is held until it can settle in a quiet moment.';
  }
  if (problem.code==='capture_permission') return 'Allow the sound service in System Settings → Privacy & Security → Screen & System Audio Recording so it can capture apps; permission is checked without opening a prompt.';
  const retry=problem.retry_after_ms ?? route?.retry_after_ms;
  return plainWords(problem.message)+(problem.code==='retry_backoff' && Number.isFinite(retry)?` Trying again in ${Math.ceil(Math.max(0,retry)/1000)} seconds.`:'');
}
export function routeFacts(route) {
  const stats=route.stats ?? {};
  const facts=[];
  if (stats.bit_exact===false || stats.not_bit_exact || stats.resampling || route.problems?.some(p=>p.code==='not_bit_exact')) facts.push('Not bit-exact');
  if ((stats.quiet_corrections ?? 0)>0 || (stats.forced_corrections ?? 0)>0 || (stats.silence_corrections ?? 0)>0 || route.problems?.some(p=>p.code==='forced_correction')) facts.push('Timing adjusted');
  if (overWatchTarget(route)) facts.push('Above Watch target');
  if (route.profile === 'listen' && (route.problems ?? []).some(p=>p.code==='delay_ceiling' && !actionable(p,route))) facts.push('Delay held');
  return facts;
}
export function engineFacts(stats={}) {
  const e=stats.engine ?? {};
  const reason=stats.delay_reason ?? e.delay_reason ?? e.ceiling_reason;
  const settling=!Number.isFinite(e.clock_confidence_ppm) || e.clock_confidence_ppm>=1000;
  return [
    ['Media path', mediaPath(stats)],
    ['Estimated delay', measured(stats.delay_ms)],
    ['Required safety buffer',measured(stats.required_ms ?? e.required_ms)],
    ['Held safety buffer',measured(stats.buffer_ms)],
    ['Current buffer depth',measured(e.buffer_depth_ms)],
    ...(reason?[['What limits the delay',plainWords(reason)]]:[]),
    ['Clock difference',settling && e.estimated_clock_difference_ppm===0?'Still measuring':measured(e.estimated_clock_difference_ppm,' ppm')],
    ['Clock confidence',e.clock_confidence_ppm>=1000?'Still measuring':measured(e.clock_confidence_ppm,' ppm')],
    ['Packet lateness · p50 / p95 / p99 / p99.9', ['lateness_p50_ms','lateness_p95_ms','lateness_p99_ms','lateness_p999_ms'].map(k=>measured(e[k])).join(' / ')],
    ['Corrections · silence / quiet / forced', [stats.silence_corrections ?? e.digital_corrections,stats.quiet_corrections ?? e.quiet_corrections,stats.forced_corrections ?? e.forced_corrections].map(v=>measured(v,'')).join(' / ')]
  ];
}
export function incidentWords(incident,rate) {
  const seconds=Number.isFinite(incident.output_time_ns)?incident.output_time_ns/1e9:null;
  const time=seconds===null?'Time unmeasured':`${Math.floor(seconds/60)}:${String(Math.floor(seconds%60)).padStart(2,'0')} into this stream`;
  const gap=rate>0?`${measured(incident.frames/rate*1000)} gap`:'Gap duration unmeasured';
  const arrival=Number.isFinite(incident.arrival_lateness_ms)?`the packet arrived ${measured(incident.arrival_lateness_ms)} after its playback deadline`:'no later packet arrival was reported';
  return `${time}: ${gap}; ${arrival}. Safety target then ${measured(incident.target_ms)}.`;
}
