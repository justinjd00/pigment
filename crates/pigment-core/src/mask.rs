use crate::Rect;

/// A selection: one flag per pixel of a `width` x `height` image.
#[derive(Clone, PartialEq, Eq)]
pub struct Mask {
    width: u32,
    height: u32,
    // ponytail: one byte per pixel; pack bits if masks ever dominate memory.
    bits: Vec<bool>,
}

impl std::fmt::Debug for Mask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mask({}x{}, {} px)", self.width, self.height, self.count())
    }
}

impl Mask {
    /// An empty mask.
    pub fn new(width: u32, height: u32) -> Mask {
        Mask { width, height, bits: vec![false; width as usize * height as usize] }
    }

    /// A mask with every pixel set.
    pub fn full(width: u32, height: u32) -> Mask {
        Mask { width, height, bits: vec![true; width as usize * height as usize] }
    }

    pub(crate) fn from_bits(width: u32, height: u32, bits: Vec<bool>) -> Mask {
        debug_assert_eq!(bits.len(), width as usize * height as usize);
        Mask { width, height, bits }
    }

    /// The pixels of `r`, which must lie fully inside the image and be non-empty.
    pub fn from_rect(width: u32, height: u32, r: Rect) -> Result<Mask, String> {
        let fits_x = r.x.checked_add(r.w).is_some_and(|e| e <= width);
        let fits_y = r.y.checked_add(r.h).is_some_and(|e| e <= height);
        if r.w == 0 || r.h == 0 || !fits_x || !fits_y {
            return Err(format!(
                "bbox {r} is outside the {width}x{height} image (valid: x+w<={width}, y+h<={height}, w,h>=1)"
            ));
        }
        let mut m = Mask::new(width, height);
        for y in r.y..r.y + r.h {
            let row = y as usize * width as usize;
            m.bits[row + r.x as usize..row + (r.x + r.w) as usize].fill(true);
        }
        Ok(m)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn bits(&self) -> &[bool] {
        &self.bits
    }

    pub fn get(&self, x: u32, y: u32) -> bool {
        self.bits[y as usize * self.width as usize + x as usize]
    }

    pub fn set(&mut self, x: u32, y: u32, on: bool) {
        self.bits[y as usize * self.width as usize + x as usize] = on;
    }

    /// Number of selected pixels.
    pub fn count(&self) -> u64 {
        self.bits.iter().filter(|&&b| b).count() as u64
    }

    /// The smallest rectangle holding every selected pixel; `None` if empty.
    pub fn bbox(&self) -> Option<Rect> {
        bbox_of(self.width, self.bits.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i))
    }

    fn zip(&self, other: &Mask, f: impl Fn(bool, bool) -> bool) -> Mask {
        assert_eq!((self.width, self.height), (other.width, other.height), "mask sizes differ");
        let bits = self.bits.iter().zip(&other.bits).map(|(&a, &b)| f(a, b)).collect();
        Mask { width: self.width, height: self.height, bits }
    }

    /// Pixels in both (`a & b`).
    pub fn and(&self, other: &Mask) -> Mask {
        self.zip(other, |a, b| a && b)
    }

    /// Pixels in either (`a + b`).
    pub fn or(&self, other: &Mask) -> Mask {
        self.zip(other, |a, b| a || b)
    }

    /// Pixels in `self` but not in `other` (`a - b`).
    pub fn minus(&self, other: &Mask) -> Mask {
        self.zip(other, |a, b| a && !b)
    }

    /// Every pixel not selected (`~a`).
    pub fn not(&self) -> Mask {
        Mask { width: self.width, height: self.height, bits: self.bits.iter().map(|b| !b).collect() }
    }

    /// Adds every pixel within `n` px (Chebyshev: a square of side 2n+1). Pixels outside the
    /// image count as unselected.
    pub fn grow(&self, n: u32) -> Mask {
        if n == 0 {
            return self.clone();
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let n = n.min(self.width.max(self.height)) as usize;
        // Separable max filter: rows, then columns, each with a running prefix count.
        let mut tmp = vec![false; w * h];
        let mut prefix = vec![0u32; w.max(h) + 1];
        for y in 0..h {
            for x in 0..w {
                prefix[x + 1] = prefix[x] + u32::from(self.bits[y * w + x]);
            }
            for x in 0..w {
                tmp[y * w + x] = prefix[(x + n + 1).min(w)] > prefix[x.saturating_sub(n)];
            }
        }
        let mut out = vec![false; w * h];
        for x in 0..w {
            for y in 0..h {
                prefix[y + 1] = prefix[y] + u32::from(tmp[y * w + x]);
            }
            for y in 0..h {
                out[y * w + x] = prefix[(y + n + 1).min(h)] > prefix[y.saturating_sub(n)];
            }
        }
        Mask { width: self.width, height: self.height, bits: out }
    }

    /// Removes every pixel within `n` px of an unselected one. The image border does not erode.
    pub fn shrink(&self, n: u32) -> Mask {
        self.not().grow(n).not()
    }

    /// Keeps the connected parts whose pixel count is in `min..=max`.
    pub fn components(&self, min: u64, max: u64, conn8: bool) -> Mask {
        let (w, h) = (self.width, self.height);
        let mut seen = vec![false; self.bits.len()];
        let mut out = Mask::new(w, h);
        // Each holds every pixel at most once; sized up front so they never reallocate.
        let (mut stack, mut part) = (Vec::with_capacity(self.bits.len()), Vec::with_capacity(self.bits.len()));
        for start in 0..self.bits.len() {
            if !self.bits[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            stack.push(start as u32);
            part.clear();
            while let Some(i) = stack.pop() {
                part.push(i);
                for_neighbours(i, w, h, conn8, |j| {
                    if self.bits[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j as u32);
                    }
                });
            }
            if (min..=max).contains(&(part.len() as u64)) {
                for &i in &part {
                    out.bits[i as usize] = true;
                }
            }
        }
        out
    }
}

/// Calls `f` with the index of each in-bounds neighbour of pixel `i` (4 or 8 neighbours).
pub(crate) fn for_neighbours(i: u32, w: u32, h: u32, conn8: bool, mut f: impl FnMut(usize)) {
    let (x, y) = (i % w, i / w);
    let (x0, x1) = (x.saturating_sub(1), (x + 1).min(w - 1));
    let (y0, y1) = (y.saturating_sub(1), (y + 1).min(h - 1));
    for ny in y0..=y1 {
        for nx in x0..=x1 {
            let diagonal = nx != x && ny != y;
            if (nx, ny) != (x, y) && (conn8 || !diagonal) {
                f(ny as usize * w as usize + nx as usize);
            }
        }
    }
}

/// Bounding box of pixel indices in an image `width` wide.
pub(crate) fn bbox_of(width: u32, idx: impl Iterator<Item = usize>) -> Option<Rect> {
    let w = width as usize;
    let mut b: Option<(usize, usize, usize, usize)> = None;
    for i in idx {
        let (x, y) = (i % w, i / w);
        b = Some(match b {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    b.map(|(x0, y0, x1, y1)| Rect { x: x0 as u32, y: y0 as u32, w: (x1 - x0 + 1) as u32, h: (y1 - y0 + 1) as u32 })
}
