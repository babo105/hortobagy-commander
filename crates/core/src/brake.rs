//! Stops the threads of a job, or holds them for a while.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

#[derive(Default)]
pub struct Brake {
    stop: AtomicBool,
    held: AtomicBool,
    lock: Mutex<()>,
    free: Condvar,
}

impl Brake {
    /// Asked by the working threads all the time. Waits here while the job is held.
    pub fn stopped(&self) -> bool {
        if self.held.load(Ordering::Acquire) {
            let g = self.lock.lock().unwrap();
            drop(self.free.wait_while(g, |_| self.held() && !self.stop.load(Ordering::Relaxed)));
        }
        self.stop.load(Ordering::Relaxed)
    }
    pub fn stop(&self) {
        let _g = self.lock.lock();
        self.stop.store(true, Ordering::Relaxed);
        self.free.notify_all();
    }
    pub fn hold(&self, on: bool) {
        let _g = self.lock.lock();
        self.held.store(on, Ordering::Release);
        self.free.notify_all();
    }
    pub fn held(&self) -> bool {
        self.held.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    #[test]
    fn holds_and_stops() {
        let (b, n) = (Brake::default(), AtomicU32::new(0));
        let wait = || std::thread::sleep(Duration::from_millis(30));
        std::thread::scope(|s| {
            let t = s.spawn(|| {
                while !b.stopped() {
                    n.fetch_add(1, Ordering::Relaxed);
                    std::thread::yield_now();
                }
            });
            wait();
            b.hold(true);
            wait();
            let seen = n.load(Ordering::Relaxed);
            wait();
            assert!(seen > 0 && n.load(Ordering::Relaxed) == seen);
            b.hold(false);
            wait();
            assert!(n.load(Ordering::Relaxed) > seen);
            b.hold(true);
            b.stop();
            t.join().unwrap();
        });
    }
}
