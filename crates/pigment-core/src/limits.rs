/// Resource limits that guard against decompression bombs and runaway scripts.
///
/// Every check happens before the matching allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest input file read from disk, in bytes.
    pub max_file_bytes: u64,
    /// Largest image (width * height) that may be decoded or produced.
    pub max_pixels: u64,
    /// Largest width or height.
    pub max_side: u32,
    /// Largest script, in bytes.
    pub max_script_bytes: usize,
    /// Most op calls one eval may run.
    pub max_ops: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 256 * 1024 * 1024,
            max_pixels: 100_000_000,
            max_side: 32_768,
            max_script_bytes: 256 * 1024,
            max_ops: 10_000,
        }
    }
}

impl Limits {
    /// Checks image dimensions against the limits. Returns a human-readable reason on failure.
    pub fn check_dims(&self, width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err(format!("image is {width}x{height}; both sides must be at least 1"));
        }
        if width > self.max_side || height > self.max_side {
            return Err(format!("image is {width}x{height}; max side is {} (limit max_side)", self.max_side));
        }
        let pixels = u64::from(width) * u64::from(height);
        if pixels > self.max_pixels {
            return Err(format!(
                "image is {width}x{height} = {pixels} px; max is {} px (limit max_pixels)",
                self.max_pixels
            ));
        }
        Ok(())
    }
}
