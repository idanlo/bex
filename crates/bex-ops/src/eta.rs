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
/// When nothing has arrived for so long, there is no speed and no time left. Longer if it usually comes in larger steps.
const QUIET: f64 = 10.0;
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
    /// The time since something was finished. S3 hands over parts of 8 MiB, and on a slow connection many samples in a
    /// row see none of them. That time belongs to what comes next.
    quiet: f64,
    /// About the longest such time lately.
    gap: f64,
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
        let step = time.as_secs_f64();
        let items = at.items_done.saturating_sub(before.items_done) as f64;
        // In MiB, to keep the sums in the same range.
        let bytes = at.bytes_done.saturating_sub(before.bytes_done) as f64 / 1048576.0;
        self.seen += step;
        self.quiet += step;
        if items > 0.0 || bytes > 0.0 {
            let time = std::mem::take(&mut self.quiet);
            self.learn(items, bytes, time);
        }

        let left = self.left(at);
        self.shown = match (self.shown, left) {
            // Counts down like a clock and leans towards the new estimate, so that it doesn't jump.
            (Some(shown), Some(left)) => {
                let expected = (shown - step).max(0.0);
                Some(expected + (left - expected) * (1.0 - (-step / 1.5).exp()))
            }
            (_, left) => left,
        };
    }

    /// Takes in what was finished within `time`.
    fn learn(&mut self, items: f64, bytes: f64, time: f64) {
        self.gap = (self.gap * (-time / MEMORY).exp()).max(time);
        // Several steps have to fit into what is remembered, or it would only be about the last one.
        let fade = (-time / MEMORY.max(3.0 * self.gap)).exp();
        // Counted by how much work it was. Otherwise a few MiB that vanish into a buffer at once would weigh more than
        // all the seconds in which little arrives, and the time left would have nothing to do with the speed.
        let weight = 1.0 / (USUAL.0 * items + USUAL.1 * bytes);
        for (sum, new) in [
            (&mut self.items2, items * items),
            (&mut self.items_bytes, items * bytes),
            (&mut self.bytes2, bytes * bytes),
            (&mut self.items_time, items * time),
            (&mut self.bytes_time, bytes * time),
        ] {
            *sum = *sum * fade + new * weight;
        }
        let fade = (-time / SPEED_MEMORY.max(3.0 * self.gap)).exp();
        self.recent_bytes = self.recent_bytes * fade + bytes;
        self.recent_time = self.recent_time * fade + time;
    }

    /// Whether nothing at all was finished during the last second.
    pub fn is_silent(&self) -> bool {
        self.quiet >= 1.0
    }

    fn is_quiet(&self) -> bool {
        self.quiet > QUIET.max(2.5 * self.gap)
    }

    /// The clock stood still: the job was paused or waited. What was learned stays.
    pub fn interrupt(&mut self) {
        self.last = None;
    }

    /// Bytes per second lately.
    pub fn bytes_per_second(&self) -> u64 {
        if self.recent_time <= 0.0 || self.is_quiet() {
            return 0;
        }
        (self.recent_bytes / self.recent_time * 1048576.0) as u64
    }

    /// The time left, once enough was seen and all the work has been found.
    pub fn remaining(&self) -> Option<Duration> {
        let known = self.seen >= ENOUGH && !self.is_quiet();
        let shown = self.shown.filter(|_| known)?;
        Duration::try_from_secs_f64(shown.max(0.0)).ok()
    }

    fn left(&self, at: Progress) -> Option<f64> {
        if !at.total_is_final {
            return None;
        }
        let (per_item, per_mib) = self.costs()?;
        let items = at.items_total.saturating_sub(at.items_done) as f64;
        let bytes = at.bytes_total.saturating_sub(at.bytes_done) as f64 / 1048576.0;
        // A part of what comes next is on its way already.
        let begun = self.quiet.min(self.gap);
        Some((per_item * items + per_mib * bytes - begun).max(0.0))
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

    /// A download that arrives in steps: at which second how many MiB are there. Returns what is said ten times a second.
    fn watch(steps: &[(f64, u64)], total: u64, until: f64) -> Vec<(f64, Option<f64>, f64)> {
        let start = Instant::now();
        let mut eta = Estimator::default();
        let mut said = Vec::new();
        for tenth in 0..(until * 10.0) as u64 {
            let clock = tenth as f64 / 10.0;
            let there = steps.iter().rfind(|(when, _)| *when <= clock);
            let at = Progress {
                bytes_done: there.map_or(0, |(_, mib)| mib * MIB),
                bytes_total: total * MIB,
                items_total: 1,
                total_is_final: true,
                ..Progress::default()
            };
            // Never at exactly the same distance.
            let clock = clock + (tenth % 3) as f64 * 0.001;
            eta.sample(start + Duration::from_secs_f64(clock), at);
            let left = eta.remaining().map(|left| left.as_secs_f64());
            said.push((clock, left, eta.bytes_per_second() as f64 / MIB as f64));
        }
        said
    }

    #[test]
    fn progress_that_comes_in_steps_of_8_mib() {
        // 300 MiB at 7 MiB/s, one part after the other.
        let whole = 300.0 / 7.0;
        let steps: Vec<_> = (1..=37)
            .map(|part| (f64::from(part) * 8.0 / 7.0, part as u64 * 8))
            .collect();
        for (clock, left, speed) in watch(&steps, 300, whole - 1.0) {
            if clock < 6.0 {
                continue;
            }
            let (left, truth) = (left.expect("a time"), whole - clock);
            assert!(
                (left - truth).abs() < 0.15 * truth + 1.5,
                "at {clock:.1} s: {left:.1} instead of {truth:.1}"
            );
            assert!((speed - 7.0).abs() < 1.5, "at {clock:.1} s: {speed:.1}");
        }
    }

    #[test]
    fn what_vanishes_into_a_buffer_at_once_is_not_the_speed() {
        // 120 MiB at 4 MiB/s, the first 4 of them at once, and now and then a MiB in no time.
        let mut steps = vec![(0.1, 4)];
        steps.extend((5..=120).map(|mib| (f64::from(mib - 4 - mib % 3) / 4.0, mib as u64)));
        for (clock, left, speed) in watch(&steps, 120, 27.0) {
            if clock < 4.0 {
                continue;
            }
            let (left, truth) = (left.expect("a time"), 29.0 - clock);
            assert!(
                (left - truth).abs() < 0.25 * truth + 1.0,
                "at {clock:.1} s: {left:.1} instead of {truth:.1}"
            );
            assert!((speed - 4.0).abs() < 1.5, "at {clock:.1} s: {speed:.1}");
        }
    }

    #[test]
    fn four_parts_that_arrive_together() {
        // 300 MiB at 2.5 MiB/s. Four parts share the connection, so they are complete at about the same time.
        let whole = 300.0 / 2.5;
        let steps: Vec<_> = (0..36u32)
            .map(|part| {
                let round = f64::from(part / 4 + 1) * 32.0 / 2.5;
                let within = f64::from(part % 4) * 0.2;
                (round + within, u64::from(part + 1) * 8)
            })
            .collect();
        for (clock, left, speed) in watch(&steps, 300, whole - 8.0) {
            if clock < 28.0 {
                continue;
            }
            let (left, truth) = (left.expect("a time"), whole - clock);
            assert!(
                (left - truth).abs() < 0.3 * truth + 8.0,
                "at {clock:.1} s: {left:.1} instead of {truth:.1}"
            );
            assert!((speed - 2.5).abs() < 1.0, "at {clock:.1} s: {speed:.1}");
        }
    }

    #[test]
    fn says_nothing_while_nothing_arrives() {
        let steps: Vec<_> = (1..=10)
            .map(|part| (f64::from(part), part as u64 * 8))
            .collect();
        let said = watch(&steps, 300, 60.0);
        let last = said.last().unwrap();
        assert_eq!((last.1, last.2), (None, 0.0));
        let at = |clock: f64| said.iter().find(|(now, ..)| *now >= clock).unwrap();
        let left = at(9.0).1.unwrap();
        assert!((left - 28.5).abs() < 5.0, "{left}");
        assert_eq!(at(21.0).1, None);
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
