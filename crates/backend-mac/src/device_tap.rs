//! Exclusive callback ownership crosses threads through atomic pointers. Replaced
//! callbacks are reclaimed by the control thread, never by the audio callback.
use audio_types::DeviceTap;
use std::{
    ptr,
    sync::atomic::{
        AtomicPtr,
        Ordering::{AcqRel, Acquire},
    },
};

struct Node {
    callback: DeviceTap,
    next: *mut Node,
}

#[derive(Default)]
pub(crate) struct TapSlot {
    available: AtomicPtr<Node>,
    retired: AtomicPtr<Node>,
}
impl TapSlot {
    /// Control-thread operation. Allocation and all callback destruction happen here or on drop.
    pub fn set(&self, callback: DeviceTap) {
        self.reclaim();
        let next = Box::into_raw(Box::new(Node {
            callback,
            next: ptr::null_mut(),
        }));
        let previous = self.available.swap(next, AcqRel);
        if !previous.is_null() {
            // The unique remover owns the node; a callback already in flight removed its own node.
            drop(unsafe { Box::from_raw(previous) });
        }
    }

    /// Audio-thread operation: no allocation, freeing, or locks. The user's callback
    /// must also obey the RenderStream contract and must not block.
    pub fn call(&self, samples: &[f32]) {
        let node = self.available.swap(ptr::null_mut(), AcqRel);
        if node.is_null() {
            return;
        }
        // Removing a node transfers exclusive access to its FnMut.
        unsafe {
            ((*node).callback)(samples);
        }
        if self
            .available
            .compare_exchange(ptr::null_mut(), node, AcqRel, Acquire)
            .is_err()
        {
            // A newer callback arrived while this one ran. Publish the old node to
            // the retirement stack without dropping it on the audio thread.
            let mut head = self.retired.load(Acquire);
            loop {
                unsafe {
                    (*node).next = head;
                }
                match self
                    .retired
                    .compare_exchange_weak(head, node, AcqRel, Acquire)
                {
                    Ok(_) => break,
                    Err(next) => head = next,
                }
            }
        }
    }

    fn reclaim(&self) {
        let mut node = self.retired.swap(ptr::null_mut(), AcqRel);
        while !node.is_null() {
            // The detached list is exclusively owned here. An audio producer never
            // dereferences a retired head; it only uses its address in a CAS.
            let owned = unsafe { Box::from_raw(node) };
            node = owned.next;
            drop(owned);
        }
    }
}
impl Drop for TapSlot {
    fn drop(&mut self) {
        self.reclaim();
        let node = *self.available.get_mut();
        if !node.is_null() {
            drop(unsafe { Box::from_raw(node) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc, Barrier,
    };

    struct Probe(Arc<AtomicUsize>);
    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    #[test]
    fn concurrent_replacement_reclaims_old_callback_only_on_control_thread() {
        let slot = Arc::new(TapSlot::default());
        let entered = Arc::new(Barrier::new(2));
        let resume = Arc::new(Barrier::new(2));
        let dropped = Arc::new(AtomicUsize::new(0));
        let probe = Probe(dropped.clone());
        let (a, b) = (entered.clone(), resume.clone());
        slot.set(Box::new(move |_| {
            let _keep_alive = &probe;
            a.wait();
            b.wait();
        }));
        let audio = slot.clone();
        let worker = std::thread::spawn(move || audio.call(&[0.25, -0.25]));
        entered.wait();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        slot.set(Box::new(move |_| {
            seen.fetch_add(1, SeqCst);
        }));
        resume.wait();
        worker.join().unwrap();
        assert_eq!(dropped.load(SeqCst), 0);
        slot.call(&[0.5, -0.5]);
        assert_eq!(calls.load(SeqCst), 1);
        // A later control operation reclaims the retired callback.
        slot.set(Box::new(|_| {}));
        assert_eq!(dropped.load(SeqCst), 1);
    }

    #[test]
    fn unused_replacement_and_stream_drop_release_callbacks() {
        let slot = TapSlot::default();
        let dropped = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let probe = Probe(dropped.clone());
            slot.set(Box::new(move |_| {
                let _keep_alive = &probe;
            }));
        }
        assert_eq!(dropped.load(SeqCst), 2);
        drop(slot);
        assert_eq!(dropped.load(SeqCst), 3);
    }
}
