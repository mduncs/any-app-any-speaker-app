//! Plain words for the held delay, independent of the ceiling verdict.
use crate::Profile;

pub fn delay_reason(
    profile: Profile,
    held_ms: f64,
    required_ms: f64,
    gap_floor_ms: f64,
    starting: bool,
    gap_time: Option<&str>,
) -> Option<String> {
    if profile != Profile::Listen || !held_ms.is_finite() || !required_ms.is_finite() {
        return None;
    }
    if gap_floor_ms > 500.0 && held_ms > 500.0 {
        return Some(match gap_time {
            Some(time) => format!("Holding extra after a gap at {time}."),
            None => "Holding extra after a gap.".into(),
        });
    }
    if held_ms <= required_ms.max(500.0) {
        return None;
    }
    Some(
        if starting {
            "Starting safe; it tightens in the next quiet passage."
        } else {
            "Will tighten in the next quiet passage."
        }
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_explains_startup_gap_floor_and_waiting_even_below_ceiling() {
        assert_eq!(
            delay_reason(Profile::Listen, 700., 12., 0., true, None).as_deref(),
            Some("Starting safe; it tightens in the next quiet passage.")
        );
        assert_eq!(
            delay_reason(Profile::Listen, 900., 900., 900., false, Some("10:02")).as_deref(),
            Some("Holding extra after a gap at 10:02.")
        );
        assert_eq!(
            delay_reason(Profile::Listen, 650., 12., 0., false, Some("10:02")).as_deref(),
            Some("Will tighten in the next quiet passage.")
        );
        assert_eq!(
            delay_reason(Profile::Listen, 500., 12., 0., false, None),
            None
        );
        assert_eq!(
            delay_reason(Profile::Listen, 700., 700., 0., false, None),
            None
        );
        assert_eq!(delay_reason(Profile::Watch, 80., 12., 0., true, None), None);
        assert!(serde_json::to_value(crate::Stats::default())
            .unwrap()
            .get("delay_reason")
            .is_none());
        assert!(
            serde_json::from_value::<crate::Stats>(serde_json::json!({}))
                .unwrap()
                .delay_reason
                .is_none()
        );
    }
}
