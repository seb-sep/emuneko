//! [`Frame`]: the one image type cores hand to renderers.

use anyhow::{Result, bail, ensure};

/// Bytes per pixel. The format is fixed: RGBA8 (bytes R, G, B, A), sRGB.
/// Alpha is ignored; frames are treated as opaque.
pub const BYTES_PER_PIXEL: usize = 4;

/// A rectangle in pixels, used to pick the visible part of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// A borrowed, strided RGBA8 image.
///
/// Pixel `(x, y)` occupies bytes `y * pitch + x * 4 .. + 4`. Rows run top to
/// bottom; each row holds `width` pixels followed by optional padding up to
/// `pitch` bytes. The constructor checks the layout once, so readers can
/// index without re-validating.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    pitch: usize,
    /// Known to have square pixels, whatever its size (see
    /// [`with_square_pixels`](Self::with_square_pixels)).
    square: bool,
}

impl<'a> Frame<'a> {
    /// `pitch` is the distance in bytes from the start of one row to the
    /// next. Requires `pitch >= width * 4` and enough data for every row; the
    /// last row's padding need not exist (so cropped views can end early).
    pub fn new(data: &'a [u8], width: usize, height: usize, pitch: usize) -> Result<Self> {
        ensure!(width > 0 && height > 0, "empty frame ({width}x{height})");
        let row = width * BYTES_PER_PIXEL;
        ensure!(
            pitch >= row,
            "pitch {pitch} B is shorter than a {width}-pixel row ({row} B)"
        );
        let need = pitch * (height - 1) + row;
        ensure!(
            data.len() >= need,
            "{width}x{height} frame with pitch {pitch} needs {need} B, got {}",
            data.len()
        );
        Ok(Self {
            data,
            width,
            height,
            pitch,
            square: false,
        })
    }

    /// Mark the pixels square. Renderers otherwise go by the size: a frame
    /// twice as wide as tall (or taller than wide) is taken for a SNES
    /// hi-res (or interlaced) one, with pixels half as wide (or tall), which
    /// a wide picture made of several screens isn't.
    pub fn with_square_pixels(self) -> Self {
        Self {
            square: true,
            ..self
        }
    }

    pub fn has_square_pixels(&self) -> bool {
        self.square
    }

    /// A tightly packed frame: `pitch == width * 4`.
    pub fn packed(data: &'a [u8], width: usize, height: usize) -> Result<Self> {
        Self::new(data, width, height, width * BYTES_PER_PIXEL)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Row `y`: exactly `width * 4` bytes, padding excluded.
    pub fn row(&self, y: usize) -> &'a [u8] {
        let start = y * self.pitch;
        &self.data[start..start + self.width * BYTES_PER_PIXEL]
    }

    /// A zero-copy view of `r`, keeping the same pitch.
    pub fn crop(&self, r: Rect) -> Result<Frame<'a>> {
        if r.w == 0 || r.h == 0 || r.x + r.w > self.width || r.y + r.h > self.height {
            bail!(
                "crop {}x{}+{}+{} is outside the {}x{} frame",
                r.w,
                r.h,
                r.x,
                r.y,
                self.width,
                self.height
            );
        }
        let start = r.y * self.pitch + r.x * BYTES_PER_PIXEL;
        let f = Frame::new(&self.data[start..], r.w, r.h, self.pitch)?;
        Ok(Frame {
            square: self.square,
            ..f
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 image where each pixel's red byte is its index.
    fn img(pitch: usize) -> Vec<u8> {
        let mut v = vec![0xEE; pitch * 2];
        for y in 0..2 {
            for x in 0..3 {
                v[y * pitch + x * 4] = (y * 3 + x) as u8;
            }
        }
        v
    }

    #[test]
    fn rows_skip_padding() {
        let data = img(16);
        let f = Frame::new(&data, 3, 2, 16).unwrap();
        assert_eq!(f.row(1).len(), 12);
        assert_eq!(f.row(1)[0], 3);
        assert_eq!(f.row(1)[8], 5);
    }

    #[test]
    fn crop_is_a_view() {
        let data = img(16);
        let f = Frame::new(&data, 3, 2, 16).unwrap();
        let c = f
            .crop(Rect {
                x: 1,
                y: 1,
                w: 2,
                h: 1,
            })
            .unwrap();
        assert_eq!((c.width(), c.height()), (2, 1));
        assert_eq!(c.row(0)[0], 4);
        assert_eq!(c.row(0)[4], 5);
        assert!(
            f.crop(Rect {
                x: 2,
                y: 0,
                w: 2,
                h: 1
            })
            .is_err()
        );
    }

    #[test]
    fn rejects_bad_layouts() {
        let data = img(12);
        assert!(Frame::packed(&data, 3, 2).is_ok());
        assert!(Frame::new(&data, 3, 2, 8).is_err()); // pitch < row
        assert!(Frame::packed(&data, 3, 3).is_err()); // too short
        assert!(Frame::packed(&data, 0, 2).is_err());
        // Last row's padding may be missing: 16 B first row + 12 B last row.
        let padded = img(16);
        assert!(Frame::new(&padded[..28], 3, 2, 16).is_ok());
        assert!(Frame::new(&padded[..27], 3, 2, 16).is_err());
    }
}
