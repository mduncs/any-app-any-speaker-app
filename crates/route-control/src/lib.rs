//! Local model and authenticated control plane. No device is opened here.
pub mod api;
mod delay;
pub mod discovery;
mod inputs;
pub mod live_start;
pub mod model;
pub mod nearby;
pub mod peer;
pub mod storage;

pub use delay::delay_reason;
pub use inputs::{input_source_id, is_input, is_input_feed, Input, InputFeed};
pub use model::*;

/// Re-export only for the daemon adapter; surfaces never depend on this crate.
pub use audio_types as audio_types_for_adapter;

pub mod process;

pub mod history;

pub mod icons;
