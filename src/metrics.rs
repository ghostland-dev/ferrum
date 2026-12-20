//! Lock-free counters and histograms, rendered in the Prometheus text format
//! and as JSON for the dashboard. No metrics crate is needed.

use std::{
    fmt::Write as _,
    sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

/// Bucket upper bounds in seconds, tuned for LLM latencies (milliseconds to minutes).
pub const BUCKETS: [f64; 15] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
];

pub struct Histogram {
    buckets: [AtomicU64; BUCKETS.len()],
    count: AtomicU64,
    sum_us: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    pub fn observe(&self, d: Duration) {
        let s = d.as_secs_f64();
        // Non-cumulative storage; cumulated when rendered.
        if let Some(i) = BUCKETS.iter().position(|&b| s <= b) {
            self.buckets[i].fetch_add(1, Relaxed);
        }
        self.count.fetch_add(1, Relaxed);
        self.sum_us.fetch_add(d.as_micros() as u64, Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Relaxed)
    }

    /// Approximate quantile from the buckets (upper bound of the bucket that contains it).
    pub fn quantile(&self, q: f64) -> Option<f64> {
        let total = self.count();
        if total == 0 {
            return None;
        }
        let target = (total as f64 * q).ceil() as u64;
        let mut acc = 0;
        for (i, b) in self.buckets.iter().enumerate() {
            acc += b.load(Relaxed);
            if acc >= target {
                return Some(BUCKETS[i]);
            }
        }
        Some(f64::INFINITY)
    }

    pub fn render(&self, o: &mut String, name: &str, labels: &str) {
        let sep = if labels.is_empty() { "" } else { "," };
        let mut acc = 0;
        for (i, b) in self.buckets.iter().enumerate() {
            acc += b.load(Relaxed);
            let _ = writeln!(
                o,
                "{name}_bucket{{{labels}{sep}le=\"{}\"}} {acc}",
                BUCKETS[i]
            );
        }
        let count = self.count();
        let _ = writeln!(o, "{name}_bucket{{{labels}{sep}le=\"+Inf\"}} {count}");
        let braces = if labels.is_empty() {
            String::new()
        } else {
            format!("{{{labels}}}")
        };
        let _ = writeln!(
            o,
            "{name}_sum{braces} {}",
            self.sum_us.load(Relaxed) as f64 / 1e6
        );
        let _ = writeln!(o, "{name}_count{braces} {count}");
    }
}

#[derive(Default)]
pub struct Counter(AtomicU64);
impl Counter {
    pub fn inc(&self) {
        self.0.fetch_add(1, Relaxed);
    }
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Relaxed)
    }
}

pub struct Metrics {
    pub started: Instant,
    pub requests: Counter,
    pub proxied: Counter,
    pub upstream_errors: Counter,
    pub failovers: Counter,
    pub rate_limited: Counter,
    pub unauthorized: Counter,
    pub in_flight: AtomicI64,
    pub active_streams: AtomicI64,
    pub cache_hits: Counter,
    pub cache_misses: Counter,
    pub redis_errors: Counter,
    pub health_check_failures: Counter,
    pub reloads: Counter,
    pub reload_errors: Counter,
    /// Responses with token usage but no price for their model (with a price table).
    pub unpriced: Counter,
    pub request_duration: Histogram,
    pub next_id: AtomicU64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            requests: Counter::default(),
            proxied: Counter::default(),
            upstream_errors: Counter::default(),
            failovers: Counter::default(),
            rate_limited: Counter::default(),
            unauthorized: Counter::default(),
            in_flight: AtomicI64::new(0),
            active_streams: AtomicI64::new(0),
            cache_hits: Counter::default(),
            cache_misses: Counter::default(),
            redis_errors: Counter::default(),
            health_check_failures: Counter::default(),
            reloads: Counter::default(),
            reload_errors: Counter::default(),
            unpriced: Counter::default(),
            request_duration: Histogram::default(),
            next_id: AtomicU64::new(0),
        }
    }
}

impl Metrics {
    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

/// Escapes a Prometheus label value.
pub fn label(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// Escapes a JSON string value.
pub fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o
}

pub fn header(o: &mut String, name: &str, help: &str, kind: &str) {
    let _ = writeln!(o, "# HELP {name} {help}\n# TYPE {name} {kind}");
}

pub fn single(o: &mut String, name: &str, help: &str, kind: &str, v: impl std::fmt::Display) {
    header(o, name, help, kind);
    let _ = writeln!(o, "{name} {v}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_renders_cumulative_buckets() {
        let h = Histogram::default();
        h.observe(Duration::from_millis(3));
        h.observe(Duration::from_millis(40));
        h.observe(Duration::from_secs(1000));
        let mut o = String::new();
        h.render(&mut o, "x", "backend=\"a\"");
        assert!(o.contains("x_bucket{backend=\"a\",le=\"0.005\"} 1"));
        assert!(o.contains("x_bucket{backend=\"a\",le=\"0.05\"} 2"));
        assert!(o.contains("x_bucket{backend=\"a\",le=\"300\"} 2"));
        assert!(o.contains("x_bucket{backend=\"a\",le=\"+Inf\"} 3"));
        assert!(o.contains("x_count{backend=\"a\"} 3"));
        assert_eq!(h.quantile(0.5), Some(0.05));
    }

    #[test]
    fn histogram_without_labels() {
        let h = Histogram::default();
        h.observe(Duration::from_millis(1));
        let mut o = String::new();
        h.render(&mut o, "y", "");
        assert!(o.contains("y_bucket{le=\"0.005\"} 1"));
        assert!(o.contains("y_count 1"));
    }

    #[test]
    fn escaping() {
        assert_eq!(json_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(label("a\"b\nc"), "a\\\"b\\nc");
    }
}
