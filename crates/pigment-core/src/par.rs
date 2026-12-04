//! Row-band parallelism for image kernels.
//!
//! An output buffer is cut into bands of whole rows. The band layout depends only on the
//! image width (never on the thread count), and results come back in band order, so output
//! bytes and reports are the same for every thread count.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

/// Most threads one kernel uses. Per-thread scratch is always budgeted for this many.
pub const THREAD_CAP: usize = 16;

/// Pixels per band (at least; a band is whole rows).
pub const BAND_PX: usize = 1 << 16;

/// Columns per tile in a vertical pass: 256 * 4 i64 accumulators = 8 KiB.
pub const TILE_W: usize = 256;

/// Rows `y .. y + h` of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    pub y: u32,
    pub h: u32,
}

/// Rows per band for an image `width` px wide: enough rows to hold `band_px` pixels.
pub fn band_rows(width: u32, band_px: usize) -> usize {
    band_px.div_ceil(width.max(1) as usize).max(1)
}

/// Runs `f` on every band of `out`, a `width`-px-wide image with `per_px` elements per
/// pixel, on up to `threads` threads (clamped to `1..=THREAD_CAP`). Returns the results in
/// band order. A panic in a band is re-raised after all threads stop; if several bands
/// panic, the lowest band's payload is used, so the panic is the same for every `threads`.
pub fn rows<T: Send, R: Send>(
    out: &mut [T],
    width: u32,
    per_px: usize,
    threads: usize,
    f: impl Fn(Band, &mut [T]) -> R + Sync,
) -> Vec<R> {
    rows_in(BAND_PX, out, width, per_px, threads, f)
}

/// [`rows`] with a chosen band size (tests use small bands).
pub(crate) fn rows_in<T: Send, R: Send>(
    band_px: usize,
    out: &mut [T],
    width: u32,
    per_px: usize,
    threads: usize,
    f: impl Fn(Band, &mut [T]) -> R + Sync,
) -> Vec<R> {
    if out.is_empty() {
        return Vec::new();
    }
    let row_len = width as usize * per_px;
    assert!(row_len > 0 && out.len().is_multiple_of(row_len), "buffer is not whole rows");
    let band_h = band_rows(width, band_px);
    let jobs: Vec<_> = out
        .chunks_mut(band_h * row_len)
        .enumerate()
        .map(|(i, c)| {
            let band = Band { y: (i * band_h) as u32, h: (c.len() / row_len) as u32 };
            Mutex::new(Some((band, c)))
        })
        .collect();
    let results: Vec<_> = jobs.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    // Every thread, the caller included, takes the next band until none are left.
    let work = || {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = jobs.get(i) else { break };
            let (band, chunk) = lock(job).take().expect("each band is taken once");
            let r = panic::catch_unwind(AssertUnwindSafe(|| f(band, chunk)));
            *lock(&results[i]) = Some(r);
        }
    };
    let n = threads.clamp(1, THREAD_CAP).min(jobs.len());
    thread::scope(|s| {
        for _ in 1..n {
            // A thread that cannot start is not needed: the others drain its bands.
            let _ = thread::Builder::new().stack_size(1 << 20).spawn_scoped(s, work);
        }
        work();
    });
    let mut done = Vec::with_capacity(results.len());
    for r in results {
        match r.into_inner().unwrap_or_else(PoisonError::into_inner).expect("every band ran") {
            Ok(v) => done.push(v),
            Err(payload) => panic::resume_unwind(payload),
        }
    }
    done
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::Rng;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// Fills each element with a value that depends on its position, and returns
    /// (band.y, band.h, sum of the band's new values) as the band's reduction.
    fn fill(band: Band, chunk: &mut [u32], width: u32) -> (u32, u32, u64) {
        let start = band.y as usize * width as usize * 3;
        let mut sum = 0;
        for (i, v) in chunk.iter_mut().enumerate() {
            *v ^= ((start + i) as u32).wrapping_mul(2_654_435_761);
            sum += u64::from(*v);
        }
        (band.y, band.h, sum)
    }

    fn run(width: u32, height: u32, threads: usize, seed: u64) -> (Vec<u32>, Vec<(u32, u32, u64)>) {
        let mut rng = Rng::new(seed);
        let mut buf: Vec<u32> = (0..width * height * 3).map(|_| rng.next_u64() as u32).collect();
        let r = rows_in(64, &mut buf, width, 3, threads, |b, c| fill(b, c, width));
        (buf, r)
    }

    #[test]
    fn par_rows_1_vs_n_same_bytes() {
        for width in [1u32, 7, 64, 333] {
            for px in [10_000u32, 23_456, 50_000] {
                let height = px.div_ceil(width);
                let (want, want_r) = run(width, height, 1, u64::from(px + width));
                // Band order: bands are consecutive and cover every row once.
                let mut y = 0;
                for &(by, bh, _) in &want_r {
                    assert_eq!(by, y);
                    y += bh;
                }
                assert_eq!(y, height);
                for threads in [2, 3, 7, 16, 64] {
                    let (got, got_r) = run(width, height, threads, u64::from(px + width));
                    assert!(got == want, "bytes differ: width {width}, {px} px, {threads} threads");
                    assert_eq!(got_r, want_r, "reductions differ: width {width}, {px} px, {threads} threads");
                }
            }
        }
    }

    #[test]
    fn par_band_layout_ignores_threads() {
        for width in [1u32, 5, 64, 1000] {
            let mut want = None;
            for threads in [1, 2, 4, 16, 100] {
                let mut buf = vec![0u8; width as usize * 97];
                let bands = rows_in(300, &mut buf, width, 1, threads, |b, _| b);
                match &want {
                    None => want = Some(bands),
                    Some(w) => assert_eq!(&bands, w, "width {width}, {threads} threads"),
                }
            }
        }
        assert_eq!(band_rows(1, BAND_PX), BAND_PX);
        assert_eq!(band_rows(1000, BAND_PX), 66);
        assert_eq!(band_rows(100_000, BAND_PX), 1);
    }

    #[test]
    fn par_more_threads_than_bands() {
        let mut buf = vec![0u16; 10 * 13];
        // 64 px per band at width 10: 7 rows per band, so 2 bands.
        let r = rows_in(64, &mut buf, 10, 1, 64, |b, c| {
            c.iter_mut().for_each(|v| *v = b.y as u16 + 1);
            b
        });
        assert_eq!(r, vec![Band { y: 0, h: 7 }, Band { y: 7, h: 6 }]);
        assert!(buf[..70].iter().all(|&v| v == 1) && buf[70..].iter().all(|&v| v == 8));
    }

    #[test]
    fn par_uneven_last_band() {
        // 100 px per band at width 30: 4 rows per band; 11 rows give bands 4, 4, 3.
        for threads in [1, 2, 3, 16] {
            let mut buf = vec![0u8; 30 * 11 * 2];
            let r = rows_in(100, &mut buf, 30, 2, threads, |b, c| {
                assert_eq!(c.len(), b.h as usize * 30 * 2);
                c.fill(b.h as u8);
                (b.y, b.h)
            });
            assert_eq!(r, vec![(0, 4), (4, 4), (8, 3)]);
            assert!(buf[..480].iter().all(|&v| v == 4) && buf[480..].iter().all(|&v| v == 3));
        }
        // Empty output: no bands, no calls.
        let r = rows::<u8, ()>(&mut [], 5, 4, 4, |_, _| panic!("no band"));
        assert!(r.is_empty());
    }

    #[test]
    fn par_panic_payload_is_lowest_band() {
        for threads in [1, 2, 3, 7, 16] {
            let mut buf = vec![0u8; 8 * 12];
            let got = catch_unwind(AssertUnwindSafe(|| {
                rows_in(8, &mut buf, 8, 1, threads, |b, _| {
                    if b.y == 3 || b.y == 9 {
                        panic!("band {}", b.y);
                    }
                })
            }));
            let payload = got.expect_err("a band panicked");
            let text = payload.downcast_ref::<String>().cloned().unwrap_or_default();
            assert_eq!(text, "band 3", "{threads} threads");
        }
    }

    #[test]
    fn par_generic_bool_mask() {
        let (w, h) = (50u32, 40u32);
        let mut m = vec![false; (w * h) as usize];
        let counts = rows_in(256, &mut m, w, 1, 4, |b, c| {
            for (i, v) in c.iter_mut().enumerate() {
                let (x, y) = (i as u32 % w, b.y + i as u32 / w);
                *v = (x + y).is_multiple_of(3);
            }
            c.iter().filter(|&&v| v).count()
        });
        assert_eq!(counts.iter().sum::<usize>(), m.iter().filter(|&&v| v).count());
        assert!(m.iter().enumerate().all(|(i, &v)| v == (i as u32 % w + i as u32 / w).is_multiple_of(3)));
    }
}
