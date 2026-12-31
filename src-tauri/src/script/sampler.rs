//! Funscript sampling: pchip (Fritsch-Carlson) and linear interpolation.
//!
//! Port of coyote-socket-web `interpolate.ts` + `sampler.ts`.
//!
//! **Why pchip is the default.** A natural or Catmull-Rom cubic through
//! funscript points overshoots: between two actions the curve can leave the
//! interval bounded by them, driving the device past a position the script
//! never asked for. Piecewise Cubic Hermite Interpolation with Fritsch-Carlson
//! tangents is shape-preserving: every sample stays within the interval spanned
//! by its two bracketing points. Matches SciPy's `PchipInterpolator`, including
//! its endpoint handling.
//!
//! Outside the scripted range the sampler holds the end values (zero is a
//! *position*, not an absence). `sample()` never panics, never allocates, and
//! always returns a finite value in 0..=1, including for NaN input.

use serde::{Deserialize, Serialize};

use super::funscript::Funscript;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Interpolation {
    #[default]
    Pchip,
    Linear,
}

/// Fritsch-Carlson tangents. `xs` must be strictly increasing.
pub fn compute_pchip_tangents(xs: &[f64], ys: &[f64], out: &mut [f64]) {
    let n = xs.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        out[0] = 0.0;
        return;
    }
    if n == 2 {
        // Two points admit exactly one shape-preserving answer: the line.
        let slope = (ys[1] - ys[0]) / (xs[1] - xs[0]);
        out[0] = slope;
        out[1] = slope;
        return;
    }
    for i in 1..n - 1 {
        let h0 = xs[i] - xs[i - 1];
        let h1 = xs[i + 1] - xs[i];
        let d0 = (ys[i] - ys[i - 1]) / h0;
        let d1 = (ys[i + 1] - ys[i]) / h1;
        if d0 * d1 <= 0.0 {
            // Local extremum or flat run: zero tangent stops the curve
            // bulging past a plateau or rounding over a peak.
            out[i] = 0.0;
        } else {
            // Weighted harmonic mean of the neighbouring secants.
            let w0 = 2.0 * h1 + h0;
            let w1 = h1 + 2.0 * h0;
            out[i] = (w0 + w1) / (w0 / d0 + w1 / d1);
        }
    }
    out[0] = edge_tangent(xs[1] - xs[0], xs[2] - xs[1], secant(xs, ys, 0), secant(xs, ys, 1));
    out[n - 1] = edge_tangent(
        xs[n - 1] - xs[n - 2],
        xs[n - 2] - xs[n - 3],
        secant(xs, ys, n - 2),
        secant(xs, ys, n - 3),
    );
}

fn secant(xs: &[f64], ys: &[f64], i: usize) -> f64 {
    (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i])
}

/// One-sided endpoint derivative, clamped for shape preservation.
fn edge_tangent(h0: f64, h1: f64, d0: f64, d1: f64) -> f64 {
    let mut d = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
    if d * d0 <= 0.0 {
        d = 0.0;
    } else if d0 * d1 <= 0.0 && d.abs() > 3.0 * d0.abs() {
        d = 3.0 * d0;
    }
    d
}

/// Cubic Hermite segment. `x` is assumed to lie in `[x0, x1]`.
#[inline]
pub fn hermite(x0: f64, y0: f64, m0: f64, x1: f64, y1: f64, m1: f64, x: f64) -> f64 {
    let h = x1 - x0;
    let t = (x - x0) / h;
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;
    h00 * y0 + h10 * h * m0 + h01 * y1 + h11 * h * m1
}

#[inline]
pub fn linear(x0: f64, y0: f64, x1: f64, y1: f64, x: f64) -> f64 {
    y0 + (y1 - y0) * (x - x0) / (x1 - x0)
}

/// Samples one funscript at an arbitrary media time.
#[derive(Debug, Clone)]
pub struct Sampler {
    kind: Interpolation,
    xs: Vec<f64>,
    /// Positions normalised to 0..1.
    ys: Vec<f64>,
    /// Hermite tangents (position per ms). Empty for linear.
    ms: Vec<f64>,
    /// Segment the last query landed in. Always a valid segment index.
    cursor: usize,
}

impl Sampler {
    /// `None` for an empty script: an empty script must not become a sampler
    /// that confidently returns 0 forever, because 0 is a real position.
    pub fn new(script: &Funscript, kind: Interpolation) -> Option<Self> {
        let n = script.actions.len();
        if n == 0 {
            return None;
        }
        let xs: Vec<f64> = script.actions.iter().map(|a| a.at).collect();
        let ys: Vec<f64> = script.actions.iter().map(|a| a.pos / 100.0).collect();
        let mut ms = Vec::new();
        if kind == Interpolation::Pchip {
            ms = vec![0.0; n];
            compute_pchip_tangents(&xs, &ys, &mut ms);
        }
        Some(Self { kind, xs, ys, ms, cursor: 0 })
    }

    pub fn start_ms(&self) -> f64 {
        self.xs[0]
    }

    pub fn end_ms(&self) -> f64 {
        self.xs[self.xs.len() - 1]
    }

    pub fn action_count(&self) -> usize {
        self.xs.len()
    }

    /// Position at media time `t_ms`, in 0..=1.
    pub fn sample(&mut self, t_ms: f64) -> f64 {
        let n = self.xs.len();
        let xs = &self.xs;
        let ys = &self.ys;
        // `!(t > x0)` so NaN lands here instead of poisoning the arithmetic.
        if !(t_ms > xs[0]) {
            return ys[0];
        }
        if t_ms >= xs[n - 1] {
            return ys[n - 1];
        }
        // n >= 2 from here.
        let mut i = self.cursor;
        if t_ms < xs[i] {
            i = if i > 0 && t_ms >= xs[i - 1] { i - 1 } else { self.search(t_ms) };
        } else if t_ms >= xs[i + 1] {
            i = if i + 2 < n && t_ms < xs[i + 2] { i + 1 } else { self.search(t_ms) };
        }
        self.cursor = i;
        self.eval(i, t_ms)
    }

    /// Position at `t_ms` without touching the cursor: for display-only
    /// look-ahead reads, so they cannot perturb the playback cursor.
    pub fn peek(&self, t_ms: f64) -> f64 {
        let n = self.xs.len();
        if !(t_ms > self.xs[0]) {
            return self.ys[0];
        }
        if t_ms >= self.xs[n - 1] {
            return self.ys[n - 1];
        }
        self.eval(self.search(t_ms), t_ms)
    }

    /// Interpolate inside segment `i` (`xs[i] <= t_ms < xs[i + 1]`).
    fn eval(&self, i: usize, t_ms: f64) -> f64 {
        let (x0, y0, x1, y1) = (self.xs[i], self.ys[i], self.xs[i + 1], self.ys[i + 1]);
        let v = match self.kind {
            Interpolation::Linear => linear(x0, y0, x1, y1, t_ms),
            Interpolation::Pchip => hermite(x0, y0, self.ms[i], x1, y1, self.ms[i + 1], t_ms),
        };
        // Unreachable by construction (pchip cannot overshoot its bracket),
        // kept because this value reaches hardware.
        v.clamp(0.0, 1.0)
    }

    /// Greatest `i` in `[0, n-2]` with `xs[i] <= t`.
    fn search(&self, t: f64) -> usize {
        let mut lo = 0usize;
        let mut hi = self.xs.len() - 1;
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.xs[mid] <= t {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::funscript::funscript_from_actions;

    fn tangents(xs: &[f64], ys: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; xs.len()];
        compute_pchip_tangents(xs, ys, &mut out);
        out
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-12
    }

    #[test]
    fn two_points_are_a_straight_line() {
        let m = tangents(&[0.0, 4.0], &[1.0, 3.0]);
        assert_eq!(m, vec![0.5, 0.5]);
        for t in [0.0, 1.0, 2.5, 4.0] {
            assert!(close(hermite(0.0, 1.0, m[0], 4.0, 3.0, m[1], t), linear(0.0, 1.0, 4.0, 3.0, t)));
        }
    }

    #[test]
    fn extremum_and_plateau_get_zero_tangent() {
        assert_eq!(tangents(&[0.0, 1.0, 2.0], &[0.0, 1.0, 0.0])[1], 0.0);
        let m = tangents(&[0.0, 1.0, 2.0, 3.0], &[0.0, 1.0, 1.0, 1.0]);
        assert_eq!(m[1], 0.0);
        assert_eq!(m[2], 0.0);
    }

    #[test]
    fn matches_scipy_endpoint_derivative() {
        // h0 = h1 = 1, d0 = 1, d1 = 0 -> ((2+1)*1 - 0)/2 = 1.5
        let m = tangents(&[0.0, 1.0, 2.0], &[0.0, 1.0, 1.0]);
        assert!(close(m[0], 1.5));
        assert!(close(hermite(0.0, 0.0, m[0], 1.0, 1.0, m[1], 0.5), 0.6875));
    }

    #[test]
    fn matches_scipy_weighted_harmonic_mean() {
        // h0 = 1, h1 = 2, d0 = 1, d1 = 0.5 -> 9/13 (transposed weights: 9/14)
        let m = tangents(&[0.0, 1.0, 3.0], &[0.0, 1.0, 2.0]);
        assert!(close(m[1], 9.0 / 13.0));
    }

    #[test]
    fn endpoint_clamps() {
        assert_eq!(tangents(&[0.0, 1.0, 2.0], &[0.0, 1.0, 20.0])[0], 0.0);
        assert!(close(tangents(&[0.0, 1.0, 1.05], &[0.0, 1.0, 0.0])[0], 3.0));
    }

    /// The safety property: every pchip sample lies within the values of its
    /// two bracketing actions. Over a deliberately spiky script.
    #[test]
    fn pchip_never_overshoots_its_bracket() {
        let pts: Vec<(f64, f64)> = vec![
            (0.0, 0.0), (100.0, 100.0), (110.0, 0.0), (400.0, 95.0), (420.0, 96.0),
            (430.0, 5.0), (1000.0, 50.0), (1010.0, 50.0), (1020.0, 100.0), (2000.0, 0.0),
        ];
        let script = funscript_from_actions(&pts);
        let mut s = Sampler::new(&script, Interpolation::Pchip).unwrap();
        for w in pts.windows(2) {
            let (lo, hi) = (w[0].1.min(w[1].1) / 100.0, w[0].1.max(w[1].1) / 100.0);
            let steps = 200;
            for k in 0..=steps {
                let t = w[0].0 + (w[1].0 - w[0].0) * k as f64 / steps as f64;
                let y = s.sample(t);
                assert!(y >= lo - 1e-12 && y <= hi + 1e-12, "t={t} y={y} not in [{lo},{hi}]");
            }
        }
    }

    #[test]
    fn passes_through_every_knot() {
        let pts = vec![(0.0, 10.0), (250.0, 80.0), (300.0, 20.0), (900.0, 60.0)];
        let mut s = Sampler::new(&funscript_from_actions(&pts), Interpolation::Pchip).unwrap();
        for (at, pos) in pts {
            assert!(close(s.sample(at), pos / 100.0));
        }
    }

    #[test]
    fn holds_end_values_outside_the_script_and_survives_nan() {
        let mut s = Sampler::new(&funscript_from_actions(&[(100.0, 20.0), (200.0, 70.0)]), Interpolation::Pchip).unwrap();
        assert_eq!(s.sample(-50.0), 0.2);
        assert_eq!(s.sample(0.0), 0.2);
        assert_eq!(s.sample(5000.0), 0.7);
        assert_eq!(s.sample(f64::NAN), 0.2);
        assert_eq!(s.sample(f64::INFINITY), 0.7);
    }

    #[test]
    fn single_action_is_constant() {
        let mut s = Sampler::new(&funscript_from_actions(&[(500.0, 40.0)]), Interpolation::Pchip).unwrap();
        for t in [0.0, 500.0, 1e9] {
            assert_eq!(s.sample(t), 0.4);
        }
    }

    #[test]
    fn empty_script_has_no_sampler() {
        assert!(Sampler::new(&funscript_from_actions(&[]), Interpolation::Pchip).is_none());
    }

    #[test]
    fn linear_kind_is_linear() {
        let mut s = Sampler::new(&funscript_from_actions(&[(0.0, 0.0), (100.0, 100.0), (200.0, 0.0)]), Interpolation::Linear).unwrap();
        assert!(close(s.sample(25.0), 0.25));
        assert!(close(s.sample(150.0), 0.5));
    }

    /// The cursor is an optimisation only: scrubbing in any order must give
    /// the same answer as a freshly constructed sampler.
    #[test]
    fn cursor_never_changes_the_answer() {
        let pts: Vec<(f64, f64)> = (0..200).map(|i| (i as f64 * 37.0, ((i * 53) % 101) as f64)).collect();
        let script = funscript_from_actions(&pts);
        let mut warm = Sampler::new(&script, Interpolation::Pchip).unwrap();
        let queries = [5000.0, 10.0, 7000.0, 6999.0, 7001.0, 3.0, 7300.0, 0.0, 4000.0, 4037.0, 4074.5];
        for q in queries {
            let mut fresh = Sampler::new(&script, Interpolation::Pchip).unwrap();
            assert_eq!(warm.sample(q), fresh.sample(q), "q={q}");
        }
    }

    /// `peek` gives the same answer as `sample` and leaves the cursor
    /// alone, so interleaving look-ahead reads with playback is harmless.
    #[test]
    fn peek_matches_sample_and_leaves_the_cursor() {
        let pts: Vec<(f64, f64)> = (0..200).map(|i| (i as f64 * 37.0, ((i * 53) % 101) as f64)).collect();
        let script = funscript_from_actions(&pts);
        let mut s = Sampler::new(&script, Interpolation::Pchip).unwrap();
        let mut t = -50.0;
        while t < 7600.0 {
            let before = s.cursor;
            let ahead = s.peek(t + 1000.0);
            assert_eq!(s.cursor, before, "peek must not move the cursor");
            let mut fresh = Sampler::new(&script, Interpolation::Pchip).unwrap();
            assert_eq!(ahead, fresh.sample(t + 1000.0), "t={t}");
            s.sample(t);
            t += 13.0;
        }
    }
}
