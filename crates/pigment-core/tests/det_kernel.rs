//! Determinism spike for the kernel tables: the full Lanczos3 and Gaussian coefficient
//! tables (and the levels/curves LUTs, which also use libm) are pinned by a text golden, so
//! a pass on both CI runners, in debug and release, proves libm builds the same tables on
//! Windows and Linux. PIGMENT_BLESS=1 rewrites the golden.

use pigment_core::kernel::tables::{K, Taps, curves_lut, gauss_taps, levels_lut, resize_taps, taps_bound};
use std::fmt::Write as _;
use std::path::PathBuf;

/// Premultiplied samples lie in 0..=65025 (255 * 255).
const PMAX: i64 = 255 * 255;

fn golden(name: &str, actual: &str) {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden").join(name);
    if std::env::var_os("PIGMENT_BLESS").is_some() {
        std::fs::write(&p, actual).unwrap();
    }
    let want = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e} (PIGMENT_BLESS=1 to create)", p.display()));
    assert!(want == actual.as_bytes(), "{name} differs from the golden file (PIGMENT_BLESS=1 to update)");
}

/// The table invariants every kernel relies on.
fn check(t: &Taps, n_src: u32, what: &str) {
    for o in 0..t.start.len() {
        let w = t.weights(o);
        assert!(!w.is_empty(), "{what}: empty position {o}");
        assert!(t.start[o] + t.len[o] <= n_src, "{what}: position {o} reads past the source");
        assert_eq!(w.iter().map(|&x| i64::from(x)).sum::<i64>(), 1 << K, "{what}: position {o} does not sum to 2^K");
    }
    // Weights are i32 by type; the i64 accumulator must not overflow on any input.
    assert!(t.max_l1() * PMAX < 1 << 62, "{what}: max sum |w| * 65025 reaches 2^62");
}

fn fnv1a(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h = (*h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
}

/// FNV-1a 64 over start, len and weights (little-endian), position by position.
fn hash(t: &Taps) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325;
    for o in 0..t.start.len() {
        fnv1a(&mut h, &t.start[o].to_le_bytes());
        fnv1a(&mut h, &t.len[o].to_le_bytes());
        for w in t.weights(o) {
            fnv1a(&mut h, &w.to_le_bytes());
        }
    }
    h
}

fn weights(w: &[i32]) -> String {
    w.iter().map(i32::to_string).collect::<Vec<_>>().join(" ")
}

fn lut(l: &[u8; 256]) -> String {
    l.chunks(32).map(|c| c.iter().map(u8::to_string).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n  ")
}

#[test]
fn det_kernel_coeffs_golden() {
    let mut s = String::new();
    writeln!(s, "# Pigment kernel tables. Every position's weights sum to 2^{K} = {}.", 1u32 << K).unwrap();
    writeln!(s, "# Lines: output position, first source sample, weights.").unwrap();

    for (src, dst) in [(2, 1), (1, 2), (3, 7), (7, 3), (8, 4), (4, 8), (100, 33)] {
        let t = resize_taps(src, dst);
        check(&t, src, &format!("lanczos3 {src}->{dst}"));
        assert!(t.bytes() <= taps_bound(src, dst), "lanczos3 {src}->{dst}: table exceeds taps_bound");
        writeln!(s, "\nlanczos3 {src}->{dst}").unwrap();
        for o in 0..t.start.len() {
            writeln!(s, "  {o} @{}: {}", t.start[o], weights(t.weights(o))).unwrap();
        }
    }
    // Large tables: pinned by hash, checked in full.
    for (src, dst) in [(32768, 7), (32768, 1), (7, 32768), (32767, 32768)] {
        let t = resize_taps(src, dst);
        check(&t, src, &format!("lanczos3 {src}->{dst}"));
        assert!(t.bytes() <= taps_bound(src, dst), "lanczos3 {src}->{dst}: table exceeds taps_bound");
        if (src, dst) == (32768, 7) {
            writeln!(s, "\nlanczos3 {src}->{dst}: {} weights, fnv1a64 {:016x}", t.w.len(), hash(&t)).unwrap();
        }
    }
    for n in [1u32, 2, 3, 17, 1000] {
        let t = resize_taps(n, n);
        assert!((0..n as usize).all(|o| t.start[o] == o as u32 && t.weights(o) == [1 << K]), "{n}->{n} is not a delta");
    }

    // Gaussian: n = 2r + 4, so there are folded positions at both borders and interior ones.
    for sigma_h in [100u32, 150, 1000] {
        let r = (3 * sigma_h).div_ceil(100);
        let n = 2 * r + 4;
        let t = gauss_taps(n, sigma_h);
        check(&t, n, &format!("gauss sigma={sigma_h}"));
        let shared = t.off[r as usize];
        writeln!(s, "\ngauss sigma={sigma_h} (r={r}) n={n}").unwrap();
        writeln!(s, "  interior: {}", weights(t.weights(r as usize))).unwrap();
        for o in 0..n as usize {
            if t.off[o] == shared {
                writeln!(s, "  {o} @{}: interior", t.start[o]).unwrap();
            } else {
                writeln!(s, "  {o} @{}: {}", t.start[o], weights(t.weights(o))).unwrap();
            }
        }
    }
    for (n, sigma_h) in [(1u32, 2000u32), (2, 2000), (7, 30), (32768, 2000)] {
        check(&gauss_taps(n, sigma_h), n, &format!("gauss n={n} sigma={sigma_h}"));
    }

    // LUTs: levels with gamma != 100 uses libm::pow; curves is integer-only.
    for (args, l) in [
        ("levels 0,255 gamma=80 0,255", levels_lut(0, 255, 80, 0, 255)),
        ("levels 0,255 gamma=220 0,255", levels_lut(0, 255, 220, 0, 255)),
        ("levels 10,240 gamma=150 30,220", levels_lut(10, 240, 150, 30, 220)),
        ("curves 0,0 64,48 192,208 255,255", curves_lut(&[(0, 0), (64, 48), (192, 208), (255, 255)])),
        ("curves 0,0 40,90 128,100 255,255", curves_lut(&[(0, 0), (40, 90), (128, 100), (255, 255)])),
    ] {
        writeln!(s, "\n{args}\n  {}", lut(&l)).unwrap();
    }
    golden("det_kernel_coeffs.txt", &s);
}

#[test]
fn det_luts_hit_points_and_stay_monotone() {
    let identity: Vec<u8> = (0..=255).collect();
    assert_eq!(levels_lut(0, 255, 100, 0, 255).to_vec(), identity);
    assert_eq!(curves_lut(&[(0, 0), (255, 255)]).to_vec(), identity);
    for g in [10u32, 50, 80, 100, 150, 220, 1000] {
        let l = levels_lut(20, 235, g, 5, 250);
        assert!(l.windows(2).all(|w| w[0] <= w[1]), "levels gamma={g} is not monotone");
        assert_eq!((l[0], l[20], l[235], l[255]), (5, 5, 250, 250), "levels gamma={g} end points");
    }
    // Seeded random point sets: every point is hit exactly, monotone points give a
    // monotone curve, and no segment leaves the range of its end values.
    let mut rng = pigment_core::fixtures::Rng::new(12345);
    for _ in 0..5000 {
        let n = 2 + rng.below(7) as usize;
        let mut xs: Vec<u8> = (0..n).map(|_| rng.below(256) as u8).collect();
        xs.sort_unstable();
        xs.dedup();
        if xs.len() < 2 {
            continue;
        }
        let mut ys: Vec<u8> = (0..xs.len()).map(|_| rng.below(256) as u8).collect();
        let rising = rng.below(2) == 0;
        if rising {
            ys.sort_unstable();
        }
        let pts: Vec<(u8, u8)> = xs.into_iter().zip(ys).collect();
        let l = curves_lut(&pts);
        for &(x, y) in &pts {
            assert_eq!(l[x as usize], y, "{pts:?}");
        }
        if rising {
            assert!(l.windows(2).all(|w| w[0] <= w[1]), "{pts:?}");
        }
        for w in pts.windows(2) {
            let (lo, hi) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
            assert!((w[0].0..=w[1].0).all(|v| (lo..=hi).contains(&l[v as usize])), "overshoot in {pts:?}");
        }
        assert!(l[..=pts[0].0 as usize].iter().all(|&v| v == pts[0].1), "not flat before {pts:?}");
        let last = pts[pts.len() - 1];
        assert!(l[last.0 as usize..].iter().all(|&v| v == last.1), "not flat after {pts:?}");
    }
}
