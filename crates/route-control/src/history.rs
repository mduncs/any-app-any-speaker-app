//! Volatile, fixed-capacity telemetry. One shared periodic sampler, no route timers.
use crate::{ControlError, State, Stats};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::OnceLock,
    time::Instant,
};
pub const CAPACITY: usize = 600;
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Sample {
    Route {
        t_ms: u64,
        delay_ms: Option<f64>,
        capture_ms: Option<f64>,
        packetization_ms: Option<f64>,
        device_ms: Option<f64>,
        playout_ms: Option<f64>,
        network_ms: Option<f64>,
        buffer_ms: Option<f64>,
        output_ms: Option<f64>,
        jitter_ms: Option<f64>,
        lost: Option<u64>,
        late: Option<u64>,
        dropouts: Option<u64>,
    },
    Machine {
        t_ms: u64,
        rtt_ms: Option<f64>,
    },
}
impl Sample {
    fn time(&self) -> u64 {
        match self {
            Self::Route { t_ms, .. } | Self::Machine { t_ms, .. } => *t_ms,
        }
    }
}
struct Ring {
    samples: VecDeque<Sample>,
    previous: [Option<u64>; 3],
}
impl Ring {
    fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(CAPACITY),
            previous: [None; 3],
        }
    }
    fn push(&mut self, sample: Sample) {
        if self.samples.len() == CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }
    fn route(&mut self, t_ms: u64, stats: &Stats) {
        let totals = [stats.packets_lost, stats.packets_late, stats.dropouts];
        let delta: [Option<u64>; 3] = std::array::from_fn(|i| {
            totals[i]
                .zip(self.previous[i])
                .map(|(n, p)| n.saturating_sub(p))
        });
        self.previous = totals;
        self.push(Sample::Route {
            t_ms,
            delay_ms: stats.delay_ms,
            capture_ms: stats.capture_ms,
            packetization_ms: stats.packetization_ms,
            device_ms: stats.device_ms,
            playout_ms: stats.playout_ms,
            network_ms: stats.network_ms,
            buffer_ms: stats.buffer_ms,
            output_ms: stats.output_ms,
            jitter_ms: stats.jitter_ms,
            lost: delta[0],
            late: delta[1],
            dropouts: delta[2],
        });
    }
}
#[derive(Default)]
pub struct History {
    routes: BTreeMap<String, Ring>,
    machines: BTreeMap<String, Ring>,
    pub rtt: BTreeMap<String, Option<f64>>,
    last: Option<u64>,
}
#[derive(Serialize)]
pub struct HistoryReply {
    interval_ms: u64,
    capacity: usize,
    samples: Vec<Sample>,
}
impl History {
    pub fn sync(&mut self, state: &State) {
        let own = &state.this_machine_id;
        let routes: Vec<_> = state
            .routes
            .iter()
            .filter(|r| {
                r.state == "active"
                    && (&r.source_machine_id == own || &r.destination_machine_id == own)
            })
            .collect();
        self.routes
            .retain(|id, _| routes.iter().any(|r| &r.id == id));
        for route in routes {
            self.routes
                .entry(route.id.clone())
                .or_insert_with(Ring::new);
        }
        self.machines.retain(|id, _| {
            state
                .machines
                .iter()
                .any(|m| &m.id == id && m.connected && !m.is_self)
        });
        self.rtt.retain(|id, _| self.machines.contains_key(id));
        for machine in state.machines.iter().filter(|m| m.connected && !m.is_self) {
            self.machines
                .entry(machine.id.clone())
                .or_insert_with(Ring::new);
            self.rtt.entry(machine.id.clone()).or_insert(None);
        }
    }
    pub fn sample(&mut self, state: &State, t_ms: u64) {
        self.sync(state);
        if self.last.is_some_and(|t| t_ms.saturating_sub(t) < 1000) {
            return;
        }
        self.last = Some(t_ms);
        for route in &state.routes {
            if let Some(ring) = self.routes.get_mut(&route.id) {
                ring.route(t_ms, &route.stats);
            }
        }
        for (id, ring) in &mut self.machines {
            ring.push(Sample::Machine {
                t_ms,
                rtt_ms: self.rtt.get(id).copied().flatten(),
            });
        }
    }
    pub fn get(
        &self,
        route: Option<&str>,
        machine: Option<&str>,
        since: Option<u64>,
    ) -> Result<HistoryReply, ControlError> {
        let ring = match (route, machine) {
            (Some(id), None) => self.routes.get(id),
            (None, Some(id)) => self.machines.get(id),
            _ => return Err(ControlError::invalid("Choose one route or computer.")),
        }
        .ok_or_else(|| {
            ControlError::missing("History is not available for this route or computer.")
        })?;
        Ok(HistoryReply {
            interval_ms: 1000,
            capacity: CAPACITY,
            samples: ring
                .samples
                .iter()
                .filter(|s| since.is_none_or(|t| s.time() > t))
                .cloned()
                .collect(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wraps_filters_and_returns_404_after_free() {
        let mut h = History::default();
        let mut ring = Ring::new();
        for t in 0..650 {
            ring.push(Sample::Machine {
                t_ms: t * 1000,
                rtt_ms: Some(2.),
            });
        }
        h.machines.insert("peer".into(), ring);
        let full = h.get(None, Some("peer"), None).unwrap();
        assert_eq!(full.samples.len(), 600);
        assert_eq!(full.samples[0].time(), 50_000);
        assert_eq!(
            h.get(None, Some("peer"), Some(647_000))
                .unwrap()
                .samples
                .len(),
            2
        );
        h.machines.clear();
        assert_eq!(h.get(None, Some("peer"), None).err().unwrap().status, 404);
        assert_eq!(
            h.get(Some("foreign"), None, None).err().unwrap().status,
            404
        );
    }
    #[test]
    fn deltas_are_unknown_initially_and_saturate_after_reset() {
        let mut r = Ring::new();
        let mut s = Stats {
            packets_lost: Some(8),
            packets_late: Some(5),
            dropouts: None,
            ..Stats::default()
        };
        r.route(0, &s);
        s.packets_lost = Some(11);
        s.packets_late = Some(1);
        r.route(1000, &s);
        assert!(matches!(r.samples[0], Sample::Route { lost: None, .. }));
        assert!(matches!(
            r.samples[1],
            Sample::Route {
                lost: Some(3),
                late: Some(0),
                dropouts: None,
                ..
            }
        ));
    }
}
