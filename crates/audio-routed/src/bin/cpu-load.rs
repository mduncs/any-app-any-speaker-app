//! Silent normal-priority CPU pressure for the daemon proof.
use std::time::{Duration, Instant};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let count: usize = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=32).contains(n))
        .expect("1..32 threads");
    let seconds: u64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=600).contains(n))
        .expect("1..600 seconds");
    let until = Instant::now() + Duration::from_secs(seconds);
    let threads: Vec<_> = (0..count)
        .map(|seed| {
            std::thread::spawn(move || {
                let mut value = seed as u64 + 1;
                while Instant::now() < until {
                    for _ in 0..10_000 {
                        value = std::hint::black_box(
                            value.wrapping_mul(6364136223846793005).wrapping_add(1),
                        );
                    }
                }
                value
            })
        })
        .collect();
    for thread in threads {
        std::hint::black_box(thread.join().unwrap());
    }
    println!("Completed {count} normal-priority busy threads for {seconds} seconds.");
}
