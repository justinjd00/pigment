/// An 8-bit-per-channel RGBA image, rows top to bottom, no padding.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

/// A rectangle given as x, y, width, height (the same order Pigment prints).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl std::fmt::Display for Rect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{},{},{},{}", self.x, self.y, self.w, self.h)
    }
}

impl Image {
    /// Wraps raw RGBA8 bytes. Fails if the length is not `width * height * 4`.
    pub fn from_rgba8(width: u32, height: u32, data: Vec<u8>) -> Result<Image, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| format!("{width}x{height} overflows"))?;
        if data.len() != expected {
            return Err(format!("{width}x{height} RGBA8 needs {expected} bytes, got {}", data.len()));
        }
        Ok(Image { width, height, data })
    }

    /// A solid image filled with one RGBA colour.
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Image {
        let data = rgba.repeat(width as usize * height as usize);
        Image { width, height, data }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Raw RGBA8 bytes.
    pub fn as_rgba8(&self) -> &[u8] {
        &self.data
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.data[i..i + 4].copy_from_slice(&rgba);
    }

    /// Cuts out `r`. The rectangle must lie fully inside the image and be non-empty.
    pub fn crop(&self, r: Rect) -> Result<Image, String> {
        let fits_x = r.x.checked_add(r.w).is_some_and(|e| e <= self.width);
        let fits_y = r.y.checked_add(r.h).is_some_and(|e| e <= self.height);
        if r.w == 0 || r.h == 0 || !fits_x || !fits_y {
            return Err(format!(
                "crop {r} is outside the {}x{} image (valid: x+w<={}, y+h<={}, w,h>=1)",
                self.width, self.height, self.width, self.height
            ));
        }
        let row = self.width as usize * 4;
        let mut data = Vec::with_capacity(r.w as usize * r.h as usize * 4);
        for y in r.y..r.y + r.h {
            let start = y as usize * row + r.x as usize * 4;
            data.extend_from_slice(&self.data[start..start + r.w as usize * 4]);
        }
        Ok(Image { width: r.w, height: r.h, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_copies_exact_window() {
        let mut img = Image::filled(4, 3, [0, 0, 0, 255]);
        img.set_pixel(1, 1, [1, 2, 3, 4]);
        img.set_pixel(2, 2, [5, 6, 7, 8]);
        let c = img.crop(Rect { x: 1, y: 1, w: 2, h: 2 }).unwrap();
        assert_eq!((c.width(), c.height()), (2, 2));
        assert_eq!(c.pixel(0, 0), [1, 2, 3, 4]);
        assert_eq!(c.pixel(1, 1), [5, 6, 7, 8]);
        assert_eq!(c.pixel(1, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn crop_rejects_out_of_bounds_and_overflow() {
        let img = Image::filled(4, 3, [0; 4]);
        assert!(img.crop(Rect { x: 3, y: 0, w: 2, h: 1 }).is_err());
        assert!(img.crop(Rect { x: 0, y: 0, w: 0, h: 1 }).is_err());
        assert!(img.crop(Rect { x: u32::MAX, y: 0, w: 2, h: 1 }).is_err());
    }
}
