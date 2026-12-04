//! M1b kernels at the pixel level: the banded, tiled, threaded engine against a plain serial
//! reference, exactness properties, degenerate sizes and the `Work` budget.

use pigment_core::fixtures::Rng;
use pigment_core::kernel::tables::{K, Taps, curves_lut, gauss_taps, levels_lut, resize_taps, taps_bound};
use pigment_core::kernel::{Work, blur, blur_work, premultiply, resize, resize_work, sharpen, unpremultiply};
use pigment_core::{Image, Mask, Rect, edit};

// ---- serial reference: whole-image passes, no bands, no tiles (the prototype's math) ----

fn finish(acc: i64) -> u16 {
    ((acc + (1 << (K - 1))) >> K).clamp(0, 65025) as u16
}

fn pre(img: &Image) -> Vec<u16> {
    img.as_rgba8().as_chunks::<4>().0.iter().flat_map(|&p| premultiply(p)).collect()
}

fn post(p: &[u16]) -> Vec<u8> {
    p.as_chunks::<4>().0.iter().flat_map(|&q| unpremultiply(q)).collect()
}

fn h_pass(src: &[u16], w: usize, t: &Taps) -> Vec<u16> {
    let (ow, h) = (t.start.len(), src.len() / (w * 4));
    let mut out = vec![0u16; ow * h * 4];
    for y in 0..h {
        for o in 0..ow {
            for c in 0..4 {
                let s = t.start[o] as usize;
                let acc: i64 = t
                    .weights(o)
                    .iter()
                    .enumerate()
                    .map(|(j, &wt)| i64::from(wt) * i64::from(src[(y * w + s + j) * 4 + c]))
                    .sum();
                out[(y * ow + o) * 4 + c] = finish(acc);
            }
        }
    }
    out
}

fn v_pass(src: &[u16], w: usize, t: &Taps) -> Vec<u16> {
    let oh = t.start.len();
    let mut out = vec![0u16; oh * w * 4];
    for o in 0..oh {
        for i in 0..w * 4 {
            let s = t.start[o] as usize;
            let acc: i64 = t
                .weights(o)
                .iter()
                .enumerate()
                .map(|(j, &wt)| i64::from(wt) * i64::from(src[(s + j) * w * 4 + i]))
                .sum();
            out[o * w * 4 + i] = finish(acc);
        }
    }
    out
}

fn ref_resize(img: &Image, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh) = (img.width(), img.height());
    let mut b = pre(img);
    let horiz = |b: Vec<u16>, w: u32| if sw != dw { h_pass(&b, w as usize, &resize_taps(sw, dw)) } else { b };
    let vert = |b: Vec<u16>, w: u32| if sh != dh { v_pass(&b, w as usize, &resize_taps(sh, dh)) } else { b };
    if u64::from(dw) * u64::from(sh) <= u64::from(sw) * u64::from(dh) {
        b = vert(horiz(b, sw), dw);
    } else {
        b = horiz(vert(b, sw), sw);
    }
    post(&b)
}

fn ref_gauss(img: &Image, sigma: u32) -> Vec<u16> {
    let (w, h) = (img.width(), img.height());
    v_pass(&h_pass(&pre(img), w as usize, &gauss_taps(w, sigma)), w as usize, &gauss_taps(h, sigma))
}

fn div_round(n: i64, d: i64) -> i64 {
    (2 * n + d).div_euclid(2 * d)
}

/// The last pass of blur and sharpen: outside the mask the source pixel, inside `f`.
fn ref_last(img: &Image, sigma: u32, mask: &Mask, f: impl Fn([u8; 4], [u16; 4]) -> [u8; 4]) -> Vec<u8> {
    let b = ref_gauss(img, sigma);
    let src = img.as_rgba8().as_chunks::<4>().0;
    let blurred = b.as_chunks::<4>().0;
    (0..src.len()).flat_map(|i| if mask.bits()[i] { f(src[i], blurred[i]) } else { src[i] }).collect()
}

fn ref_blur(img: &Image, sigma: u32, mask: &Mask) -> Vec<u8> {
    ref_last(img, sigma, mask, |s, p| {
        let o = unpremultiply(p);
        if s[3] == 0 && o[3] == 0 { s } else { o }
    })
}

fn ref_sharpen(img: &Image, amount: u32, sigma: u32, threshold: u8, mask: &Mask) -> Vec<u8> {
    ref_last(img, sigma, mask, |s, p| {
        let pa = u64::from(p[3]);
        if pa == 0 || s[3] == 0 {
            return s;
        }
        let mut o = s;
        for c in 0..3 {
            let u = (2 * u64::from(p[c].min(p[3])) * 65025 + pa) / (2 * pa);
            let d = i64::from(s[c]) * 255 - u as i64;
            if d.abs() >= i64::from(threshold) * 255 {
                o[c] = (i64::from(s[c]) + div_round(i64::from(amount) * d, 25500)).clamp(0, 255) as u8;
            }
        }
        o
    })
}

// ---- helpers ----

fn run_blur(img: &Image, sigma: u32, mask: &Mask, threads: usize) -> Image {
    blur(img, sigma, mask, threads, &blur_work(img.width(), img.height(), sigma))
}

fn run_sharpen(img: &Image, amount: u32, sigma: u32, threshold: u8, mask: &Mask, threads: usize) -> Image {
    sharpen(img, amount, sigma, threshold, mask, threads, &blur_work(img.width(), img.height(), sigma))
}

fn full(img: &Image) -> Mask {
    Mask::full(img.width(), img.height())
}

fn taps_capacity(t: &Taps) -> u64 {
    4 * (t.start.capacity() + t.len.capacity() + t.off.capacity() + t.w.capacity()) as u64
}

fn noise(w: u32, h: u32, seed: u64) -> Image {
    let mut rng = Rng::new(seed);
    let data = (0..w * h)
        .flat_map(|_| {
            let a = match rng.below(4) {
                0 => 0,
                1 => 255,
                _ => rng.below(256) as u8,
            };
            [rng.below(256) as u8, rng.below(256) as u8, rng.below(256) as u8, a]
        })
        .collect();
    Image::from_rgba8(w, h, data).unwrap()
}

fn run_resize(img: &Image, dw: u32, dh: u32, threads: usize) -> Image {
    resize(img, dw, dh, threads, &resize_work(img.width(), img.height(), dw, dh))
}

fn flip_x(img: &Image) -> Image {
    let mut out = img.clone();
    for y in 0..img.height() {
        for x in 0..img.width() {
            out.set_pixel(img.width() - 1 - x, y, img.pixel(x, y));
        }
    }
    out
}

fn flip_y(img: &Image) -> Image {
    let mut out = img.clone();
    for y in 0..img.height() {
        for x in 0..img.width() {
            out.set_pixel(x, img.height() - 1 - y, img.pixel(x, y));
        }
    }
    out
}

// ---- tests ----

/// 517 px wide: 3 row bands and a 5-column last tile; every pass order, 1 and 16 threads.
#[test]
fn m1b_resize_matches_reference() {
    let img = noise(517, 300, 7);
    for (dw, dh) in [(300, 300), (517, 123), (200, 290), (510, 100), (700, 400), (1, 300), (517, 1), (3, 2)] {
        let want = ref_resize(&img, dw, dh);
        for threads in [1, 16] {
            let got = run_resize(&img, dw, dh, threads);
            assert_eq!((got.width(), got.height()), (dw, dh));
            assert!(got.as_rgba8() == want.as_slice(), "517x300 -> {dw}x{dh} at {threads} threads differs");
        }
    }
}

#[test]
fn m1b_premultiply_exact() {
    for a in 1..=255u8 {
        for c in 0..=255u8 {
            let p = [c, 255 - c, c / 2, a];
            assert_eq!(unpremultiply(premultiply(p)), p);
        }
    }
    assert_eq!(premultiply([10, 20, 30, 0]), [0, 0, 0, 0]);
    assert_eq!(unpremultiply([0, 0, 0, 127]), [0, 0, 0, 0]); // alpha rounds to 0
    assert_eq!(unpremultiply([500, 0, 0, 128]), [255, 0, 0, 1]); // colour clamped to alpha
    // resize_taps(n, n) is a delta of 2^K.
    for n in [1u32, 2, 5, 96, 1000] {
        let t = resize_taps(n, n);
        assert!((0..n as usize).all(|o| t.start[o] == o as u32 && t.weights(o) == [1 << K]), "{n}->{n}");
    }
}

#[test]
fn m1b_resize_mirror_commutes() {
    let cases: [(u32, u32, u32, u32); 6] =
        [(2, 1, 1, 1), (1, 2, 1, 1), (32767, 1, 32768, 1), (1, 32768, 1, 32767), (96, 70, 37, 41), (61, 50, 211, 150)];
    for (sw, sh, dw, dh) in cases {
        let img = noise(sw, sh, u64::from(sw * 3 + sh));
        let out = run_resize(&img, dw, dh, 4);
        assert!(run_resize(&flip_x(&img), dw, dh, 4) == flip_x(&out), "{sw}x{sh} -> {dw}x{dh}: x mirror");
        assert!(run_resize(&flip_y(&img), dw, dh, 4) == flip_y(&out), "{sw}x{sh} -> {dw}x{dh}: y mirror");
    }
}

#[test]
fn m1b_degenerate_sizes() {
    // 1x1, 1xN and Nx1 sources and targets: every table position on a 1-sample axis is one
    // weight of exactly 2^K, and every result matches the reference.
    for (sw, sh, dw, dh) in [(1, 1, 5, 3), (5, 3, 1, 1), (1, 40, 1, 7), (40, 1, 9, 1), (1, 40, 30, 1), (40, 1, 1, 30)] {
        for (s, d) in [(sw, dw), (sh, dh)] {
            if s == 1 {
                let t = resize_taps(1, d);
                assert!((0..d as usize).all(|o| t.start[o] == 0 && t.weights(o) == [1 << K]), "1->{d}");
            }
        }
        let img = noise(sw, sh, u64::from(sw + 7 * sh));
        let got = run_resize(&img, dw, dh, 3);
        assert!(got.as_rgba8() == ref_resize(&img, dw, dh).as_slice(), "{sw}x{sh} -> {dw}x{dh}");
    }
    // A 1x1 opaque pixel scaled up stays that colour everywhere.
    let one = Image::filled(1, 1, [12, 34, 56, 255]);
    assert!(run_resize(&one, 7, 5, 1) == Image::filled(7, 5, [12, 34, 56, 255]));
}

/// The kernels `debug_assert!` that the capacities they allocate fit `Work::bytes()`; this
/// runs them (in debug) on the shapes that stress each term.
#[test]
fn m1b_work_covers_allocations() {
    let img = noise(300, 200, 3);
    for threads in [1, 16] {
        for (dw, dh) in [(100, 190), (290, 60), (300, 50), (90, 200), (700, 500)] {
            run_resize(&img, dw, dh, threads);
        }
        run_resize(&noise(32768, 1, 1), 1, 1, threads);
        run_resize(&noise(1, 32768, 1), 1, 1, threads);
        run_resize(&noise(2, 2, 1), 32768, 1, threads);
    }
    // The assertion is live: a Work that is too small trips it in debug builds.
    if cfg!(debug_assertions) {
        let small = Work { out: 0, inter: 0, tables: 0, scratch: 0 };
        let tiny = noise(8, 8, 1);
        let r = std::panic::catch_unwind(|| resize(&tiny, 3000, 1000, 1, &small));
        assert!(r.is_err(), "an undersized Work must trip the debug assertion");
    }
    // blur and sharpen: the largest sigma on thin images, both thread counts.
    for threads in [1, 16] {
        for (w, h) in [(1, 3000), (3000, 1), (1, 1), (130, 7)] {
            let img = noise(w, h, 5);
            run_blur(&img, 2000, &full(&img), threads);
            run_sharpen(&img, 1000, 2000, 0, &full(&img), threads);
        }
    }
    // Tables fit their bounds by capacity, for every sigma and around the border cases.
    for sigma in 30..=2000u32 {
        let r = (3 * sigma).div_ceil(100);
        for n in [1, 2, r, 2 * r + 1, 2 * r + 2, 1000] {
            let t = gauss_taps(n, sigma);
            for o in 0..n as usize {
                let sum: i64 = t.weights(o).iter().map(|&x| i64::from(x)).sum();
                assert!(sum == 1 << K && t.start[o] + t.len[o] <= n, "gauss n={n} sigma={sigma} position {o}");
            }
            let bound = 12 * u64::from(n) + 4 * u64::from(2 * r + 1).pow(2);
            assert!(taps_capacity(&t) <= bound, "gauss n={n} sigma={sigma}: {} > {bound}", taps_capacity(&t));
        }
    }
    for (src, dst) in [(32768, 1), (1, 32768), (32767, 32768), (100, 33), (7, 3), (3, 7), (96, 37)] {
        let t = resize_taps(src, dst);
        assert!(taps_capacity(&t) <= taps_bound(src, dst), "lanczos3 {src}->{dst}");
    }
    let b = blur_work(1000, 500, 150);
    assert_eq!((b.out, b.inter, b.tables), (4 * 500_000, 8 * 500_000, 12 * 1500 + 8 * 11 * 11));
    let w = resize_work(4000, 3000, 2000, 1500);
    assert_eq!((w.out, w.inter), (4 * 2000 * 1500, 8 * 2000 * 3000));
    assert_eq!(resize_work(4000, 3000, 2000, 3000).inter, 0);
}

/// A mask with bits in the later bands of a 517x300 image (bands of 127 rows).
fn late_mask() -> Mask {
    let mut m = Mask::from_rect(517, 300, Rect { x: 5, y: 150, w: 400, h: 140 }).unwrap();
    m = m.or(&Mask::from_rect(517, 300, Rect { x: 300, y: 0, w: 217, h: 20 }).unwrap());
    m
}

#[test]
fn m1b_blur_sharpen_match_reference() {
    let img = noise(517, 300, 11);
    let m = late_mask();
    for sigma in [30, 150, 777] {
        let want = ref_blur(&img, sigma, &full(&img));
        let want_m = ref_blur(&img, sigma, &m);
        let want_s = ref_sharpen(&img, 150, sigma, 3, &m);
        for threads in [1, 16] {
            assert!(
                run_blur(&img, sigma, &full(&img), threads).as_rgba8() == want.as_slice(),
                "blur {sigma} {threads}"
            );
            assert!(
                run_blur(&img, sigma, &m, threads).as_rgba8() == want_m.as_slice(),
                "masked blur {sigma} {threads}"
            );
            let got = run_sharpen(&img, 150, sigma, 3, &m, threads);
            assert!(got.as_rgba8() == want_s.as_slice(), "sharpen {sigma} {threads}");
        }
    }
    let opaque = Image::from_rgba8(
        517,
        300,
        img.as_rgba8().iter().enumerate().map(|(i, &v)| if i % 4 == 3 { 255 } else { v }).collect(),
    )
    .unwrap();
    let want = ref_sharpen(&opaque, 1000, 100, 0, &full(&opaque));
    assert!(run_sharpen(&opaque, 1000, 100, 0, &full(&opaque), 7).as_rgba8() == want.as_slice());
}

#[test]
fn m1b_blur_flat_stays_flat() {
    for a in [1u8, 128, 255] {
        for c in [[0, 0, 0], [7, 200, 33], [255, 255, 255]] {
            let flat = Image::filled(40, 30, [c[0], c[1], c[2], a]);
            for sigma in [30, 34, 35, 150, 2000] {
                assert!(run_blur(&flat, sigma, &full(&flat), 2) == flat, "{c:?} alpha {a} sigma {sigma}");
                assert!(run_sharpen(&flat, 300, sigma, 0, &full(&flat), 2) == flat, "sharpen {c:?} alpha {a}");
            }
        }
    }
}

#[test]
fn m1b_sharpen_threshold() {
    // By hand: 3x1 opaque grey 0 | 100 | 0, sigma 0.30 px (r = 1). The blurred middle is
    // 100 * (1 - 2g) with g = q[0] / 2^22 ~ 0.0038, so it is about 99.23: the difference is
    // 0.77 * 255 premultiplied steps, and amount 100 adds round(0.77) = 1. The edges blur
    // to about 0.39 and their sharpened value rounds back to 0.
    let img = Image::from_rgba8(3, 1, [0, 0, 0, 255, 100, 100, 100, 255, 0, 0, 0, 255].to_vec()).unwrap();
    let g = i64::from(gauss_taps(3, 30).weights(1)[0]);
    let mid = (25500 * ((1 << K) - 2 * g) + (1 << (K - 1))) >> K; // the blurred middle, premultiplied
    assert_eq!(div_round(100 * (25500 - mid), 25500), 1);
    let out = run_sharpen(&img, 100, 30, 0, &full(&img), 1);
    assert_eq!(out.as_rgba8(), [0, 0, 0, 255, 101, 101, 101, 255, 0, 0, 0, 255]);
    // amount 300 triples the push.
    let out = run_sharpen(&img, 300, 30, 0, &full(&img), 1);
    assert_eq!(out.pixel(1, 0), [102, 102, 102, 255]);
    // The middle differs from its blur by under 1 level: threshold 1 leaves everything.
    assert!(run_sharpen(&img, 300, 30, 1, &full(&img), 1) == img);

    let img = noise(300, 200, 9);
    // Contrast below threshold * 255 leaves pixels untouched: a high threshold is the identity.
    assert!(run_sharpen(&img, 1000, 300, 255, &full(&img), 4) == img);
    // amount 0 is the identity.
    assert!(run_sharpen(&img, 0, 150, 0, &full(&img), 4) == img);
    // Alpha never changes.
    let out = run_sharpen(&img, 1000, 150, 0, &full(&img), 4);
    assert!(out.as_rgba8().iter().zip(img.as_rgba8()).skip(3).step_by(4).all(|(a, b)| a == b));
    assert!(out != img, "sharpen at amount 1000 must change a noise image");
    // Every unchanged channel is either below the threshold or rounds to no change.
    let t = run_sharpen(&img, 100, 150, 40, &full(&img), 4);
    assert!(t.as_rgba8() == ref_sharpen(&img, 100, 150, 40, &full(&img)).as_slice());
}

#[test]
fn m1b_alpha0_bytes_kept() {
    // Garbage RGB under alpha 0 everywhere: blur and sharpen change nothing.
    let mut rng = Rng::new(77);
    let data: Vec<u8> =
        (0..60 * 40).flat_map(|_| [rng.below(256) as u8, rng.below(256) as u8, rng.below(256) as u8, 0]).collect();
    let clear = Image::from_rgba8(60, 40, data).unwrap();
    for sigma in [30, 150, 2000] {
        assert!(run_blur(&clear, sigma, &full(&clear), 3) == clear);
        assert!(run_sharpen(&clear, 500, sigma, 0, &full(&clear), 3) == clear);
    }
    // levels and curves touch only visible pixels.
    for lut in [levels_lut(0, 255, 100, 255, 0), levels_lut(20, 235, 80, 0, 255), curves_lut(&[(0, 255), (255, 0)])] {
        assert!(edit::apply_lut(&clear, &lut, &full(&clear), 3) == clear);
    }
    // composite: a result with alpha 0 keeps the base bytes (top alpha 1 at 40% over alpha 0).
    let speck = Image::filled(60, 40, [1, 2, 3, 1]);
    assert!(edit::composite(&clear, &speck, 0, 0, 40, &full(&clear)).unwrap() == clear);
    // Mixed: wherever the source and the blurred alpha are both 0, the source bytes stay;
    // sharpen keeps every alpha-0 pixel.
    let mut img = noise(120, 90, 13);
    for y in 20..70 {
        for x in 30..90 {
            let p = img.pixel(x, y);
            img.set_pixel(x, y, [p[0], p[1], p[2], 0]);
        }
    }
    let b = run_blur(&img, 150, &full(&img), 2);
    let s = run_sharpen(&img, 500, 150, 0, &full(&img), 2);
    let l = edit::apply_lut(&img, &levels_lut(0, 255, 100, 255, 0), &full(&img), 2);
    for (p, q) in img.as_rgba8().as_chunks::<4>().0.iter().zip(l.as_rgba8().as_chunks::<4>().0) {
        let want = if p[3] == 0 { *p } else { [255 - p[0], 255 - p[1], 255 - p[2], p[3]] };
        assert_eq!(*q, want);
    }
    let (src, b, s) =
        (img.as_rgba8().as_chunks::<4>().0, b.as_rgba8().as_chunks::<4>().0, s.as_rgba8().as_chunks::<4>().0);
    let mut kept = 0;
    for i in 0..src.len() {
        if src[i][3] == 0 {
            assert_eq!(s[i], src[i]);
            if b[i][3] == 0 {
                assert_eq!(b[i], src[i]);
                kept += 1;
            }
        }
    }
    assert!(kept > 0, "the test image must have alpha-0 pixels that stay alpha 0");
}

#[test]
fn m1b_blur_degenerate_sizes() {
    for (w, h) in [(1, 1), (1, 300), (300, 1), (2, 2)] {
        let img = noise(w, h, u64::from(w * 3 + h));
        for sigma in [30, 2000] {
            for n in [w, h] {
                if n == 1 {
                    assert_eq!(gauss_taps(1, sigma).weights(0), [1 << K]);
                }
            }
            let t = gauss_taps(w.max(h), sigma);
            assert!((0..w.max(h) as usize).all(|o| t.weights(o).iter().map(|&x| i64::from(x)).sum::<i64>() == 1 << K));
            assert!(run_blur(&img, sigma, &full(&img), 3).as_rgba8() == ref_blur(&img, sigma, &full(&img)).as_slice());
            let want = ref_sharpen(&img, 250, sigma, 0, &full(&img));
            assert!(run_sharpen(&img, 250, sigma, 0, &full(&img), 3).as_rgba8() == want.as_slice());
        }
    }
    // A single pixel blurs to itself.
    let one = Image::filled(1, 1, [9, 99, 199, 77]);
    assert!(run_blur(&one, 2000, &full(&one), 1) == one);
}

/// About 0.5 MP, 8 row bands: every kernel gives the same bytes at 1, 2 and 16 threads.
#[test]
fn m1b_threads_kernels_same_bytes() {
    let img = noise(1000, 524, 21);
    let m = Mask::from_rect(1000, 524, Rect { x: 10, y: 300, w: 980, h: 200 }).unwrap();
    let all = full(&img);
    let run = |t: usize| {
        vec![
            edit::palette_map(&img, &[[0, 0, 0, 255], [255, 255, 255, 255]], &all, t),
            edit::palette_map(&img, &[[255, 0, 0, 255], [0, 0, 255, 255]], &m, t),
            run_resize(&img, 601, 315, t),
            run_resize(&img, 1203, 700, t),
            run_blur(&img, 150, &all, t),
            run_blur(&img, 300, &m, t),
            run_sharpen(&img, 150, 100, 2, &all, t),
            run_sharpen(&img, 100, 200, 0, &m, t),
            edit::apply_lut(&img, &levels_lut(20, 235, 80, 0, 255), &all, t),
            edit::apply_lut(&img, &curves_lut(&[(0, 0), (64, 40), (255, 255)]), &m, t),
        ]
    };
    let want = run(1);
    for t in [2, 16] {
        assert!(run(t) == want, "{t} threads");
    }
}

/// Porter-Duff over in exact rationals (u128), rounded half up: `a = round(255 Ao / D^2)` and
/// `c = round((c_t S D + c_b Dd (D - S)) / Ao)`; a zero source or a zero result keeps the base.
fn ref_over(base: [u8; 4], top: [u8; 4], opacity: u32) -> [u8; 4] {
    let s = u128::from(top[3]) * u128::from(opacity);
    let (d, dd) = (25_500u128, u128::from(base[3]) * 100);
    let ao = s * d + dd * (d - s);
    let a = (510 * ao + d * d) / (2 * d * d);
    if s == 0 || a == 0 {
        return base;
    }
    let c = |i: usize| ((2 * (u128::from(top[i]) * s * d + u128::from(base[i]) * dd * (d - s)) + ao) / (2 * ao)) as u8;
    [c(0), c(1), c(2), a as u8]
}

/// One base pixel under one top pixel.
fn over1(base: [u8; 4], top: [u8; 4], opacity: u32) -> [u8; 4] {
    let b = Image::filled(1, 1, base);
    edit::composite(&b, &Image::filled(1, 1, top), 0, 0, opacity, &full(&b)).unwrap().pixel(0, 0)
}

#[test]
fn m1b_composite_exact() {
    // Base first, then top: a red half-transparent top over a black half-transparent base.
    assert_eq!(over1([0, 0, 0, 128], [255, 0, 0, 128], 100), [170, 0, 0, 192]);
    assert_eq!(over1([10, 20, 30, 255], [201, 100, 0, 255], 50), [106, 60, 15, 255]);
    // An opaque top at full opacity replaces exactly, whatever the base.
    for base in [[10, 20, 30, 255], [10, 20, 30, 77], [9, 9, 9, 0]] {
        assert_eq!(over1(base, [200, 100, 0, 255], 100), [200, 100, 0, 255]);
    }
    // Opacity 0, a transparent top, or a result with alpha 0 keep the base bytes.
    assert_eq!(over1([9, 8, 7, 200], [1, 2, 3, 255], 0), [9, 8, 7, 200]);
    assert_eq!(over1([9, 8, 7, 200], [1, 2, 3, 0], 100), [9, 8, 7, 200]);
    assert_eq!(over1([9, 8, 7, 0], [1, 2, 3, 1], 40), [9, 8, 7, 0]);
    for ab in (0..=255u8).step_by(3) {
        for at in (0..=255u8).step_by(5) {
            for op in [0u32, 1, 33, 50, 99, 100] {
                for (cb, ct) in [(0u8, 255u8), (255, 0), (17, 200), (128, 129)] {
                    let (b, t) = ([cb, 255 - cb, 7, ab], [ct, 3, 255 - ct, at]);
                    assert_eq!(over1(b, t, op), ref_over(b, t, op), "{b:?} {t:?} {op}");
                }
            }
        }
    }

    // Placement: top pixel (tx, ty) lands on base pixel (x + tx, y + ty); the rest is clipped.
    let base = Image::filled(6, 5, [0, 0, 0, 255]);
    let mut top = Image::filled(4, 3, [0; 4]);
    for ty in 0..3 {
        for tx in 0..4 {
            top.set_pixel(tx, ty, [10 + tx as u8, 20 + ty as u8, 30, 255]);
        }
    }
    let all = full(&base);
    for (x, y) in [(-2i64, -1i64), (4, 3), (-3, 4), (0, 0), (2, 2)] {
        let out = edit::composite(&base, &top, x, y, 100, &all).unwrap();
        for by in 0..5i64 {
            for bx in 0..6i64 {
                let (tx, ty) = (bx - x, by - y);
                let inside = (0..4).contains(&tx) && (0..3).contains(&ty);
                let want = if inside { top.pixel(tx as u32, ty as u32) } else { [0, 0, 0, 255] };
                assert_eq!(out.pixel(bx as u32, by as u32), want, "at {x},{y}: base {bx},{by}");
            }
        }
    }
    // Outside the mask the base stays.
    let m = Mask::from_rect(6, 5, Rect { x: 0, y: 0, w: 1, h: 5 }).unwrap();
    let out = edit::composite(&base, &top, 0, 0, 100, &m).unwrap();
    assert_eq!((out.pixel(0, 0), out.pixel(1, 0)), ([10, 20, 30, 255], [0, 0, 0, 255]));
    // No overlap at all is an error, also at the extremes of x and y.
    for (x, y) in [(6i64, 0i64), (-4, 0), (0, 5), (0, -3), (1 << 31, 0), (-(1 << 31), -(1 << 31))] {
        assert_eq!(
            edit::composite(&base, &top, x, y, 100, &all).unwrap_err(),
            format!("top (4x3 at {x},{y}) does not overlap the 6x5 image")
        );
    }
}
