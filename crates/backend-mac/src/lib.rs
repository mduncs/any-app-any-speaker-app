//! macOS 14.2+ Core Audio backend. Enumeration and output never request capture permission.
#[cfg(any(target_os = "macos", test))]
mod channels;
#[cfg(any(target_os = "macos", test))]
mod device_tap;
#[cfg(target_os = "macos")]
mod events;
#[cfg(any(target_os = "macos", test))]
mod failures;
#[cfg(target_os = "macos")]
mod hal;
#[cfg(any(target_os = "macos", test))]
mod health;
#[cfg(any(target_os = "macos", test))]
mod identity;
#[cfg(target_os = "macos")]
mod io;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod meters;
#[cfg(target_os = "macos")]
pub use meters::MeterSnapshot;
#[cfg(target_os = "macos")]
mod permission;
#[cfg(any(target_os = "macos", test))]
mod policy;
#[cfg(any(target_os = "macos", test))]
mod queue;
#[cfg(any(target_os = "macos", test))]
mod render;
#[cfg(target_os = "macos")]
mod resample;
#[cfg(target_os = "macos")]
mod tap;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "macos")]
mod visual;
#[cfg(target_os = "macos")]
pub use visual::{app_icon, network};
