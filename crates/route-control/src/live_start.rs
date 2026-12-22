//! A bounded head start for a cold output. Prepare *only* a known speaker
//! in silence. The ordinary, independently authorized route still has to
//! arrive before a single source packet can go to it.
use crate::{api::Service, peer::Frame};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Mutex, Weak,
    },
    time::Duration,
};

pub struct Starter(pub(crate) Weak<Service>);

#[derive(Default)]
pub struct Window {
    pub(crate) supported: AtomicBool,
    next: AtomicU64,
    pending: Mutex<Option<(u64, mpsc::SyncSender<()>)>>,
}

impl Window {
    // Each authenticated session owns a new Window. A late reply cannot
    // release the next request or a replacement session's waiter.
    pub(crate) fn finish(&self, ticket: u64) {
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref().is_some_and(|(id, _)| *id == ticket) {
            if let Some((_, done)) = pending.take() {
                let _ = done.try_send(());
            }
        }
    }
}

impl Starter {
    /// Called at most once per initial Live capture plan on the controller
    /// thread, never on the audio worker. Keep local playback until then.
    pub fn prepare(&self, peer: &str, output: &str) {
        let Some(service) = self.0.upgrade() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if runtime.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
            return;
        }
        let (sender, window) = {
            let Ok(links) = service.links.try_lock() else {
                return;
            };
            let Some(link) = links.get(peer) else { return };
            if !link.warmup.supported.load(Ordering::Acquire) {
                return;
            }
            (link.sender.clone(), link.warmup.clone())
        };
        let ticket = window.next.fetch_add(1, Ordering::Relaxed);
        let (signal, wait) = mpsc::sync_channel(1);
        *window.pending.lock().unwrap() = Some((ticket, signal));
        if sender
            .try_send(Frame::PrepareOutput {
                ticket,
                output: output.into(),
            })
            .is_ok()
        {
            // No dependency on a telemetry tick. A busy or disappearing
            // peer just falls back to the existing buffered opening.
            tokio::task::block_in_place(|| {
                let _ = wait.recv_timeout(Duration::from_millis(160));
            });
        }
        window.finish(ticket);
    }
}

pub(crate) fn prepare_here(service: &Service, peer: &str, output: &str) {
    // Don't wait out a simultaneous start, a permission decision or a
    // shutdown. This is optional and cannot start a mic, feed or route.
    let Ok(mut c) = service.controller.try_lock() else {
        return;
    };
    let state = &c.state;
    let eligible = state.settings.enabled
        && !state.sleeping.contains(&state.this_machine_id)
        && !state.sleeping.contains(peer)
        && state
            .machines
            .iter()
            .any(|m| m.is_self && m.enabled && !m.console_locked)
        && state
            .machines
            .iter()
            .any(|m| m.id == peer && m.online && m.connected && m.enabled && !m.console_locked)
        && state
            .outputs
            .iter()
            .any(|o| o.machine_id == state.this_machine_id && o.id == output)
        && !crate::is_input_feed(output);
    if eligible {
        c.engine.warm_live_output(output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_start_late_or_other_session_ack_cannot_open_a_window() {
        let session = Window::default();
        assert!(!session.supported.load(Ordering::Relaxed));
        let (tx, rx) = mpsc::sync_channel(1);
        *session.pending.lock().unwrap() = Some((9, tx));
        session.finish(8);
        Window::default().finish(9);
        assert!(rx.try_recv().is_err());
        session.finish(9);
        assert_eq!(rx.try_recv(), Ok(()));
        assert!(session.pending.lock().unwrap().is_none());
    }
}
