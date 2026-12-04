//! Edits: masked pixel changes.

use crate::{Image, Mask};

fn map_masked(img: &Image, mask: &Mask, f: impl Fn([u8; 4]) -> [u8; 4]) -> Image {
    assert_eq!((img.width(), img.height()), (mask.width(), mask.height()), "mask size differs");
    let mut data = img.as_rgba8().to_vec();
    for (p, &on) in data.as_chunks_mut::<4>().0.iter_mut().zip(mask.bits()) {
        if on {
            *p = f(*p);
        }
    }
    Image::from_rgba8(img.width(), img.height(), data).expect("same size")
}

/// Sets the colour of every masked pixel to `rgb`, keeping each pixel's alpha.
pub fn recolor(img: &Image, mask: &Mask, rgb: [u8; 3]) -> Image {
    map_masked(img, mask, |p| [rgb[0], rgb[1], rgb[2], p[3]])
}

/// Replaces the colour of every masked, visible (alpha > 0) pixel with the nearest palette
/// colour by squared RGB distance (the first one wins ties), keeping each pixel's alpha.
pub fn palette_map(img: &Image, palette: &[[u8; 4]], mask: &Mask) -> Image {
    assert!(!palette.is_empty(), "empty palette");
    map_masked(img, mask, |p| {
        if p[3] == 0 {
            return p;
        }
        let d = |c: &[u8; 4]| (0..3).map(|i| (i32::from(p[i]) - i32::from(c[i])).pow(2)).sum::<i32>();
        let best = palette.iter().min_by_key(|c| d(c)).expect("non-empty");
        [best[0], best[1], best[2], p[3]]
    })
}
