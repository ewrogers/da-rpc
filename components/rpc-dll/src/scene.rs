//! One worker-owned buffer. The tick never waits for the worker or a consumer.
#[cfg(windows)]
mod platform;

use darpc_protocol::scene::{self, BYTE_LEN, Format, Scene};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Job {
    pixels: Box<[u8; BYTE_LEN]>,
    format: Option<Format>,
}

struct Slot {
    pending: AtomicBool,
    job: Mutex<Option<Job>>,
}

impl Slot {
    const fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
            job: Mutex::new(None),
        }
    }

    fn request(&self, timeout: Duration) -> Option<Scene> {
        let pixels = scene::buffer();
        {
            let mut slot = self.job.try_lock().ok()?;
            if slot.is_some() {
                return None;
            }
            *slot = Some(Job {
                pixels,
                format: None,
            });
            self.pending.store(true, Ordering::Release);
        }
        let start = Instant::now();
        while self.pending.load(Ordering::Acquire) && start.elapsed() < timeout {
            thread::sleep(Duration::from_millis(1));
        }
        // Only this worker can wait for an in-flight copy. A timeout removes
        // the job under the same lock, so no later tick can publish stale bytes.
        let mut slot = self.job.lock().ok()?;
        self.pending.store(false, Ordering::Release);
        let job = slot.take()?;
        Some(Scene {
            format: job.format?,
            pixels: job.pixels,
        })
    }

    #[inline]
    fn observe(&self, copy: impl FnOnce(&mut [u8; BYTE_LEN]) -> Option<Format>) {
        if !self.pending.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut slot) = self.job.try_lock() else {
            return;
        };
        if self.pending.load(Ordering::Relaxed)
            && let Some(job) = slot.as_mut()
        {
            job.format = copy(&mut job.pixels);
            self.pending.store(false, Ordering::Release);
        }
    }
}

#[cfg(windows)]
static SLOT: Slot = Slot::new();

#[cfg(windows)]
pub(crate) fn request() -> Option<Scene> {
    if !crate::hooks::tick::health().installed {
        return None;
    }
    SLOT.request(Duration::from_millis(150))
}

#[cfg(windows)]
#[inline]
pub(crate) fn observe_tick() {
    SLOT.observe(platform::copy);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skips_idle_contended_and_expired_ticks() {
        let slot = Slot::new();
        slot.observe(|_| panic!("idle"));
        assert!(slot.request(Duration::ZERO).is_none());
        slot.observe(|_| panic!("expired"));
        let _hold = slot.job.lock().unwrap();
        slot.pending.store(true, Ordering::Release);
        slot.observe(|_| panic!("contended"));
        assert!(slot.pending.load(Ordering::Relaxed));
    }

    #[test]
    fn makes_one_attempt_and_never_reuses_a_previous_frame() {
        let slot = Slot::new();
        thread::scope(|scope| {
            for format in [Some(Format::Rgb555), None] {
                let request = scope.spawn(|| slot.request(Duration::from_secs(2)));
                while !request.is_finished() && !slot.pending.load(Ordering::Acquire) {
                    thread::yield_now();
                }
                assert!(slot.request(Duration::ZERO).is_none());
                slot.observe(|dst| {
                    dst[0] = 23;
                    format
                });
                slot.observe(|_| panic!("repeat"));
                let result = request.join().unwrap();
                assert_eq!(result.as_ref().map(|scene| scene.format), format);
                if let Some(frame) = result {
                    assert_eq!(frame.pixels[0], 23);
                }
            }
        });
    }
}
