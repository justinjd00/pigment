//! Coefficient tables and lookup tables for the image kernels.
//!
//! This is the only place in Pigment where floating-point maths is allowed, and only to
//! build tables. Every transcendental function comes from the `libm` crate (a pure-Rust,
//! platform-independent implementation), never from `std`, whose `sin`/`exp`/`pow` call the
//! platform C library and differ between operating systems. `+ - * /` and integer
//! conversions are exactly rounded IEEE operations, so the tables come out bit-identical
//! on every platform. Everything that touches pixels afterwards is integer-only.

/// Fixed-point precision of the convolution weights: every output position's weights sum to
/// exactly `1 << K`.
pub const K: u32 = 22;

/// A convolution table for one axis.
///
/// Output position `o` reads source samples `start[o] .. start[o] + len[o]` with the weights
/// `w[off[o] .. off[o] + len[o]]`. Several positions may share one run of weights (the
/// interior of a blur). Each position's weights sum to exactly `1 << K`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Taps {
    pub start: Vec<u32>,
    pub len: Vec<u32>,
    pub off: Vec<u32>,
    pub w: Vec<i32>,
}

impl Taps {
    /// The weights of output position `o`.
    pub fn weights(&self, o: usize) -> &[i32] {
        let off = self.off[o] as usize;
        &self.w[off..off + self.len[o] as usize]
    }

    /// Bytes held by the table's vectors (by length; what [`taps_bound`] bounds).
    pub fn bytes(&self) -> u64 {
        (self.start.len() as u64) * 12 + (self.w.len() as u64) * 4
    }

    /// The largest sum of `|w|` over any position. With samples in `0..=65025`, an
    /// accumulator never exceeds `max_l1() * 65025` in magnitude.
    pub fn max_l1(&self) -> i64 {
        (0..self.start.len())
            .map(|o| self.weights(o).iter().map(|&w| i64::from(w).abs()).sum::<i64>())
            .max()
            .unwrap_or(0)
    }
}

/// `floor(x + 1/2)`, via libm.
fn round_half_up(x: f64) -> i64 {
    libm::floor(x + 0.5) as i64
}

/// Quantizes real weights to integers that sum to exactly `1 << K`.
///
/// Each weight becomes `floor(w / sum * 2^K + 1/2)`. The residual (what rounding gained or
/// lost) goes to the weight with the largest `|w|`, the lowest index on ties. If a second
/// weight has exactly that value (a symmetric kernel at half-pixel phase) and the residual
/// is even, it is split between the two, so mirrored inputs give mirrored outputs.
fn quantize(wf: &[f64]) -> Vec<i64> {
    let sum: f64 = wf.iter().sum();
    let one = (1i64 << K) as f64;
    let mut q: Vec<i64> = wf.iter().map(|&w| round_half_up(w / sum * one)).collect();
    let resid = (1i64 << K) - q.iter().sum::<i64>();
    let mut best = 0;
    for (i, &w) in wf.iter().enumerate() {
        if libm::fabs(w) > libm::fabs(wf[best]) {
            best = i;
        }
    }
    let twin = (best + 1..wf.len()).find(|&i| wf[i] == wf[best]);
    match twin {
        Some(j) if resid % 2 == 0 => {
            q[best] += resid / 2;
            q[j] += resid / 2;
        }
        _ => q[best] += resid,
    }
    q
}

/// Appends one output position: integer weights `q` for source indices `lo, lo + 1, ...`
/// (which may lie outside `0..n`). Indices outside are folded onto the nearest edge sample
/// (clamp-to-edge), then zero weights are trimmed from both ends. Folding happens after
/// quantization, so the sum stays exactly `1 << K`.
fn push_folded(t: &mut Taps, lo: i64, q: &[i64], n: u32) {
    let last = i64::from(n) - 1;
    let a = lo.clamp(0, last);
    let b = (lo + q.len() as i64 - 1).clamp(0, last);
    let mut acc = vec![0i64; (b - a + 1) as usize];
    for (j, &w) in q.iter().enumerate() {
        let i = (lo + j as i64).clamp(0, last);
        acc[(i - a) as usize] += w;
    }
    let first = acc.iter().position(|&w| w != 0).unwrap_or(0);
    let end = acc.iter().rposition(|&w| w != 0).map_or(1, |p| p + 1);
    t.start.push((a + first as i64) as u32);
    t.len.push((end - first) as u32);
    t.off.push(t.w.len() as u32);
    t.w.extend(acc[first..end].iter().map(|&w| i32::try_from(w).expect("a folded weight fits i32")));
}

/// Lanczos3 at `x = num / den` (`den > 0`). One `sin` per tap:
/// `sin(pi x) = 3s - 4s^3` with `s = sin(pi x / 3)`, so
/// `L(x) = sin(pi x) sin(pi x / 3) / (pi^2 x^2 / 3)`.
fn lanczos3(num: i64, den: i64) -> f64 {
    if num == 0 {
        return 1.0;
    }
    let x = num as f64 / den as f64;
    let t = core::f64::consts::PI * x / 3.0;
    let s = libm::sin(t);
    let s3 = s * (3.0 - 4.0 * s * s);
    s3 * s / (3.0 * t * t)
}

/// The Lanczos3 table for resampling `src` samples to `dst` samples (both `>= 1`).
///
/// Output `o` is centred on source position `c = ((2o + 1) src - dst) / (2 dst)`. When
/// shrinking, the filter is widened by `src / dst`, so tap `i` sits at
/// `x = N / (2 max(src, dst))` with `N = (2i + 1) dst - (2o + 1) src`, an exact integer.
/// The taps are all `i` with `|N| < 6 max(src, dst)` (the filter's support, `|x| < 3`), so
/// the tap range is exact and needs no float comparison.
pub fn resize_taps(src: u32, dst: u32) -> Taps {
    let mut t = Taps::default();
    if src == 0 || dst == 0 {
        return t;
    }
    let (s, d) = (i64::from(src), i64::from(dst));
    let m = s.max(d);
    // Sized up front so the vectors never grow: a position has at most ceil(6m / d) taps
    // (the open interval |N| < 6m in steps of 2d), and folding keeps at most `src` of them.
    let taps = (6 * m as u64).div_ceil(d as u64).min(u64::from(src)) as usize;
    let n = dst as usize;
    t = Taps {
        start: Vec::with_capacity(n),
        len: Vec::with_capacity(n),
        off: Vec::with_capacity(n),
        w: Vec::with_capacity(n * taps),
    };
    for o in 0..d {
        let co = (2 * o + 1) * s;
        let lo = (co - 6 * m - d).div_euclid(2 * d) + 1;
        let hi = -(-(co + 6 * m - d)).div_euclid(2 * d) - 1;
        let wf: Vec<f64> = (lo..=hi).map(|i| lanczos3((2 * i + 1) * d - co, 2 * m)).collect();
        push_folded(&mut t, lo, &quantize(&wf), src);
    }
    t
}

/// Upper bound on [`Taps::bytes`] of `resize_taps(src, dst)`, computed before building it:
/// `12 dst + 4 dst (ceil(12 max(1, src / dst)) + 2)`.
pub fn taps_bound(src: u32, dst: u32) -> u64 {
    let (s, d) = (u64::from(src), u64::from(dst));
    if d == 0 {
        return 0;
    }
    let per = if s > d { (12 * s).div_ceil(d) } else { 12 };
    12 * d + 4 * d * (per + 2)
}

/// Gaussian blur table over `n` samples, sigma in hundredths of a pixel.
///
/// One kernel `g(j) = exp(-j^2 / (2 sigma^2))` for `|j| <= r`, `r = ceil(3 sigma)`, is
/// quantized once and then folded at the borders. Interior positions all point at one
/// shared copy of the kernel, so the weights take at most `4 (2r + 1)^2` bytes.
pub fn gauss_taps(n: u32, sigma_h: u32) -> Taps {
    let mut t = Taps::default();
    if n == 0 || sigma_h == 0 {
        return t;
    }
    let r = (3 * u64::from(sigma_h)).div_ceil(100) as i64; // ceil(3 sigma)
    let s2 = 2.0 * f64::from(sigma_h) * f64::from(sigma_h); // 2 sigma^2, in hundredths^2
    let wf: Vec<f64> = (-r..=r).map(|j| libm::exp(-((j * j * 10_000) as f64) / s2)).collect();
    let mut q = quantize(&wf);
    // Outer weights that quantize to 0 (sigma 0.34 and 0.35 px) add nothing: drop them, so
    // the interior still shares one kernel. The kernel is symmetric, so both ends lose as many.
    debug_assert!(q.iter().eq(q.iter().rev()), "gauss kernel is symmetric");
    let z = q.iter().position(|&w| w != 0).unwrap_or(0);
    q.truncate(q.len() - z);
    q.drain(..z);
    let r = r - z as i64;
    // Sized up front so the vectors never grow: one shared kernel plus at most 2r border
    // positions, each at most min(n, 2r + 1) weights.
    let k = (2 * r + 1).min(i64::from(n)) as usize;
    let p = n as usize;
    t = Taps {
        start: Vec::with_capacity(p),
        len: Vec::with_capacity(p),
        off: Vec::with_capacity(p),
        w: Vec::with_capacity(k * k),
    };
    let mut shared: Option<u32> = None;
    for o in 0..i64::from(n) {
        let interior = o - r >= 0 && o + r < i64::from(n);
        match shared {
            Some(off) if interior => {
                t.start.push((o - r) as u32);
                t.len.push(q.len() as u32);
                t.off.push(off);
            }
            _ => {
                push_folded(&mut t, o - r, &q, n);
                if interior {
                    shared = t.off.last().copied();
                }
            }
        }
    }
    t
}

/// `floor(n / d + 1/2)` for `d > 0`, also for negative `n`.
fn div_round(n: i64, d: i64) -> i64 {
    (2 * n + d).div_euclid(2 * d)
}

/// The `levels` lookup table.
///
/// Inputs are clamped to `in_lo..=in_hi` and mapped to `0..=1`, raised to the power
/// `100 / gamma_h` (Photoshop's convention: `gamma_h` is the gamma in hundredths, and
/// below 100 darkens), and mapped to `out_lo..=out_hi` (either order; `out_lo > out_hi`
/// inverts). With `gamma_h == 100` the table is pure integer maths.
/// The op validates `in_lo < in_hi` and `gamma_h` in `10..=1000`.
pub fn levels_lut(in_lo: u8, in_hi: u8, gamma_h: u32, out_lo: u8, out_hi: u8) -> [u8; 256] {
    let (in_lo, in_hi) = (i64::from(in_lo), i64::from(in_hi));
    let (out_lo, out_hi) = (i64::from(out_lo), i64::from(out_hi));
    let span = (in_hi - in_lo).max(1);
    let mut lut = [0u8; 256];
    for (v, o) in lut.iter_mut().enumerate() {
        let u = (v as i64).clamp(in_lo, in_lo.max(in_hi)) - in_lo;
        let y = if gamma_h == 100 {
            out_lo + div_round(u * (out_hi - out_lo), span)
        } else {
            let x = u as f64 / span as f64;
            let p = libm::pow(x, 100.0 / f64::from(gamma_h));
            out_lo + round_half_up(p * (out_hi - out_lo) as f64)
        };
        *o = y.clamp(0, 255) as u8;
    }
    lut
}

/// The `curves` lookup table: a monotone cubic through the given points, in integers.
///
/// The op validates the points: at least 2, `x` strictly increasing. Outside the first and
/// last point the curve is flat (the end point's `y`).
///
/// The method is Steffen's (M. Steffen, "A simple method for monotonic interpolation in
/// one dimension", Astron. Astrophys. 239, 443-450, 1990). With `h_k = x_{k+1} - x_k` and
/// secant slopes `s_k = (y_{k+1} - y_k) / h_k`:
///
/// - interior slope `m_k = 0` if `s_{k-1}` and `s_k` differ in sign or either is 0;
///   otherwise `m_k = sign(s_k) min(2|s_{k-1}|, 2|s_k|, |p_k|)` with
///   `p_k = (s_{k-1} h_k + s_k h_{k-1}) / (h_{k-1} + h_k)`;
/// - end slopes `m_0 = s_0` and `m_{n-1} = s_{n-2}` (one-sided).
///
/// Each segment is the cubic Hermite polynomial with those end slopes; for `u = v - x_k`,
/// `d = y_{k+1} - y_k` and `h = h_k`:
///
/// `y(u) = y_k + m_k u + (3d - (2m_k + m_{k+1}) h) u^2 / h^2 + ((m_k + m_{k+1}) h - 2d) u^3 / h^3`.
///
/// The slope limit `|m| <= 2 min(|s_{k-1}|, |s_k|)` keeps every segment monotone and inside
/// its end values, so the curve never overshoots and hits every point exactly.
///
/// Integer form: slopes are kept in Q16 (`m * 2^16`, rounded half up), and `y(u)` is
/// evaluated over the common denominator `2^16 h^3` and rounded half up once at the end.
/// The magnitudes stay below 2^58 (`|m| <= 2 * 255 * 2^16`, `h <= 255`), so `i64` is
/// exact. A segment whose slopes both equal its secant is a straight line and is computed
/// directly as `y_k + round(d u / h)`.
pub fn curves_lut(points: &[(u8, u8)]) -> [u8; 256] {
    const Q: i64 = 1 << 16;
    let pts: Vec<(i64, i64)> = points.iter().map(|&(x, y)| (i64::from(x), i64::from(y))).collect();
    let mut lut = [0u8; 256];
    match pts.len() {
        0 => {
            for (v, o) in lut.iter_mut().enumerate() {
                *o = v as u8;
            }
            return lut;
        }
        1 => return [pts[0].1 as u8; 256],
        _ => {}
    }
    debug_assert!(pts.windows(2).all(|w| w[0].0 < w[1].0), "curves: x must strictly increase");
    let n = pts.len();
    let s: Vec<i64> = (0..n - 1).map(|k| div_round((pts[k + 1].1 - pts[k].1) * Q, pts[k + 1].0 - pts[k].0)).collect();
    let mut m = vec![0i64; n];
    m[0] = s[0];
    m[n - 1] = s[n - 2];
    for k in 1..n - 1 {
        let (a, b) = (s[k - 1], s[k]);
        if a.signum() * b.signum() <= 0 {
            continue;
        }
        let (h0, h1) = (pts[k].0 - pts[k - 1].0, pts[k + 1].0 - pts[k].0);
        let p = div_round(a * h1 + b * h0, h0 + h1);
        m[k] = b.signum() * (2 * a.abs()).min(2 * b.abs()).min(p.abs());
    }
    for (v, o) in lut.iter_mut().enumerate() {
        let v = v as i64;
        let y = if v <= pts[0].0 {
            pts[0].1
        } else if v >= pts[n - 1].0 {
            pts[n - 1].1
        } else {
            let k = pts.windows(2).position(|w| v < w[1].0).expect("v lies inside the points");
            let ((x0, y0), (x1, y1)) = (pts[k], pts[k + 1]);
            let (h, d, u) = (x1 - x0, y1 - y0, v - x0);
            if m[k] == s[k] && m[k + 1] == s[k] {
                y0 + div_round(d * u, h)
            } else {
                let num = y0 * Q * h * h * h
                    + m[k] * u * h * h * h
                    + (3 * d * Q - (2 * m[k] + m[k + 1]) * h) * u * u * h
                    + ((m[k] + m[k + 1]) * h - 2 * d * Q) * u * u * u;
                div_round(num, Q * h * h * h)
            }
        };
        *o = y.clamp(0, 255) as u8;
    }
    lut
}
