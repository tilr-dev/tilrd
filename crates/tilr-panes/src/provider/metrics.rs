//! `metrics.text` (design D8 of `panes-out-of-core`): the pane families of the
//! server's `/metrics`, measured by the pane provider, in the Prometheus text
//! exposition format (0.0.4). The names are the server's: `tilrd_panes`,
//! `tilrd_pane_*_total`, `tilrd_route_input_seconds`.

use std::fmt::{Display, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Upper bounds of the histogram buckets: nanoseconds, and as written in `le`.
const BUCKETS: [(u64, &str); 11] = [
    (50_000, "0.00005"),
    (100_000, "0.0001"),
    (250_000, "0.00025"),
    (500_000, "0.0005"),
    (1_000_000, "0.001"),
    (2_500_000, "0.0025"),
    (5_000_000, "0.005"),
    (10_000_000, "0.01"),
    (25_000_000, "0.025"),
    (50_000_000, "0.05"),
    (100_000_000, "0.1"),
];

/// A histogram of durations that any task can add to.
#[derive(Default)]
pub struct Histogram {
    /// Observations per bucket, not cumulative; the last one is `+Inf`.
    counts: [AtomicU64; BUCKETS.len() + 1],
    sum_ns: AtomicU64,
}

impl Histogram {
    pub fn observe(&self, duration: Duration) {
        let ns = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let bucket = BUCKETS
            .iter()
            .position(|&(bound, _)| ns <= bound)
            .unwrap_or(BUCKETS.len());
        self.counts[bucket].fetch_add(1, Ordering::Relaxed);
        self.sum_ns.fetch_add(ns, Ordering::Relaxed);
    }
}

/// What the tasks moving packets measure.
#[derive(Default)]
pub struct Metrics {
    /// A caller's input: taken by the provider to written to the pane process.
    pub route_input: Histogram,
}

/// What the `pane.output` streams of one pane count, each on its own task: frames
/// sent and skipped, one per frame and stream.
#[derive(Default, Debug)]
pub struct FrameTally {
    pub sent: AtomicU64,
    pub skipped: AtomicU64,
}

impl FrameTally {
    pub fn sent(&self) {
        self.sent.fetch_add(1, Ordering::Relaxed);
    }

    pub fn skipped(&self) {
        self.skipped.fetch_add(1, Ordering::Relaxed);
    }

    /// `counters` with the streams' frames.
    pub fn added_to(&self, counters: PaneCounters) -> PaneCounters {
        PaneCounters {
            frames_sent: self.sent.load(Ordering::Relaxed),
            frames_skipped: self.skipped.load(Ordering::Relaxed),
            ..counters
        }
    }
}

/// What the provider counts for one pane.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct PaneCounters {
    /// Frames the pane process sent, and their bytes.
    pub frames: u64,
    pub frame_bytes: u64,
    /// Frames handed to `pane.output` readers, one per frame and reader.
    pub frames_sent: u64,
    /// Frames a lagging reader skipped, one per frame and reader.
    pub frames_skipped: u64,
    /// Input passed to the pane, and its bytes.
    pub input: u64,
    pub input_bytes: u64,
}

/// The text of `metrics.text`: the panes (`(id, counters)`) and the input route.
pub fn render(panes: &[(String, PaneCounters)], metrics: &Metrics) -> String {
    let mut out = Exposition::default();
    out.family("tilrd_panes", "gauge", "Panes running.");
    out.sample("tilrd_panes", &[], panes.len());
    type Counter = fn(&PaneCounters) -> u64;
    let per_pane: [(&str, &str, Counter); 6] = [
        (
            "tilrd_pane_frames_total",
            "Frames the pane produced.",
            |c| c.frames,
        ),
        (
            "tilrd_pane_frame_bytes_total",
            "Bytes of the frames the pane produced, as routed (once per frame).",
            |c| c.frame_bytes,
        ),
        (
            "tilrd_pane_frames_sent_total",
            "Frames handed to clients, one per frame and client.",
            |c| c.frames_sent,
        ),
        (
            "tilrd_pane_frames_skipped_total",
            "Frames not sent to a client that lagged (it got the whole screen later), one per frame and client.",
            |c| c.frames_skipped,
        ),
        (
            "tilrd_pane_input_total",
            "Input packets (key, mouse, paste, raw, scroll) passed to the pane.",
            |c| c.input,
        ),
        (
            "tilrd_pane_input_bytes_total",
            "Bytes of the input packets passed to the pane.",
            |c| c.input_bytes,
        ),
    ];
    for (name, help, value) in per_pane {
        out.family(name, "counter", help);
        for (id, counters) in panes {
            out.sample(name, &[("pane", id)], value(counters));
        }
    }
    out.histogram(
        "tilrd_route_input_seconds",
        "From the pane provider taking a caller's input to its write to the pane process returning.",
        &metrics.route_input,
    );
    out.text
}

/// Prometheus text exposition, written by hand.
#[derive(Default)]
struct Exposition {
    text: String,
}

impl Exposition {
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        let help = help.replace('\\', "\\\\").replace('\n', "\\n");
        let _ = writeln!(self.text, "# HELP {name} {help}");
        let _ = writeln!(self.text, "# TYPE {name} {kind}");
    }

    fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: impl Display) {
        self.text.push_str(name);
        if !labels.is_empty() {
            self.text.push('{');
            for (i, (label, value)) in labels.iter().enumerate() {
                if i > 0 {
                    self.text.push(',');
                }
                let _ = write!(self.text, "{label}=\"");
                for c in value.chars() {
                    match c {
                        '\\' => self.text.push_str("\\\\"),
                        '"' => self.text.push_str("\\\""),
                        '\n' => self.text.push_str("\\n"),
                        c => self.text.push(c),
                    }
                }
                self.text.push('"');
            }
            self.text.push('}');
        }
        let _ = writeln!(self.text, " {value}");
    }

    fn histogram(&mut self, name: &str, help: &str, histogram: &Histogram) {
        self.family(name, "histogram", help);
        let bucket = format!("{name}_bucket");
        let mut cumulative = 0u64;
        for (i, (_, le)) in BUCKETS.iter().enumerate() {
            cumulative += histogram.counts[i].load(Ordering::Relaxed);
            self.sample(&bucket, &[("le", le)], cumulative);
        }
        cumulative += histogram.counts[BUCKETS.len()].load(Ordering::Relaxed);
        self.sample(&bucket, &[("le", "+Inf")], cumulative);
        let sum = histogram.sum_ns.load(Ordering::Relaxed) as f64 / 1e9;
        self.sample(&format!("{name}_sum"), &[], sum);
        self.sample(&format!("{name}_count"), &[], cumulative);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_families_keep_the_servers_names() {
        let metrics = Metrics::default();
        metrics.route_input.observe(Duration::from_micros(60));
        let counters = PaneCounters {
            frames: 3,
            frame_bytes: 300,
            input: 4,
            input_bytes: 40,
            ..Default::default()
        };
        let text = render(&[("p1".into(), counters)], &metrics);
        for line in [
            "# TYPE tilrd_panes gauge",
            "tilrd_panes 1",
            "tilrd_pane_frames_total{pane=\"p1\"} 3",
            "tilrd_pane_frame_bytes_total{pane=\"p1\"} 300",
            "tilrd_pane_input_total{pane=\"p1\"} 4",
            "tilrd_pane_input_bytes_total{pane=\"p1\"} 40",
            "tilrd_route_input_seconds_bucket{le=\"0.0001\"} 1",
            "tilrd_route_input_seconds_count 1",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} not in\n{text}");
        }
    }
}
