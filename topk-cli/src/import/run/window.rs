use std::time::Instant;

use tracing::debug;

/// The window opens at `start`, bounded by the run's capacity.
/// Until the first throttle it doubles after each window of responses. After it, a probe
/// adds a fraction `grow`, is judged over `rounds` windows and stays when throughput rose by
/// the fraction `gain`. A throttle retains `cut` of the window.
#[derive(Clone, Copy, Debug)]
pub struct Aimd {
    pub start: usize,
    pub cut: f64,
    pub grow: f64,
    pub gain: f64,
    pub rounds: usize,
}

pub struct Window {
    pub max: usize,
    limit: usize,
    aimd: Aimd,
    cuts: u64,
    settle: usize,
    waiting: bool,
    generation: u64,
    first_ack: Option<Instant>,
    bytes: u64,
    acks: usize,
    previous: Option<(usize, f64)>,
}

impl Window {
    pub fn new(aimd: Aimd, max: usize) -> Self {
        Self {
            max,
            limit: aimd.start.min(max),
            aimd,
            cuts: 0,
            settle: 0,
            waiting: false,
            generation: 0,
            first_ack: None,
            bytes: 0,
            acks: 0,
            previous: None,
        }
    }

    pub fn admits(&self, inflight: usize) -> bool {
        inflight < self.limit
    }

    pub fn backlogged(&mut self) {
        self.waiting = true;
    }

    pub fn slot(&self) -> Slot {
        Slot {
            generation: self.generation,
            cut: self.cuts,
        }
    }

    pub fn reset(&mut self) {
        self.generation += 1;
        self.first_ack = None;
        self.bytes = 0;
        self.acks = 0;
        self.waiting = false;
    }

    pub fn success(&mut self, slot: Slot, bytes: u64, now: Instant) {
        if slot.cut == self.cuts {
            self.settle = self.settle.saturating_sub(1);
        }

        // A stale slot, or a full window with no probe to judge, has nothing to measure.
        if slot.generation != self.generation || (self.limit == self.max && self.previous.is_none())
        {
            return;
        }

        let start = match self.first_ack {
            Some(start) => start,
            None => {
                self.first_ack = Some(now);
                return;
            }
        };

        self.bytes += bytes;
        self.acks += 1;
        let startup = self.cuts == 0;
        let rounds = match startup {
            true => 1,
            false => self.aimd.rounds,
        };
        if self.acks < self.limit.saturating_mul(rounds) || now == start {
            return;
        }

        let rate = self.bytes as f64 / now.duration_since(start).as_secs_f64();
        let measured = self.limit;
        if let Some((limit, baseline)) = self.previous.take() {
            if !self.waiting || rate < baseline * (1.0 + self.aimd.gain) {
                self.limit = limit;
            }
        }
        if self.limit == measured && self.waiting && self.limit < self.max {
            self.previous = (!startup).then_some((self.limit, rate));
            let step = match startup {
                true => self.limit.max(self.max.isqrt().saturating_sub(1)),
                false => (self.limit as f64 * self.aimd.grow).ceil() as usize,
            };
            self.limit = self.limit.saturating_add(step).min(self.max);
        }

        debug!(
            measured,
            bytes_per_sec = rate,
            limit = self.limit,
            "upsert window probe"
        );
        self.reset();
    }

    pub fn throttled(&mut self, slot: Slot) {
        if slot.cut == self.cuts {
            self.settle = self.settle.saturating_sub(1);
            if self.settle == 0 {
                self.limit = ((self.limit as f64 * self.aimd.cut) as usize).max(1);
                self.previous = None;
                self.reset();
                self.cuts += 1;
                self.settle = self.limit;
                debug!(limit = self.limit, cuts = self.cuts, "upsert window cut");
            }
        }
    }
}

/// An attempt's place in the window, taken when it is sent.
#[derive(Clone, Copy)]
pub struct Slot {
    generation: u64,
    cut: u64,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rstest::rstest;

    use super::*;

    const AIMD: Aimd = Aimd {
        start: 1,
        cut: 0.9,
        grow: 0.1,
        gain: 0.05,
        rounds: 3,
    };

    /// Responses of `bytes` each, 100 ms apart, until the window is judged.
    fn judged(window: &mut Window, now: &mut Instant, bytes: u64) {
        window.backlogged();
        let generation = window.generation;
        for _ in 0..=window.limit * window.aimd.rounds {
            *now += Duration::from_millis(100);
            window.success(window.slot(), bytes, *now);
            if window.generation != generation {
                return;
            }
        }
        panic!("window did not complete a judgement");
    }

    #[rstest]
    #[case::one_window_in_startup(0, 5)]
    #[case::rounds_after_a_cut(1, 13)]
    fn responses_before_a_judgement(#[case] cuts: u64, #[case] responses: usize) {
        let mut window = Window::new(AIMD, 64);
        (window.limit, window.cuts) = (4, cuts);
        window.backlogged();
        let mut now = Instant::now();
        for _ in 1..responses {
            now += Duration::from_millis(100);
            window.success(window.slot(), 100, now);
            assert_eq!(window.generation, 0);
        }
        now += Duration::from_millis(100);
        window.success(window.slot(), 100, now);
        assert_eq!(window.generation, 1);
    }

    #[test]
    fn opens_at_start_within_max() {
        let start = |start, max| Window::new(Aimd { start, ..AIMD }, max).limit;
        assert_eq!((start(8, 64), start(8, 2)), (8, 2));
    }

    #[rstest]
    #[case::flat_rate(100, 2)]
    #[case::below_gain(103, 2)]
    #[case::throughput_grew(130, 4)]
    #[case::throughput_fell(90, 2)]
    fn throughput_probe(#[case] bytes: u64, #[case] expected: usize) {
        let mut window = Window::new(AIMD, 8);
        (window.limit, window.cuts) = (2, 1);
        let mut now = Instant::now();
        for size in [100, bytes] {
            judged(&mut window, &mut now, size);
        }
        assert_eq!(window.limit, expected);
    }

    #[test]
    fn startup_doubles_until_throttled() {
        let mut window = Window::new(AIMD, 128);
        let mut now = Instant::now();
        for (expected, bytes) in [(11, 100), (22, 90), (44, 90)] {
            judged(&mut window, &mut now, bytes);
            assert_eq!(window.limit, expected);
        }
        window.throttled(window.slot());
        assert_eq!(window.limit, 39);
        for (expected, bytes) in [(43, 100), (39, 103)] {
            judged(&mut window, &mut now, bytes);
            assert_eq!(window.limit, expected);
        }
    }

    #[test]
    fn throttle_invalidates_probe() {
        let mut window = Window::new(AIMD, 64);
        window.limit = 20;
        let stale = window.slot();
        window.previous = Some((10, 1.0));
        window.throttled(stale);
        window.throttled(stale);
        assert_eq!(window.limit, 18);
        assert!(window.previous.is_none());
        for _ in 0..18 {
            window.success(window.slot(), 100, Instant::now());
        }
        window.throttled(window.slot());
        assert_eq!(window.limit, 16);
        assert_eq!(window.acks, 0);
    }

    #[test]
    fn source_limited_window_stays_put() {
        let mut window = Window::new(AIMD, 8);
        for _ in 0..10 {
            window.success(window.slot(), 100, Instant::now());
        }
        assert_eq!(window.limit, 1);
        window.throttled(window.slot());
        assert!(window.admits(0));
    }
}
