//! A bounded SPSC sample queue. The stream owns one end and its IOProc the other.
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering::*};

pub(crate) struct Queue {
    samples: Box<[UnsafeCell<f32>]>,
    read: AtomicUsize,
    write: AtomicUsize,
}
// Only the producer touches uncommitted slots; only the consumer touches committed
// slots. Release/acquire publishes writes and prevents reuse until reads finish.
unsafe impl Sync for Queue {}
impl Queue {
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: (0..capacity).map(|_| UnsafeCell::new(0.0)).collect(),
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
        }
    }
    pub fn len(&self) -> usize {
        self.write
            .load(Acquire)
            .wrapping_sub(self.read.load(Acquire))
            .min(self.samples.len())
    }
    pub fn writable(&self) -> usize {
        self.samples.len() - self.len()
    }
    // Caller guarantees a single producer and a single consumer.
    pub unsafe fn push(&self, input: &[f32]) -> usize {
        let cap = self.samples.len();
        if cap == 0 {
            return 0;
        }
        let w = self.write.load(Relaxed);
        let n = input.len().min(cap - w.wrapping_sub(self.read.load(Acquire)));
        if n == 0 {
            return 0;
        }
        let start = w % cap;
        let first = n.min(cap - start);
        let base = self.samples.as_ptr().cast::<f32>().cast_mut();
        std::ptr::copy_nonoverlapping(input.as_ptr(), base.add(start), first);
        if first < n {
            std::ptr::copy_nonoverlapping(input.as_ptr().add(first), base, n - first);
        }
        self.write.store(w.wrapping_add(n), Release);
        n
    }
    pub unsafe fn pop(&self, output: &mut [f32]) -> usize {
        let cap = self.samples.len();
        if cap == 0 {
            return 0;
        }
        let r = self.read.load(Relaxed);
        let n = output.len().min(self.write.load(Acquire).wrapping_sub(r));
        if n == 0 {
            return 0;
        }
        let start = r % cap;
        let first = n.min(cap - start);
        let base = self.samples.as_ptr().cast::<f32>();
        std::ptr::copy_nonoverlapping(base.add(start), output.as_mut_ptr(), first);
        if first < n {
            std::ptr::copy_nonoverlapping(base, output.as_mut_ptr().add(first), n - first);
        }
        self.read.store(r.wrapping_add(n), Release);
        n
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_wraparound_preserves_bits() {
        let q = Queue::new(4);
        assert_eq!(q.writable(), 4);
        unsafe {
            assert_eq!(q.push(&[0.0, -0.0, 0.5, -0.5, 1.0]), 4);
            assert_eq!(q.writable(), 0);
            let mut a = [0.0; 3];
            assert_eq!(q.pop(&mut a), 3);
            assert_eq!(a.map(f32::to_bits), [0.0f32, -0.0, 0.5].map(f32::to_bits));
            assert_eq!(q.push(&[0.25, 0.75]), 2);
            assert_eq!(q.pop(&mut a), 3);
            assert_eq!(a, [-0.5, 0.25, 0.75]);
            assert_eq!(q.pop(&mut a), 0);
        }
    }
}
