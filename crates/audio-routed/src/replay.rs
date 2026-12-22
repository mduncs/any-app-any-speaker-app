//! Slow, read-only replay checks. Only 20 ms RMS envelopes survive a check;
//! raw candidate audio is discarded immediately and never sent to a peer.
use audio_types::{AppId, AppInfo, CaptureStream, Format, OutputProcess, Permission};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant},
};
const PERIOD: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(3);
const BIN: Duration = Duration::from_millis(20);
const FLOOR: f64 = 1e-6; // -60 dBFS RMS, squared

#[derive(Default)]
pub(crate) struct Envelope {
    points: VecDeque<(Instant, f32)>,
    end: Option<Instant>,
    energy: f64,
    frames: usize,
    format: Option<Format>,
}
impl Envelope {
    fn above_floor(&self) -> bool {
        self.points
            .iter()
            .any(|(_, level)| f64::from(*level).powi(2) >= FLOOR)
    }
    pub fn push(&mut self, samples: &[f32], format: Format, now: Instant) {
        if samples.is_empty() || format.channels == 0 || format.sample_rate == 0 {
            return;
        }
        if self.format != Some(format) {
            *self = Self::default();
            self.format = Some(format);
        }
        let channels = usize::from(format.channels);
        let width = (format.sample_rate as usize / 50).max(1);
        let duration = Duration::from_secs_f64(
            (samples.len() / channels) as f64 / f64::from(format.sample_rate),
        );
        self.end.get_or_insert(now - duration);
        for frame in samples.chunks_exact(channels) {
            self.energy += frame
                .iter()
                .map(|&s| {
                    if s.is_finite() {
                        f64::from(s).powi(2)
                    } else {
                        0.
                    }
                })
                .sum::<f64>()
                / channels as f64;
            self.frames += 1;
            if self.frames == width {
                let end = self.end.unwrap() + BIN;
                self.points
                    .push_back((end, (self.energy / width as f64).sqrt() as f32));
                self.end = Some(end);
                self.energy = 0.;
                self.frames = 0;
                // Bounded even if a check or native teardown stalls.
                while self.points.len() > 225 {
                    self.points.pop_front();
                }
            }
        }
    }
}
fn distance(a: Instant, b: Instant) -> Duration {
    if a >= b {
        a - b
    } else {
        b - a
    }
}
/// Mean-centred normalised cross-correlation; candidates can lag by 0..500 ms.
/// Constant levels and silence do not provide evidence of shared content.
fn correlation(reference: &[(Instant, f32)], candidate: &[(Instant, f32)]) -> f64 {
    let mut best: f64 = 0.;
    for lag in 0..=25 {
        let mut pairs = Vec::new();
        for &(time, value) in candidate {
            let target = time - BIN * lag;
            let i = reference.partition_point(|&(t, _)| t < target);
            let nearest = [i.checked_sub(1), (i < reference.len()).then_some(i)]
                .into_iter()
                .flatten()
                .min_by_key(|&i| distance(reference[i].0, target));
            if let Some(i) =
                nearest.filter(|&i| distance(reference[i].0, target) <= Duration::from_millis(12))
            {
                pairs.push((f64::from(reference[i].1), f64::from(value)));
            }
        }
        if pairs.len() < 100 {
            continue;
        }
        let n = pairs.len() as f64;
        let (sx, sy, xx, yy, xy) = pairs
            .iter()
            .fold((0., 0., 0., 0., 0.), |(sx, sy, xx, yy, xy), &(x, y)| {
                (sx + x, sy + y, xx + x * x, yy + y * y, xy + x * y)
            });
        if xx / n < FLOOR || yy / n < FLOOR {
            continue;
        }
        let vx = xx - sx * sx / n;
        let vy = yy - sy * sy / n;
        if vx <= xx * 1e-4 || vy <= yy * 1e-4 {
            continue;
        }
        best = best.max((xy - sx * sy / n) / (vx * vy).sqrt());
    }
    best
}

#[derive(Default)]
pub(crate) struct Hub {
    pub sampling: AtomicBool,
    sources: Mutex<BTreeMap<AppId, Arc<Mutex<Envelope>>>>,
    remote: Mutex<BTreeSet<AppId>>,
    warnings: Mutex<BTreeMap<AppId, Vec<String>>>,
}
impl Hub {
    pub fn register(&self, app: &AppId) -> Arc<Mutex<Envelope>> {
        let envelope = Arc::new(Mutex::new(Envelope::default()));
        self.sources
            .lock()
            .unwrap()
            .insert(app.clone(), envelope.clone());
        envelope
    }
    pub fn remote(&self, app: &AppId, remote: bool) {
        // A silent synthetic route must never trigger probes of real apps.
        if remote && !crate::backend::is_test_app(&app.0) && !route_control::is_input(&app.0) {
            self.remote.lock().unwrap().insert(app.clone());
        } else {
            self.remote.lock().unwrap().remove(app);
            self.warnings.lock().unwrap().remove(app);
        }
    }
    pub fn remove(&self, app: &AppId) {
        self.sources.lock().unwrap().remove(app);
        self.remote(app, false);
    }
    pub fn warnings(&self, app: &AppId) -> Vec<String> {
        self.warnings
            .lock()
            .unwrap()
            .get(app)
            .cloned()
            .unwrap_or_default()
    }
}
struct Candidate {
    process: OutputProcess,
    generation: u128,
    stream: Box<dyn CaptureStream>,
    envelope: Envelope,
}
fn is_ours(process: &OutputProcess) -> bool {
    route_control::process::is_own_app(&AppInfo {
        id: process.app.clone(),
        display_name: process.display_name.clone(),
        pids: vec![process.pid],
        is_playing: true,
    })
}
pub(crate) fn start(shared: Weak<crate::backend::Shared>) -> Result<(), String> {
    thread::Builder::new()
        .name("audio-replay-check".into())
        .spawn(move || {
            let mut next = Instant::now() + PERIOD;
            let mut previous = BTreeSet::new();
            loop {
                thread::sleep(Duration::from_secs(1));
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                if Instant::now() < next {
                    continue;
                }
                next = Instant::now() + PERIOD;
                let hub = &shared.replay;
                let sources: BTreeMap<_, _> = hub
                    .sources
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(app, _)| hub.remote.lock().unwrap().contains(*app))
                    .map(|(a, e)| (a.clone(), e.clone()))
                    .collect();
                if sources.is_empty() {
                    previous.clear();
                    continue;
                }
                let backend = shared.native();
                if matches!(backend.capture_permission(), Permission::Missing(_)) {
                    hub.warnings.lock().unwrap().clear();
                    previous.clear();
                    continue;
                }
                // First sample only the captures the app already owns. A
                // paused, silent or extremely quiet source can't establish
                // correlation. Don't open extra process taps in that case.
                for envelope in sources.values() {
                    *envelope.lock().unwrap() = Envelope::default();
                }
                hub.sampling.store(true, Relaxed);
                thread::sleep(Duration::from_millis(240));
                hub.sampling.store(false, Relaxed);
                if !sources.iter().any(|(app, signal)| {
                    signal.lock().unwrap().above_floor()
                        && hub.remote.lock().unwrap().contains(app)
                        && hub
                            .sources
                            .lock()
                            .unwrap()
                            .get(app)
                            .is_some_and(|live| Arc::ptr_eq(signal, live))
                }) {
                    hub.warnings.lock().unwrap().clear();
                    previous.clear();
                    continue;
                }
                let processes = backend
                    .output_processes(&sources.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default();
                let routed_pids: BTreeSet<_> = backend
                    .list_apps()
                    .unwrap_or_default()
                    .iter()
                    .filter(|a| sources.contains_key(&a.id))
                    .flat_map(|a| a.pids.iter().copied())
                    .collect();
                let mut seen = BTreeSet::new();
                let mut candidates: Vec<_> = processes
                    .into_iter()
                    .filter_map(|p| {
                        if sources.contains_key(&p.app)
                            || routed_pids.contains(&p.pid)
                            || is_ours(&p)
                            || !seen.insert(p.pid)
                        {
                            return None;
                        }
                        let generation =
                            route_control::process::generation(&format!("pid:{}", p.pid))?;
                        let stream = backend.observe_process(p.pid).ok()?;
                        Some(Candidate {
                            process: p,
                            generation,
                            stream,
                            envelope: Envelope::default(),
                        })
                    })
                    .collect();
                // Activation is sequential and can queue old audio. Drain it before
                // starting the common window, so startup backlog cannot shift lags.
                let mut buffer = vec![0.; 8192];
                for c in &mut candidates {
                    let deadline = Instant::now() + Duration::from_millis(100);
                    while c.stream.read(&mut buffer) > 0 && Instant::now() < deadline {}
                }
                for envelope in sources.values() {
                    *envelope.lock().unwrap() = Envelope::default();
                }
                hub.sampling.store(true, Relaxed);
                let until = Instant::now() + WINDOW;
                while Instant::now() < until {
                    for c in &mut candidates {
                        loop {
                            let n = c.stream.read(&mut buffer);
                            if n == 0 {
                                break;
                            }
                            c.envelope
                                .push(&buffer[..n], c.stream.format(), Instant::now());
                            if Instant::now() >= until {
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                hub.sampling.store(false, Relaxed);
                // Native streams are destroyed at the end of this check, including
                // candidates that are silent or did not match anything.
                let mut current = BTreeSet::new();
                let mut warnings: BTreeMap<AppId, Vec<String>> = BTreeMap::new();
                for (app, source) in &sources {
                    let reference: Vec<_> = source.lock().unwrap().points.iter().copied().collect();
                    for c in &candidates {
                        if route_control::process::generation(&format!("pid:{}", c.process.pid))
                            != Some(c.generation)
                        {
                            continue;
                        }
                        let candidate: Vec<_> = c.envelope.points.iter().copied().collect();
                        if correlation(&reference, &candidate) >= 0.8 {
                            let key = (
                                app.clone(),
                                Arc::as_ptr(source) as usize,
                                c.process.pid,
                                c.generation,
                            );
                            if previous.contains(&key) {
                                warnings
                                    .entry(app.clone())
                                    .or_default()
                                    .push(c.process.display_name.clone());
                            }
                            current.insert(key);
                        }
                    }
                }
                drop(candidates);
                // A route may have ended while a diagnostic stream was opening.
                warnings.retain(|app, _| {
                    hub.remote.lock().unwrap().contains(app)
                        && hub
                            .sources
                            .lock()
                            .unwrap()
                            .get(app)
                            .zip(sources.get(app))
                            .is_some_and(|(now, old)| Arc::ptr_eq(now, old))
                });
                *hub.warnings.lock().unwrap() = warnings;
                previous = current;
            }
        })
        .map(|_| ())
        .map_err(|e| format!("Cannot start replay checks: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn samples(seed: u32, count: usize) -> Vec<f32> {
        let mut state = seed;
        let mut gain = 0.;
        (0..count)
            .map(|i| {
                if i % 320 == 0 {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    gain = 0.02 + (state >> 16) as f32 / 65536. * 0.5;
                }
                gain * ((i as f32 * 0.12).sin() + 0.3 * (i as f32 * 0.31).sin())
            })
            .collect()
    }
    fn envelope(samples: &[f32], start: Instant) -> Vec<(Instant, f32)> {
        let mut e = Envelope::default();
        e.push(
            samples,
            Format {
                sample_rate: 16000,
                channels: 1,
            },
            start + Duration::from_secs_f64(samples.len() as f64 / 16000.),
        );
        e.points.into_iter().collect()
    }
    #[test]
    fn replay_precheck_requires_energy_from_an_existing_capture() {
        let mut signal = Envelope::default();
        assert!(!signal.above_floor());
        signal.push(&[0.; 3840], Format::DEFAULT, Instant::now());
        signal.push(&[0.0001; 3840], Format::DEFAULT, Instant::now());
        assert!(!signal.above_floor());
        signal.push(&[0.01; 3840], Format::DEFAULT, Instant::now());
        assert!(signal.above_floor());
    }
    #[test]
    fn tests_and_inputs_do_not_trigger_replay_probes() {
        let hub = Hub::default();
        for id in ["test:music", "test:resume-music", "input:usb"] {
            hub.remote(&AppId(id.into()), true);
        }
        assert!(hub.remote.lock().unwrap().is_empty());
        hub.remote(&AppId("app:fixture".into()), true);
        assert_eq!(hub.remote.lock().unwrap().len(), 1);
    }
    #[test]
    fn filtered_delayed_copy_matches_unrelated_and_silence_do_not() {
        let start = Instant::now();
        let signal = samples(17, 56000);
        let source = envelope(&signal, start);
        let mut filtered = vec![0.; 1920];
        let mut low = 0.;
        filtered.extend(signal.iter().map(|&v| {
            low += 0.3 * (v - low);
            low * 0.6
        }));
        filtered.truncate(signal.len());
        assert!(correlation(&source, &envelope(&filtered, start)) >= 0.8);
        assert!(correlation(&source, &envelope(&samples(91, 56000), start)) < 0.8);
        assert_eq!(correlation(&source, &envelope(&vec![0.; 56000], start)), 0.);
        assert_eq!(
            correlation(&source, &envelope(&vec![0.0001; 56000], start)),
            0.
        );
        assert_eq!(
            correlation(&source, &envelope(&vec![0.1; 56000], start)),
            0.
        );
    }
}
