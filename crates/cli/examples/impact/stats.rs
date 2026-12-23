//! Paired differences with a bootstrap interval, and the random numbers of the
//! whole evaluation: the same seed gives the same report.

/// `SplitMix64`, seeded with text so that each decision has its own stream and
/// one more draw somewhere does not shift the others.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64, stream: &str) -> Self {
        let hash = stream.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let mut random = Self(hash ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        random.next();
        random
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit.max(1) as u64).unwrap_or(0)
    }

    /// Uniform in `[0, 1)`.
    #[allow(clippy::cast_precision_loss)]
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn chance(&mut self, probability: f64) -> bool {
        self.unit() < probability
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub mean: f64,
    pub low: f64,
    pub high: f64,
}

impl Interval {
    pub fn excludes_zero(self) -> bool {
        self.low > 0.0 || self.high < 0.0
    }
}

const RESAMPLES: usize = 10_000;

#[allow(clippy::cast_precision_loss)]
pub fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// The mean of the differences, grouped by task, and its 95 % interval. Tasks
/// are drawn again, then the repetitions of each: repeating one task many times
/// says little about the next one, and an interval over the runs alone would
/// hide that.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn bootstrap(by_task: &[Vec<f64>], seed: u64) -> Interval {
    let by_task: Vec<&Vec<f64>> = by_task.iter().filter(|runs| !runs.is_empty()).collect();
    let of_tasks = |tasks: Vec<f64>| mean(&tasks);
    let observed = of_tasks(by_task.iter().map(|runs| mean(runs)).collect());
    if by_task.is_empty() {
        return Interval {
            mean: 0.0,
            low: 0.0,
            high: 0.0,
        };
    }
    let mut random = Random::new(seed, "bootstrap");
    let mut means: Vec<f64> = (0..RESAMPLES)
        .map(|_| {
            of_tasks(
                (0..by_task.len())
                    .map(|_| {
                        let runs = by_task[random.below(by_task.len())];
                        let drawn: Vec<f64> = (0..runs.len())
                            .map(|_| runs[random.below(runs.len())])
                            .collect();
                        mean(&drawn)
                    })
                    .collect(),
            )
        })
        .collect();
    means.sort_by(f64::total_cmp);
    let at = |share: f64| means[((RESAMPLES - 1) as f64 * share).round() as usize];
    Interval {
        mean: observed,
        low: at(0.025),
        high: at(0.975),
    }
}
