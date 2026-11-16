//! Rolling history of one live value, plus the sparkline path for it.

use std::collections::VecDeque;

pub struct History {
    window_s: f64,
    points: VecDeque<(f64, f64)>,
}

pub struct Stats {
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    /// Change per minute over the last ~10 s.
    pub rate_per_min: Option<f64>,
}

impl History {
    pub fn new(window_s: f64) -> Self {
        History { window_s, points: VecDeque::new() }
    }

    pub fn push(&mut self, t: f64, v: f64) {
        self.points.push_back((t, v));
        while self.points.front().is_some_and(|(t0, _)| t - t0 > self.window_s) {
            self.points.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    pub fn stats(&self) -> Option<Stats> {
        let n = self.points.len();
        if n == 0 {
            return None;
        }
        let (mut min, mut max, mut sum) = (f64::MAX, f64::MIN, 0.0);
        for &(_, v) in &self.points {
            min = min.min(v);
            max = max.max(v);
            sum += v;
        }
        let (t1, v1) = *self.points.back().unwrap();
        let rate_per_min = self
            .points
            .iter()
            .find(|(t, _)| t1 - t <= 10.0)
            .filter(|(t0, _)| t1 - t0 > 2.0)
            .map(|(t0, v0)| (v1 - v0) / (t1 - t0) * 60.0);
        Some(Stats { min, max, avg: sum / n as f64, rate_per_min })
    }

    /// Seconds shown on the chart: the data span, at least 30 s, at most the window.
    pub fn span(&self, now: f64) -> f64 {
        let first = self.points.front().map(|p| p.0).unwrap_or(now);
        (now - first).clamp(30.0, self.window_s)
    }

    /// SVG path commands (line, filled area) in a 0..100 × 0..40 viewbox,
    /// x = time over the span ending now, y = value scaled to the data range.
    pub fn paths(&self, now: f64) -> (String, String) {
        if self.points.len() < 2 {
            return (String::new(), String::new());
        }
        let span = self.span(now);
        let s = self.stats().unwrap();
        let pad = ((s.max - s.min) * 0.15).max(2.0);
        let (lo, hi) = (s.min - pad, s.max + pad);
        let xy = |&(t, v): &(f64, f64)| {
            let x = (100.0 - (now - t) / span * 100.0).clamp(0.0, 100.0);
            let y = 38.0 - (v - lo) / (hi - lo) * 36.0;
            (x, y)
        };
        let pts: Vec<(f64, f64)> = self.points.iter().map(xy).collect();
        let mut line = String::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            line.push_str(&format!("{} {x:.2} {y:.2} ", if i == 0 { "M" } else { "L" }));
        }
        let (x0, _) = pts[0];
        let (x1, _) = pts[pts.len() - 1];
        let area = format!("{line}L {x1:.2} 40 L {x0:.2} 40 Z");
        (line.trim_end().to_string(), area)
    }
}
