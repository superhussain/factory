//! The daemon's fast lane: one `pickup --actions` run per board change, beside any full pass.
//! At most one run at a time; kicks that land during a run start exactly one more after it.
//! A stopped lane starts no run.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Inner {
    running: AtomicBool,
    again: AtomicBool,
    stopped: AtomicBool,
    run: Box<dyn Fn() + Send + Sync>,
}

#[derive(Clone)]
pub(crate) struct FastLane(Arc<Inner>);

impl FastLane {
    pub(crate) fn new(run: impl Fn() + Send + Sync + 'static) -> FastLane {
        FastLane(Arc::new(Inner {
            running: AtomicBool::new(false),
            again: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            run: Box::new(run),
        }))
    }

    /// Queues a run and returns at once. A thread starts one unless a run is already going.
    pub(crate) fn kick(&self) {
        self.0.again.store(true, Ordering::SeqCst);
        if self.0.running.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.0.stopped.load(Ordering::SeqCst) {
            self.0.running.store(false, Ordering::SeqCst);
            return;
        }
        let inner = self.0.clone();
        std::thread::spawn(move || loop {
            while !inner.stopped.load(Ordering::SeqCst) && inner.again.swap(false, Ordering::SeqCst)
            {
                (inner.run)();
            }
            inner.running.store(false, Ordering::SeqCst);
            // A kick between the last swap and the store saw running and started no thread.
            if inner.stopped.load(Ordering::SeqCst)
                || !inner.again.load(Ordering::SeqCst)
                || inner.running.swap(true, Ordering::SeqCst)
            {
                return;
            }
        });
    }

    /// Makes later kicks no-ops and skips queued runs. A run already going finishes.
    pub(crate) fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
    }

    /// Returns once no run is going.
    pub(crate) fn wait(&self) {
        while self.0.running.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    /// Kicks during a run produce exactly one more run, and a later kick one more again.
    #[test]
    fn fast_lane_coalesces() {
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let lane = FastLane::new({
            let (runs, gate) = (runs.clone(), gate.clone());
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
                drop(gate.lock().unwrap());
            }
        });
        lane.kick();
        while runs.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..3 {
            lane.kick();
        }
        drop(held);
        lane.wait();
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        lane.kick();
        lane.wait();
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }

    /// A kick after `stop` starts no run.
    #[test]
    fn fast_lane_refuses_kicks_after_stop() {
        let runs = Arc::new(AtomicUsize::new(0));
        let lane = FastLane::new({
            let runs = runs.clone();
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
            }
        });
        lane.stop();
        lane.kick();
        lane.wait();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    /// A run queued during a run is skipped once the lane stops.
    #[test]
    fn fast_lane_skips_queued_runs_after_stop() {
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let lane = FastLane::new({
            let (runs, gate) = (runs.clone(), gate.clone());
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
                drop(gate.lock().unwrap());
            }
        });
        lane.kick();
        while runs.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        lane.kick();
        lane.stop();
        drop(held);
        lane.wait();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
