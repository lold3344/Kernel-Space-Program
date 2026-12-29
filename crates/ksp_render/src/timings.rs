use std::{fmt, time::Duration};

const SAMPLE_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy)]
#[repr(usize)]
pub(crate) enum Metric {
    FrameFence,
    ImageAcquire,
    Submit,
    Present,
    RenderAttempt,
    UploadWait,
    ResizeWait,
    RetirementWait,
    TeardownWait,
}

const METRICS: [(Metric, &str); 9] = [
    (Metric::FrameFence, "frame-slot fence wait"),
    (Metric::ImageAcquire, "swapchain image acquire"),
    (Metric::Submit, "queue submit"),
    (Metric::Present, "queue present"),
    (Metric::RenderAttempt, "overall render attempt"),
    (Metric::UploadWait, "upload queue wait"),
    (Metric::ResizeWait, "resize queue wait"),
    (Metric::RetirementWait, "scene retirement fence wait"),
    (Metric::TeardownWait, "device teardown wait"),
];

#[derive(Clone)]
struct Aggregate {
    samples: [u64; SAMPLE_CAPACITY],
    next: usize,
    retained: usize,
    total: u64,
    total_ns: u128,
    max_ns: u64,
}

impl Default for Aggregate {
    fn default() -> Self {
        Self {
            samples: [0; SAMPLE_CAPACITY],
            next: 0,
            retained: 0,
            total: 0,
            total_ns: 0,
            max_ns: 0,
        }
    }
}

impl Aggregate {
    fn record(&mut self, elapsed: Duration) {
        let ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        self.samples[self.next] = ns;
        self.next = (self.next + 1) % SAMPLE_CAPACITY;
        self.retained = (self.retained + 1).min(SAMPLE_CAPACITY);
        self.total = self.total.saturating_add(1);
        self.total_ns = self.total_ns.saturating_add(u128::from(ns));
        self.max_ns = self.max_ns.max(ns);
    }

    fn recent_samples(&self) -> ([u64; SAMPLE_CAPACITY], usize) {
        let mut values = [0; SAMPLE_CAPACITY];
        let first = (self.next + SAMPLE_CAPACITY - self.retained) % SAMPLE_CAPACITY;
        for (offset, value) in values[..self.retained].iter_mut().enumerate() {
            *value = self.samples[(first + offset) % SAMPLE_CAPACITY];
        }
        (values, self.retained)
    }
}

/// Bounded CPU-side renderer timing data. Percentiles use the most recent
/// `retained_samples` values (up to 256); total count, mean and max cover all
/// observations since construction. Collectors do not allocate while recording.
#[derive(Clone)]
pub struct RenderTimings {
    metrics: [Aggregate; METRICS.len()],
    enabled: bool,
    presented: u64,
    skipped: u64,
    errors: u64,
}

impl RenderTimings {
    /// Enables collection only when `KSP_RENDER_TIMINGS=1` is present.
    pub fn from_env() -> Self {
        Self::new(std::env::var_os("KSP_RENDER_TIMINGS").is_some_and(|v| v == "1"))
    }

    pub fn new(enabled: bool) -> Self {
        Self {
            metrics: std::array::from_fn(|_| Aggregate::default()),
            enabled,
            presented: 0,
            skipped: 0,
            errors: 0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn record(&mut self, metric: Metric, elapsed: Duration) {
        if self.enabled {
            self.metrics[metric as usize].record(elapsed);
        }
    }

    pub(crate) fn frame(
        &mut self,
        result: &Result<super::window::FrameStatus, super::window::WindowError>,
    ) {
        if !self.enabled {
            return;
        }
        match result {
            Ok(super::window::FrameStatus::Presented) => self.presented += 1,
            Ok(super::window::FrameStatus::Skipped) => self.skipped += 1,
            Err(_) => self.errors += 1,
        }
    }

    pub fn report(&self) -> String {
        let mut out = format!(
            "ksp_render timings (CPU wall-clock duration around host calls; opt-in; sample ring capacity {SAMPLE_CAPACITY})\nframes: presented={}, skipped={}, errors={}\n",
            self.presented, self.skipped, self.errors
        );
        for (metric, label) in METRICS {
            let a = &self.metrics[metric as usize];
            if a.total == 0 {
                out.push_str(&format!("{label}: calls=0 samples=0\n"));
                continue;
            }
            let (mut values, retained) = a.recent_samples();
            debug_assert_eq!(retained, a.retained);
            values[..retained].sort_unstable();
            let percentile = |p: usize| -> u64 {
                let index = p.saturating_mul(retained.saturating_sub(1)).div_ceil(100);
                values[index]
            };
            let mean = a.total_ns / u128::from(a.total);
            out.push_str(&format!(
                "{label}: calls={} retained_samples={}/{} mean={} p50={} p95={} p99={} max={} (us)\n",
                a.total,
                a.retained,
                a.total,
                mean / 1_000,
                percentile(50) / 1_000,
                percentile(95) / 1_000,
                percentile(99) / 1_000,
                a.max_ns / 1_000,
            ));
        }
        out
    }
}

impl fmt::Debug for RenderTimings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.report())
    }
}

#[cfg(test)]
mod tests {
    use super::{Metric, RenderTimings, SAMPLE_CAPACITY};
    use std::time::Duration;

    #[test]
    fn report_has_counts_percentiles_and_bounded_recent_window() {
        let mut timings = RenderTimings::new(true);
        for micros in 1..=(SAMPLE_CAPACITY as u64 + 1) {
            timings.record(Metric::FrameFence, Duration::from_micros(micros));
        }
        let report = timings.report();
        assert!(report.contains("frame-slot fence wait: calls=257 retained_samples=256/257"));
        assert!(report.contains("p50=130"));
        assert!(report.contains("p95=245"));
        assert!(report.contains("p99=255"));
    }

    #[test]
    fn report_uses_recent_samples_after_ring_wrap() {
        let mut timings = RenderTimings::new(true);
        for micros in 1..=(SAMPLE_CAPACITY as u64 + 2) {
            timings.record(Metric::FrameFence, Duration::from_micros(micros));
        }
        let report = timings.report();
        assert!(report.contains("frame-slot fence wait: calls=258 retained_samples=256/258"));
        assert!(report.contains("mean=129"));
        assert!(report.contains("p50=131"));
        assert!(report.contains("p95=246"));
        assert!(report.contains("p99=256"));
        assert!(report.contains("max=258"));
    }

    #[test]
    fn disabled_collector_does_not_record() {
        let mut timings = RenderTimings::new(false);
        timings.record(Metric::FrameFence, Duration::from_secs(1));
        assert!(
            timings
                .report()
                .contains("frame-slot fence wait: calls=0 samples=0")
        );
    }
}
