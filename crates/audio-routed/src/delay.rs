//! Gap timestamps are wall-clock display only; all engine timing stays monotonic.
use audio_engine::Stats;
use route_control::Profile;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct Explanation {
    gap_id: u64,
    gap_time: Option<String>,
}
impl Explanation {
    pub fn update(
        &mut self,
        profile: Profile,
        stats: &Stats,
        starting: bool,
        now_ns: u64,
    ) -> Option<String> {
        if profile == Profile::Live && stats.held_ms.unwrap_or(0.) > stats.ceiling_ms {
            if stats.burst_floor_ms > stats.ceiling_ms {
                return Some("Live is holding extra audio because packets keep arriving in bursts. A wired connection can help.".into());
            }
            if stats.target_ms <= stats.ceiling_ms {
                return Some("Live is catching up gradually to avoid skipping audio.".into());
            }
        }
        if let Some(gap) = stats.incidents.last().filter(|gap| gap.id != self.gap_id) {
            self.gap_id = gap.id;
            self.gap_time = SystemTime::now()
                .checked_sub(Duration::from_nanos(
                    now_ns.saturating_sub(gap.output_time_ns),
                ))
                .and_then(local_hhmm);
        }
        route_control::delay_reason(
            profile,
            stats.target_ms,
            stats.required_ms,
            stats.concealment_floor_ms,
            starting && stats.concealment_events == 0,
            self.gap_time.as_deref(),
        )
    }
}

// Both supported platforms expose a read-only local-time conversion in their C
// runtime. Keep their different struct tm layouts separate and dependency-free.
#[cfg(windows)]
fn local_hhmm(time: SystemTime) -> Option<String> {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        day: i32,
        month: i32,
        year: i32,
        weekday: i32,
        yearday: i32,
        dst: i32,
    }
    extern "C" {
        fn _localtime64_s(result: *mut Tm, time: *const i64) -> i32;
    }
    let seconds = i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let mut tm = Tm::default();
    // SAFETY: CRT fills the platform's nine-int struct tm from a valid time_t.
    (unsafe { _localtime64_s(&mut tm, &seconds) } == 0)
        .then(|| format!("{:02}:{:02}", tm.hour, tm.min))
}

#[cfg(target_os = "macos")]
fn local_hhmm(time: SystemTime) -> Option<String> {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        day: i32,
        month: i32,
        year: i32,
        weekday: i32,
        yearday: i32,
        dst: i32,
        offset: i64,
        zone: *const std::ffi::c_char,
    }
    extern "C" {
        fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    }
    let seconds = i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let mut tm = Tm::default();
    // SAFETY: Darwin's 64-bit time_t and struct tm, with writable storage.
    (!unsafe { localtime_r(&seconds, &mut tm) }.is_null())
        .then(|| format!("{:02}:{:02}", tm.hour, tm.min))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn local_hhmm(_time: SystemTime) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_engine::ConcealmentIncident;
    #[test]
    fn gap_time_stays_attached_to_the_incident_and_expires_with_its_floor() {
        let mut state = Explanation::default();
        let mut stats = Stats {
            target_ms: 800.,
            required_ms: 800.,
            concealment_floor_ms: 800.,
            concealment_events: 1,
            ..Stats::default()
        };
        stats.incidents.push(ConcealmentIncident {
            id: 1,
            stream_id: 1,
            output_time_ns: 1_000_000_000,
            output_frame: 0,
            source_frame: 0,
            frames: 192,
            nack_attempts: 0,
            packet_arrived: false,
            arrival_lateness_ms: None,
            target_ms: 700.,
            growth_ms: 100.,
            rtt_ms: 0.,
        });
        let first = state
            .update(Profile::Listen, &stats, false, 1_000_000_000)
            .unwrap();
        #[cfg(any(windows, target_os = "macos"))]
        assert!(first.starts_with("Holding extra after a gap at "));
        assert_eq!(
            state
                .update(Profile::Listen, &stats, false, 61_000_000_000)
                .as_deref(),
            Some(first.as_str())
        );
        stats.concealment_floor_ms = 0.;
        stats.required_ms = 12.;
        assert_eq!(
            state
                .update(Profile::Listen, &stats, false, 601_000_000_000)
                .as_deref(),
            Some("Will tighten in the next quiet passage.")
        );
        stats.target_ms = 500.;
        assert_eq!(
            state.update(Profile::Listen, &stats, false, 602_000_000_000),
            None
        );
    }
}
