use std::time::Instant;

use tracing::debug;

/// The adaptive window starts at one upsert.
/// A probe grows the window, is judged over `rounds` windows and stays when throughput rose by
/// the fraction `gain`. Probes double the window until one does not stay, then add a fraction
/// `grow`. A throttle retains `cut` of the window and ends doubling. At its cap the window is
/// still measured, so every period logs its rate.
#[derive(Clone, Copy, Debug)]
pub struct Aimd {
    pub cut: f64,
    pub grow: f64,
    pub gain: f64,
    pub rounds: usize,
}

impl Default for Aimd {
    fn default() -> Self {
        Aimd {
            cut: 0.9,
            grow: 0.1,
            gain: 0.05,
            rounds: 3,
        }
    }
}

pub struct Window {
    max: usize,
    limit: usize,
    aimd: Option<Aimd>,
    generation: u64,
    last_cut: u64,
    doubling: bool,
    settle: usize,
    waiting: bool,
    first_ack: Option<Instant>,
    bytes: u64,
    acks: usize,
    previous: Option<(usize, f64)>,
}

impl Window {
    pub fn new(aimd: Option<Aimd>, max: usize) -> Self {
        Self {
            max,
            limit: if aimd.is_some() { 1 } else { max },
            aimd,
            generation: 0,
            last_cut: 0,
            doubling: true,
            settle: 0,
            waiting: false,
            first_ack: None,
            bytes: 0,
            acks: 0,
            previous: None,
        }
    }

    pub fn can_buffer(&self, total: usize) -> bool {
        total < self.max
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn has_capacity(&self, inflight: usize) -> bool {
        inflight < self.limit
    }

    /// Only ready work held back by the window counts toward growth.
    pub fn try_admit(&mut self, inflight: usize) -> bool {
        let admitted = self.has_capacity(inflight);
        self.waiting |= !admitted;
        admitted
    }

    fn reset(&mut self) {
        self.generation += 1;
        self.first_ack = None;
        self.bytes = 0;
        self.acks = 0;
        self.waiting = false;
    }

    pub fn success(&mut self, generation: u64, bytes: u64, now: Instant) {
        let Some(aimd) = self.aimd else { return };
        if generation >= self.last_cut {
            self.settle = self.settle.saturating_sub(1);
        }

        if generation != self.generation {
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
        if self.acks < self.limit.saturating_mul(aimd.rounds) || now == start {
            return;
        }

        let rate = self.bytes as f64 / now.duration_since(start).as_secs_f64();
        let measured = self.limit;
        if let Some((limit, baseline)) = self.previous.take() {
            if rate < baseline * (1.0 + aimd.gain) {
                self.limit = limit;
                self.doubling = false;
            }
        }
        if self.limit == measured && self.waiting && self.limit < self.max {
            self.previous = Some((self.limit, rate));
            let step = match self.doubling {
                true => self.limit,
                false => (self.limit as f64 * aimd.grow).ceil() as usize,
            };
            self.limit = self.limit.saturating_add(step).min(self.max);
        }

        debug!(
            measured,
            bytes_per_sec = rate,
            limit = self.limit,
            waiting = self.waiting,
            "upsert window probe"
        );
        self.reset();
    }

    pub fn throttled(&mut self, generation: u64) {
        let Some(aimd) = self.aimd else { return };
        if generation >= self.last_cut {
            self.settle = self.settle.saturating_sub(1);
            if self.settle == 0 {
                self.limit = ((self.limit as f64 * aimd.cut) as usize).max(1);
                self.previous = None;
                self.doubling = false;
                self.reset();
                self.last_cut = self.generation;
                self.settle = self.limit;
                debug!(limit = self.limit, "upsert window cut");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rstest::rstest;

    use super::*;

    /// Responses of `bytes` each, 100 ms apart, until the window is judged.
    fn judged(window: &mut Window, now: &mut Instant, bytes: u64) {
        assert!(!window.try_admit(window.limit));
        assert!(window.try_admit(window.limit - 1));
        let generation = window.generation();
        for _ in 0..=window.limit * window.aimd.unwrap().rounds {
            assert_eq!(window.generation(), generation);
            *now += Duration::from_millis(100);
            window.success(generation, bytes, *now);
        }
        assert_eq!(window.generation(), generation + 1);
    }

    #[test]
    fn fixed_window_skips_probes_and_cuts() {
        let mut window = Window::new(None, 8);
        for _ in 0..32 {
            window.success(0, 100, Instant::now());
        }
        window.throttled(0);
        assert_eq!(window.limit, 8);
        assert_eq!(window.generation(), 0);
    }

    #[rstest]
    #[case::flat_rate(100, 2)]
    #[case::below_gain(103, 2)]
    #[case::throughput_grew(130, 4)]
    #[case::throughput_fell(90, 2)]
    fn throughput_probe(#[case] bytes: u64, #[case] expected: usize) {
        let mut window = Window::new(Some(Aimd::default()), 8);
        (window.limit, window.doubling) = (2, false);
        let mut now = Instant::now();
        for size in [100, bytes] {
            judged(&mut window, &mut now, size);
        }
        assert_eq!(window.limit, expected);
    }

    #[rstest]
    #[case::measured_at_cap(2, &[(Some(100), 2), (Some(200), 2), (Some(400), 2)])]
    #[case::doubles_until_flat(128, &[(Some(100), 2), (Some(200), 4), (Some(400), 8), (Some(410), 4), (Some(410), 5), (Some(500), 6)])]
    #[case::throttle_ends_doubling(128, &[(Some(100), 2), (Some(200), 4), (Some(400), 8), (None, 7), (Some(100), 8), (Some(103), 7)])]
    fn growth(#[case] max: usize, #[case] steps: &[(Option<u64>, usize)]) {
        let mut window = Window::new(Some(Aimd::default()), max);
        let mut now = Instant::now();
        for &(bytes, expected) in steps {
            match bytes {
                Some(bytes) => judged(&mut window, &mut now, bytes),
                None => window.throttled(window.generation),
            }
            assert_eq!(window.limit, expected);
        }
    }

    #[test]
    fn throttle_invalidates_probe() {
        let mut window = Window::new(Some(Aimd::default()), 64);
        window.limit = 10;
        let stale = window.generation;
        let mut now = Instant::now();
        judged(&mut window, &mut now, 100);
        window.success(stale, 100, now);
        assert!(window.first_ack.is_none());
        assert_eq!(window.limit, 20);
        window.throttled(stale);
        window.throttled(stale);
        assert_eq!(window.limit, 18);
        assert!(window.previous.is_none());
        window.success(stale, 100, now);
        for _ in 0..16 {
            window.success(window.generation, 100, Instant::now());
        }
        window.throttled(window.generation);
        assert_eq!(window.limit, 18);
        window.throttled(stale);
        assert_eq!(window.limit, 18);
        window.throttled(window.generation);
        assert_eq!(window.limit, 16);
        assert_eq!(window.acks, 0);
    }

    #[test]
    fn source_limited_window_stays_put() {
        let mut window = Window::new(Some(Aimd::default()), 8);
        for _ in 0..10 {
            assert!(window.try_admit(0));
            assert!(!window.has_capacity(1));
            window.success(window.generation(), 100, Instant::now());
        }
        assert_eq!(window.limit, 1);
        window.throttled(window.generation());
        assert!(window.try_admit(0));
    }
}
