//! Read-only levels from IO that is already running. Never opens a process tap.
use audio_types::{AppId, OutputId};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Arc, Weak,
    },
};

#[derive(Default)]
pub(crate) struct Levels([AtomicU32; 2]);
impl Levels {
    pub fn observe(&self, samples: &[f32], channels: usize) {
        let mut peaks = [0.0f32; 2];
        for frame in samples.chunks_exact(channels) {
            for c in 0..2 {
                let sample = frame[c.min(channels - 1)].abs();
                if sample.is_finite() {
                    peaks[c] = peaks[c].max(sample);
                }
            }
        }
        for (peak, value) in self.0.iter().zip(peaks) {
            peak.fetch_max(value.to_bits(), Relaxed);
        }
    }
    fn take(&self) -> [f32; 2] {
        self.0
            .each_ref()
            .map(|p| f32::from_bits(p.swap(0, Relaxed)))
    }
}

pub type MeterSnapshot = (BTreeMap<AppId, [f32; 2]>, BTreeMap<OutputId, [f32; 2]>);

#[derive(Default)]
pub(crate) struct Registry {
    pub apps: BTreeMap<AppId, Vec<Weak<Levels>>>,
    pub outputs: BTreeMap<OutputId, Vec<Weak<Levels>>>,
}
impl Registry {
    fn prune(&mut self) {
        fn prune<K: Ord>(map: &mut BTreeMap<K, Vec<Weak<Levels>>>) {
            map.retain(|_, streams| {
                streams.retain(|s| s.strong_count() != 0);
                !streams.is_empty()
            });
        }
        prune(&mut self.apps);
        prune(&mut self.outputs);
    }
    pub fn snapshot(&mut self) -> MeterSnapshot {
        fn drain<K: Clone + Ord>(
            map: &mut BTreeMap<K, Vec<Weak<Levels>>>,
        ) -> BTreeMap<K, [f32; 2]> {
            let mut result = BTreeMap::new();
            map.retain(|id, streams| {
                let mut peak = [0.0f32; 2];
                streams.retain(|stream| {
                    let Some(stream) = stream.upgrade() else {
                        return false;
                    };
                    for (p, v) in peak.iter_mut().zip(stream.take()) {
                        *p = p.max(v);
                    }
                    true
                });
                if streams.is_empty() {
                    return false;
                }
                result.insert(id.clone(), peak);
                true
            });
            result
        }
        (drain(&mut self.apps), drain(&mut self.outputs))
    }
    pub fn app(&mut self, app: AppId, meter: &Arc<Levels>) {
        self.prune();
        self.apps
            .entry(app)
            .or_default()
            .push(Arc::downgrade(meter));
    }
    pub fn output(&mut self, output: OutputId, meter: &Arc<Levels>) {
        self.prune();
        self.outputs
            .entry(output)
            .or_default()
            .push(Arc::downgrade(meter));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_stream_levels_drain_reset_and_disappear_on_close() {
        let mut registry = Registry::default();
        assert_eq!(registry.snapshot(), (BTreeMap::new(), BTreeMap::new()));
        let app = AppId("app".into());
        let levels = Arc::new(Levels::default());
        registry.app(app.clone(), &levels);
        levels.observe(&[-0.25, 0.5, f32::NAN, f32::INFINITY], 2);
        levels.observe(&[0.1, -0.75], 2);
        assert_eq!(registry.snapshot().0[&app], [0.25, 0.75]);
        assert_eq!(registry.snapshot().0[&app], [0.0; 2]);
        drop(levels);
        assert!(registry.snapshot().0.is_empty());
        assert!(registry.apps.is_empty());
    }
    #[test]
    fn mono_duplicates_and_parallel_streams_merge_without_summing() {
        let mut registry = Registry::default();
        let output = OutputId("device".into());
        let a = Arc::new(Levels::default());
        let b = Arc::new(Levels::default());
        registry.output(output.clone(), &a);
        registry.output(output.clone(), &b);
        a.observe(&[-0.5], 1);
        b.observe(&[0.1, -0.75, 1.0, 1.0], 4);
        assert_eq!(registry.snapshot().1[&output], [0.5, 0.75]);
    }
}
