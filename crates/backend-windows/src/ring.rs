use std::sync::atomic::{
    AtomicU32, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

/// Bounded SPSC sample queue. Only its producer calls push, only its consumer pop.
/// Atomic cells also keep accidental overlap memory-safe; no callback takes a lock.
pub(crate) struct Ring {
    cells: Box<[AtomicU32]>,
    read: AtomicUsize,
    write: AtomicUsize,
    channels: usize,
}
impl Ring {
    pub fn new(frames: usize, channels: usize) -> Self {
        Self {
            cells: (0..frames * channels).map(|_| AtomicU32::new(0)).collect(),
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            channels,
        }
    }
    pub fn writable(&self) -> usize {
        self.cells.len()
            - self
                .write
                .load(Acquire)
                .wrapping_sub(self.read.load(Acquire))
                .min(self.cells.len())
    }
    pub fn push(&self, samples: &[f32]) -> usize {
        let cap = self.cells.len();
        if cap == 0 {
            return 0;
        }
        let w = self.write.load(Relaxed);
        let free = cap - w.wrapping_sub(self.read.load(Acquire));
        let n = samples.len().min(free) / self.channels * self.channels;
        if n == 0 {
            return 0;
        }
        let start = w % cap;
        let first = n.min(cap - start);
        for (cell, s) in self.cells[start..start + first]
            .iter()
            .zip(&samples[..first])
        {
            cell.store(s.to_bits(), Relaxed);
        }
        for (cell, s) in self.cells[..n - first].iter().zip(&samples[first..n]) {
            cell.store(s.to_bits(), Relaxed);
        }
        self.write.store(w.wrapping_add(n), Release);
        n
    }
    pub fn pop(&self, samples: &mut [f32]) -> usize {
        let cap = self.cells.len();
        if cap == 0 {
            return 0;
        }
        let r = self.read.load(Relaxed);
        let n = samples.len().min(self.write.load(Acquire).wrapping_sub(r)) / self.channels
            * self.channels;
        if n == 0 {
            return 0;
        }
        let start = r % cap;
        let first = n.min(cap - start);
        for (s, cell) in samples[..first]
            .iter_mut()
            .zip(&self.cells[start..start + first])
        {
            *s = f32::from_bits(cell.load(Relaxed));
        }
        for (s, cell) in samples[first..n].iter_mut().zip(&self.cells[..n - first]) {
            *s = f32::from_bits(cell.load(Relaxed));
        }
        self.read.store(r.wrapping_add(n), Release);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_frame_aligned_bit_exact_wraparound() {
        let q = Ring::new(2, 2);
        let src = [f32::from_bits(0x80000000), 0.25, -0.5, 0.75, 1.0];
        assert_eq!(q.push(&src), 4);
        assert_eq!(q.push(&src), 0);
        let mut dst = [0.0; 3];
        assert_eq!(q.pop(&mut dst), 2);
        assert_eq!(dst[0].to_bits(), src[0].to_bits());
        assert_eq!(q.push(&src[2..]), 2);
        let mut dst = [0.0; 4];
        assert_eq!(q.pop(&mut dst), 4);
        assert_eq!(dst, [-0.5, 0.75, -0.5, 0.75]);
    }
}
