#![cfg(windows)]
//! WASAPI backend. All COM interfaces stay on their owning MTA threads.
//! Drop streams before the backend; dropping either restores its mixer leases.
mod control;
mod journal;
mod platform;
mod policy;
mod ring;
mod stream;

pub use control::WindowsBackend;
pub use stream::{Capture, Output, StreamDiagnostics};

mod visual;
pub use visual::{app_icon, network};
