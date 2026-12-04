//! M1 pixel-level guarantees: selectors, mask algebra, recolor, checks.

use pigment_core::fixtures::{self, Rng};
use pigment_core::{Image, Mask, Rect, check, edit, select};

fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
    Rect { x, y, w, h }
}

/// A random mask on a `w`x`h` image built from the selectors and the algebra.
fn random_mask(rng: &mut Rng, img: &Image) -> Mask {
    let (w, h) = (img.width(), img.height());
    let leaf = |rng: &mut Rng| -> Mask {
        match rng.below(5) {
            0 => {
                let (x, y) = (rng.below(w), rng.below(h));
                let r = rect(x, y, 1 + rng.below(w - x), 1 + rng.below(h - y));
                Mask::from_rect(w, h, r).unwrap()
            }
            1 => select::color(img, img.pixel(rng.below(w), rng.below(h)), rng.below(64) as u8),
            2 => select::flood(img, rng.below(w), rng.below(h), rng.below(40) as u8, rng.below(2) == 0),
            3 => select::lines(img, rng.below(160) as u8, 160 + rng.below(96) as u8),
            _ => select::alpha(img, rng.below(256) as u8, 255),
        }
    };
    let mut m = leaf(rng);
    for _ in 0..rng.below(4) {
        let other = leaf(rng);
        m = match rng.below(6) {
            0 => m.and(&other),
            1 => m.or(&other),
            2 => m.minus(&other),
            3 => m.not(),
            4 => m.grow(rng.below(4)),
            _ => m.shrink(rng.below(3)),
        };
    }
    m
}

#[test]
fn m1_recolor_no_pixel_outside_mask() {
    let mut rng = Rng::new(0x5eed_0001);
    let mut nonempty = 0;
    for (name, img) in fixtures::all() {
        for i in 0..200 {
            let m = random_mask(&mut rng, &img);
            let to = [rng.below(256) as u8, rng.below(256) as u8, rng.below(256) as u8];
            let out = edit::recolor(&img, &m, to);
            nonempty += usize::from(m.count() > 0);
            for y in 0..img.height() {
                for x in 0..img.width() {
                    let (a, b) = (img.pixel(x, y), out.pixel(x, y));
                    if m.get(x, y) {
                        // A transparent pixel keeps its bytes (M1b review #8).
                        let want = if a[3] == 0 { a } else { [to[0], to[1], to[2], a[3]] };
                        assert_eq!(b, want, "{name} mask {i} at {x},{y}: inside");
                    } else {
                        assert_eq!(a, b, "{name} mask {i} at {x},{y}: outside changed");
                    }
                }
            }
            assert!(check::unchanged_outside(&img, &out, &m).is_ok());
        }
    }
    assert!(nonempty > 400, "the generator must mostly make non-empty masks, got {nonempty}/600");
}

#[test]
fn m1_color_tol_chebyshev_inclusive() {
    let mut img = Image::filled(5, 1, [100, 100, 100, 255]);
    img.set_pixel(1, 0, [110, 100, 100, 255]); // max channel diff 10
    img.set_pixel(2, 0, [111, 100, 100, 255]); // 11
    img.set_pixel(3, 0, [110, 110, 110, 245]); // 10 on every channel: Chebyshev 10 (Euclid ~20)
    img.set_pixel(4, 0, [100, 100, 100, 244]); // alpha counts too: 11
    let m = select::color(&img, [100, 100, 100, 255], 10);
    let got: Vec<bool> = (0..5).map(|x| m.get(x, 0)).collect();
    assert_eq!(got, vec![true, true, false, true, false]);
    assert_eq!(select::color(&img, [100, 100, 100, 255], 0).count(), 1);
    assert_eq!(select::color(&img, [0, 0, 0, 0], 255).count(), 5);
}

#[test]
fn m1_flood_conn4_vs_conn8() {
    // A diagonal chain of white pixels on black: 4-connected sees one, 8-connected all three.
    let mut img = Image::filled(3, 3, [0, 0, 0, 255]);
    for i in 0..3 {
        img.set_pixel(i, i, [255, 255, 255, 255]);
    }
    assert_eq!(select::flood(&img, 0, 0, 0, false).count(), 1);
    assert_eq!(select::flood(&img, 0, 0, 0, true).count(), 3);
    // The black pixels split into two 4-connected corners, joined diagonally under 8-connectivity.
    assert_eq!(select::flood(&img, 1, 0, 0, false).count(), 3);
    assert_eq!(select::flood(&img, 1, 0, 0, true).count(), 6);
}

#[test]
fn m1_flood_follows_seed_colour_with_tolerance() {
    let img = fixtures::gradient(); // red rises 4 per column, green 4 per row, blue 2 per step
    let m = select::flood(&img, 0, 0, 8, false);
    // Chebyshev <= 8 from (0,0,0): x*4 <= 8, y*4 <= 8 and (x+y)*2 <= 8 -> x,y in 0..=2.
    assert_eq!(m.count(), 9);
    assert_eq!(m.bbox(), Some(rect(0, 0, 3, 3)));
}

#[test]
fn m1_lines_cover_the_antialiased_ring_and_no_paper() {
    let img = fixtures::lines();
    let m = select::lines(&img, 96, 160);
    let white = select::color(&img, [255, 255, 255, 255], 0);
    assert_eq!(m.and(&white).count(), 0, "paper must never be a line");
    // Every pixel darker than the soft threshold that touches the ring core is in the mask.
    let core = select::lines(&img, 96, 96);
    assert!(core.count() > 0 && m.count() > core.count(), "soft pixels extend the core");
    for y in 0..96 {
        for x in 0..96 {
            if m.get(x, y) {
                assert!(select::luma(img.pixel(x, y)) <= 160);
            }
        }
    }
    // Isolated mid-grey that touches no core is not a line.
    let mut grey = Image::filled(4, 1, [255, 255, 255, 255]);
    grey.set_pixel(0, 0, [150, 150, 150, 255]);
    grey.set_pixel(3, 0, [0, 0, 0, 255]);
    grey.set_pixel(2, 0, [150, 150, 150, 255]);
    let g = select::lines(&grey, 96, 160);
    assert_eq!((0..4).map(|x| g.get(x, 0)).collect::<Vec<_>>(), vec![false, false, true, true]);
    // Transparent dark pixels are not ink: luma is taken over white.
    let mut t = Image::filled(1, 1, [0, 0, 0, 0]);
    assert_eq!(select::lines(&t, 96, 160).count(), 0);
    t.set_pixel(0, 0, [0, 0, 0, 255]);
    assert_eq!(select::lines(&t, 96, 160).count(), 1);
}

#[test]
fn m1_mask_algebra_laws() {
    let mut rng = Rng::new(7);
    let img = fixtures::flats();
    for _ in 0..50 {
        let (a, b, c) = (random_mask(&mut rng, &img), random_mask(&mut rng, &img), random_mask(&mut rng, &img));
        assert_eq!(a.not().not(), a);
        assert_eq!(a.and(&b).not(), a.not().or(&b.not()), "De Morgan &");
        assert_eq!(a.or(&b).not(), a.not().and(&b.not()), "De Morgan +");
        assert_eq!(a.minus(&b), a.and(&b.not()));
        assert_eq!(a.and(&b.or(&c)), a.and(&b).or(&a.and(&c)), "distributive");
        assert_eq!(a.and(&b), b.and(&a));
        assert_eq!(a.or(&a), a);
        assert_eq!(a.minus(&a).count(), 0);
        assert_eq!(a.count() + a.not().count(), u64::from(img.width() * img.height()));
    }
}

#[test]
fn m1_grow_shrink() {
    let m = Mask::from_rect(10, 10, rect(4, 4, 2, 2)).unwrap();
    assert_eq!(m.grow(1).bbox(), Some(rect(3, 3, 4, 4)));
    assert_eq!(m.grow(1).count(), 16, "square element: corners included");
    assert_eq!(m.grow(100).count(), 100, "clipped at the border");
    assert_eq!(m.grow(0), m);
    assert_eq!(m.grow(1).shrink(1), m);
    assert_eq!(m.shrink(1).count(), 0);
    // The image border does not erode.
    let full = Mask::full(10, 10);
    assert_eq!(full.shrink(3), full);
    let edge = Mask::from_rect(10, 10, rect(0, 0, 3, 10)).unwrap();
    assert_eq!(edge.shrink(1).bbox(), Some(rect(0, 0, 2, 10)));
    // Duality on random masks.
    let mut rng = Rng::new(11);
    let img = fixtures::lines();
    for _ in 0..30 {
        let a = random_mask(&mut rng, &img);
        let n = rng.below(4);
        assert_eq!(a.shrink(n), a.not().grow(n).not());
        assert_eq!(a.grow(n).and(&a), a, "grow never loses pixels");
        assert_eq!(a.shrink(n).minus(&a).count(), 0, "shrink never adds pixels");
    }
}

#[test]
fn m1_components_filter_by_size() {
    let mut m = Mask::new(8, 3);
    for x in 0..3 {
        m.set(x, 0, true); // 3 px
    }
    m.set(5, 0, true); // 1 px
    m.set(6, 1, true); // touches (5,0) diagonally
    m.set(0, 2, true); // 1 px
    assert_eq!(m.components(2, u64::MAX, true).count(), 5); // 3 + diagonal pair
    assert_eq!(m.components(2, u64::MAX, false).count(), 3);
    assert_eq!(m.components(1, 1, false).count(), 3);
}

#[test]
fn m1_unchanged_outside_reports_count_bbox_coords_and_halo() {
    let img = fixtures::lines();
    let core = select::lines(&img, 96, 96);
    let out = edit::recolor(&img, &select::lines(&img, 96, 160), [200, 0, 0]);
    let e = check::unchanged_outside(&img, &out, &core).unwrap_err();
    let n = out_diff_outside(&img, &out, &core);
    assert!(e.starts_with(&format!("{n} px changed outside the mask in ")), "{e}");
    assert!(e.contains("\n  hint: all of them are within "), "{e}");
    assert!(e.contains(" px of the mask (anti-aliasing halo?); try grow("), "{e}");
}

fn out_diff_outside(a: &Image, b: &Image, m: &Mask) -> u64 {
    let mut n = 0;
    for y in 0..a.height() {
        for x in 0..a.width() {
            n += u64::from(!m.get(x, y) && a.pixel(x, y) != b.pixel(x, y));
        }
    }
    n
}

#[test]
fn m1_unchanged_outside_exact_text() {
    let base = Image::filled(20, 10, [0, 0, 0, 255]);
    let mut out = base.clone();
    for (x, y) in [(3, 2), (4, 2), (5, 2), (3, 3), (9, 8), (10, 8), (11, 8), (12, 8), (13, 8), (14, 8)] {
        out.set_pixel(x, y, [1, 0, 0, 255]);
    }
    let m = Mask::from_rect(20, 10, rect(9, 8, 2, 1)).unwrap();
    assert_eq!(
        check::unchanged_outside(&base, &out, &m).unwrap_err(),
        "8 px changed outside the mask in 3,2,12,7: 3,2 4,2 5,2 3,3 11,8 12,8 13,8 14,8"
    );
    out.set_pixel(19, 9, [1, 0, 0, 255]);
    assert_eq!(
        check::unchanged_outside(&base, &out, &m).unwrap_err(),
        "9 px changed outside the mask in 3,2,17,8, first 8: 3,2 4,2 5,2 3,3 11,8 12,8 13,8 14,8"
    );
    let small = Image::filled(2, 2, [0; 4]);
    assert_eq!(
        check::unchanged_outside(&base, &small, &Mask::new(2, 2)).unwrap_err(),
        "image is 2x2 but the baseline is 20x10; the sizes must match"
    );
}

#[test]
fn m1_palette_in_reports_offending_colors() {
    let mut img = Image::filled(10, 10, [0x7a, 0x3b, 0x2e, 255]);
    for x in 0..10 {
        img.set_pixel(x, 0, [0x8a, 0x4b, 0x3e, 255]); // off by 16 from the palette colour
    }
    img.set_pixel(0, 9, [255, 255, 255, 255]);
    img.set_pixel(1, 9, [255, 255, 255, 0]); // transparent: no visible colour, ignored
    let pal = [[0x7a, 0x3b, 0x2e, 255], [0, 0, 0, 255]];
    let all = Mask::full(10, 10);
    assert_eq!(
        check::palette_in(&img, &all, &pal, 0).unwrap_err(),
        "2 colours outside the palette on 11 px in 0,0,10,10: #8a4b3e x10 (nearest #7a3b2e, off 16), \
         #ffffff x1 (nearest #7a3b2e, off 209)"
    );
    assert!(check::palette_in(&img, &all, &pal, 209).is_ok());
    assert!(check::palette_in(&img, &Mask::from_rect(10, 10, rect(0, 1, 10, 8)).unwrap(), &pal, 0).is_ok());
}

#[test]
fn m1_other_checks() {
    let base = fixtures::flats();
    let red = [220, 40, 40, 255];
    let out = edit::recolor(&base, &select::color(&base, red, 0), [1, 2, 3]);
    assert_eq!(check::no_new_colors(&base, &out).unwrap_err(), "1 new colour on 832 px in 0,4,32,28: #010203 x832");
    assert!(check::no_new_colors(&base, &base).is_ok());
    assert!(check::changed_max(&base, &out, 832).is_ok());
    assert_eq!(check::changed_max(&base, &out, 10).unwrap_err(), "832 px changed in 0,4,32,28; max is 10");
    assert!(check::size_eq(&out, 64, 64).is_ok());
    assert_eq!(check::size_eq(&out, 64, 32).unwrap_err(), "image is 64x64, expected 64x32");
}

#[test]
fn m1_palette_map_picks_nearest_keeps_alpha() {
    let img = fixtures::flats();
    let pal = [[255, 0, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255], [0, 255, 0, 255]];
    let out = edit::palette_map(&img, &pal, &Mask::full(64, 64), 1);
    assert_eq!(out.pixel(0, 10), [255, 0, 0, 255]);
    assert_eq!(out.pixel(0, 0), [255, 0, 0, 128], "alpha kept");
    assert_eq!(out.pixel(40, 40), [255, 255, 0, 255]);
    assert_eq!(out.pixel(30, 30), [0, 0, 0, 0], "transparent pixels untouched");
    let only_left = edit::palette_map(&img, &pal, &Mask::from_rect(64, 64, rect(0, 0, 32, 64)).unwrap(), 3);
    assert_eq!(only_left.pixel(40, 40), img.pixel(40, 40));
}
