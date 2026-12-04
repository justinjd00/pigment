//! M1b kernels at the pixel level: the banded, tiled, threaded engine against a plain serial
//! reference, exactness properties, degenerate sizes and the `Work` budget.

use pigment_core::Image;
use pigment_core::fixtures::Rng;
use pigment_core::kernel::tables::{K, Taps, resize_taps};
use pigment_core::kernel::{Work, premultiply, resize, resize_work, unpremultiply};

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

// ---- helpers ----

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
    let w = resize_work(4000, 3000, 2000, 1500);
    assert_eq!((w.out, w.inter), (4 * 2000 * 1500, 8 * 2000 * 3000));
    assert_eq!(resize_work(4000, 3000, 2000, 3000).inter, 0);
}
