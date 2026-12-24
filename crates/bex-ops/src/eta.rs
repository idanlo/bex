//! How fast it goes, and how long it will still take.

use std::time::{Duration, Instant};

use bex_core::job::Progress;

/// How far back the costs are remembered. Long enough for a slow large file, short enough to notice a slower disk.
const MEMORY: f64 = 10.0;
/// The same for the speed that is shown.
const SPEED_MEMORY: f64 = 2.0;
/// Asking more often than this gives the answer from before.
const STEP: Duration = Duration::from_millis(100);
/// Nothing is said about the time left before this much work was seen.
const ENOUGH: f64 = 1.0;
/// What an item and a MiB cost on an SSD, in seconds. Only the ratio matters.
const USUAL: (f64, f64) = (0.0005, 0.001);

/// Learns two costs from the counters of a job: one per item and one per byte (engines.md, section 5).
///
/// Bytes alone are badly wrong: 100,000 icons are few bytes and a lot of work.
#[derive(Default)]
pub(crate) struct Estimator {
    last: Option<(Instant, Progress)>,
    // Sums for a least squares fit of `time = a * items + b * bytes`, in which old samples fade.
    items2: f64,
    items_bytes: f64,
    bytes2: f64,
    items_time: f64,
    bytes_time: f64,
    seen: f64,
    recent_bytes: f64,
    recent_time: f64,
    shown: Option<f64>,
}

impl Estimator {
    /// Takes in where the job is. Call it when somebody looks, and never while the job is paused or waiting.
    pub fn sample(&mut self, now: Instant, at: Progress) {
        let Some((then, before)) = self.last else {
            self.last = Some((now, at));
            return;
        };
        let time = now.saturating_duration_since(then);
        if time < STEP {
            return;
        }
        self.last = Some((now, at));
        let time = time.as_secs_f64();
        let items = at.items_done.saturating_sub(before.items_done) as f64;
        // In MiB, to keep the sums in the same range.
        let bytes = at.bytes_done.saturating_sub(before.bytes_done) as f64 / 1048576.0;

        let fade = (-time / MEMORY).exp();
        for (sum, new) in [
            (&mut self.items2, items * items),
            (&mut self.items_bytes, items * bytes),
            (&mut self.bytes2, bytes * bytes),
            (&mut self.items_time, items * time),
            (&mut self.bytes_time, bytes * time),
        ] {
            *sum = *sum * fade + new;
        }
        self.seen += time;
        let fade = (-time / SPEED_MEMORY).exp();
        self.recent_bytes = self.recent_bytes * fade + bytes;
        self.recent_time = self.recent_time * fade + time;

        let left = self.left(at);
        self.shown = match (self.shown, left) {
            // Counts down like a clock and leans towards the new estimate, so that it doesn't jump.
            (Some(shown), Some(left)) => {
                let expected = (shown - time).max(0.0);
                Some(expected + (left - expected) * (1.0 - (-time / 1.5).exp()))
            }
            (_, left) => left,
        };
    }

    /// The clock stood still: the job was paused or waited. What was learned stays.
    pub fn interrupt(&mut self) {
        self.last = None;
    }

    /// Bytes per second lately.
    pub fn bytes_per_second(&self) -> u64 {
        if self.recent_time <= 0.0 {
            return 0;
        }
        (self.recent_bytes / self.recent_time * 1048576.0) as u64
    }

    /// The time left, once enough was seen and all the work has been found.
    pub fn remaining(&self) -> Option<Duration> {
        let shown = self.shown.filter(|_| self.seen >= ENOUGH)?;
        Duration::try_from_secs_f64(shown.max(0.0)).ok()
    }

    fn left(&self, at: Progress) -> Option<f64> {
        if !at.total_is_final {
            return None;
        }
        let (per_item, per_mib) = self.costs()?;
        let items = at.items_total.saturating_sub(at.items_done) as f64;
        let bytes = at.bytes_total.saturating_sub(at.bytes_done) as f64 / 1048576.0;
        Some(per_item * items + per_mib * bytes)
    }

    fn costs(&self) -> Option<(f64, f64)> {
        let determinant = self.items2 * self.bytes2 - self.items_bytes * self.items_bytes;
        if determinant > self.items2 * self.bytes2 * 1e-3 {
            let per_item =
                (self.items_time * self.bytes2 - self.bytes_time * self.items_bytes) / determinant;
            let per_mib =
                (self.bytes_time * self.items2 - self.items_time * self.items_bytes) / determinant;
            if per_item >= 0.0 && per_mib >= 0.0 {
                return Some((per_item, per_mib));
            }
        }
        // All samples had about the same mix, so the two can't be told apart yet. Take what is usual, and only learn
        // how much slower or faster than that it goes here.
        let (item, mib) = USUAL;
        let usual2 = item * item * self.items2
            + 2.0 * item * mib * self.items_bytes
            + mib * mib * self.bytes2;
        let factor = (item * self.items_time + mib * self.bytes_time) / usual2;
        (usual2 > 0.0).then_some((item * factor, mib * factor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    /// Runs a job with known costs and returns, second by second, the estimate and the truth.
    fn simulate(work: &[(u64, u64)], per_item: f64, per_mib: f64) -> Vec<(f64, f64)> {
        let start = Instant::now();
        let total = work
            .iter()
            .fold((0, 0), |sum, w| (sum.0 + w.0, sum.1 + w.1));
        let cost = |w: &(u64, u64)| w.0 as f64 * per_item + (w.1 / MIB) as f64 * per_mib;
        let whole: f64 = work.iter().map(cost).sum();
        let (mut eta, mut out) = (Estimator::default(), Vec::new());
        let (mut clock, mut done) = (0.0, (0, 0));
        let mut progress = |done: (u64, u64), clock: f64, eta: &mut Estimator| {
            let at = Progress {
                items_done: done.0,
                items_total: total.0,
                bytes_done: done.1,
                bytes_total: total.1,
                total_is_final: true,
            };
            eta.sample(start + Duration::from_secs_f64(clock), at);
            if let Some(left) = eta.remaining() {
                out.push((left.as_secs_f64(), whole - clock));
            }
        };
        progress(done, clock, &mut eta);
        for part in work {
            clock += cost(part);
            done = (done.0 + part.0, done.1 + part.1);
            progress(done, clock, &mut eta);
        }
        out
    }

    #[test]
    fn many_small_files_before_a_large_one() {
        // 20,000 icons of 4 KiB at 0.5 ms each, then 8 GiB at 1 GiB/s. By bytes alone the first half would say that
        // the whole job takes 20 minutes.
        let mut work = vec![(200, 200 * 4096); 100];
        work.extend(vec![(1, 256 * MIB); 32]);
        let estimates = simulate(&work, 0.0005, 1.0 / 1024.0);
        let (last, truth) = estimates[estimates.len() - 5];
        assert!(
            (last - truth).abs() < 0.8,
            "{last} instead of {truth} at the end"
        );
        // In the first half nothing is known about large files, so it may be too low, never absurd.
        assert!(estimates.iter().all(|(left, _)| *left < 60.0));
    }

    #[test]
    fn a_mix_is_learned() {
        let work: Vec<_> = (0..200u64)
            .map(|i| (1 + i * 7 % 50, (i * 13 % 40) * MIB))
            .collect();
        let estimates = simulate(&work, 0.002, 0.004);
        for (left, truth) in &estimates[estimates.len() / 4..] {
            assert!((left - truth).abs() < 0.15 * truth + 0.3, "{left} {truth}");
        }
    }

    #[test]
    fn says_nothing_too_early() {
        let mut eta = Estimator::default();
        let start = Instant::now();
        let at = |bytes: u64, total_is_final| Progress {
            bytes_done: bytes,
            bytes_total: 1000 * MIB,
            items_total: 1,
            total_is_final,
            ..Progress::default()
        };
        eta.sample(start, at(0, true));
        eta.sample(start + Duration::from_millis(500), at(50 * MIB, true));
        assert_eq!(eta.remaining(), None);
        assert_eq!(eta.bytes_per_second() / MIB, 100);
        eta.sample(start + Duration::from_millis(1500), at(150 * MIB, true));
        let left = eta.remaining().unwrap().as_secs_f64();
        assert!((left - 8.5).abs() < 0.2, "{left}");

        // The total is still growing.
        let mut eta = Estimator::default();
        eta.sample(start, at(0, false));
        eta.sample(start + Duration::from_secs(3), at(50 * MIB, false));
        assert_eq!(eta.remaining(), None);
    }

    #[test]
    fn a_pause_costs_nothing() {
        let mut eta = Estimator::default();
        let start = Instant::now();
        let at = |seconds: u64| Progress {
            bytes_done: seconds * 100 * MIB,
            bytes_total: 1000 * MIB,
            total_is_final: true,
            ..Progress::default()
        };
        eta.sample(start, at(0));
        eta.sample(start + Duration::from_secs(2), at(2));
        eta.interrupt();
        eta.sample(start + Duration::from_secs(600), at(2));
        eta.sample(start + Duration::from_secs(601), at(3));
        let left = eta.remaining().unwrap().as_secs_f64();
        assert!((left - 7.0).abs() < 0.3, "{left}");
    }
}
