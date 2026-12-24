//! Half-block renderer: each terminal cell shows two vertically stacked pixels
//! using `▀` (upper half block). The foreground color paints the top pixel and
//! the background color paints the bottom pixel.
//!
//! Output is diffed against the previous frame so only changed cells are
//! re-emitted, and redundant SGR color sequences are skipped.

use super::{Rendered, Renderer, Stats, Viewport};
use emuneko_core::cores::{BYTES_PER_PIXEL, Frame};

pub type Rgb = [u8; 3];

const UPPER_HALF: &[u8] = "▀".as_bytes();

/// Pre-rendered decimal strings for 0..=255 so we don't go through `fmt` for
/// every color component (there are ~6 per changed cell).
struct DecTable([[u8; 3]; 256], [u8; 256]);

impl DecTable {
    const fn new() -> Self {
        let mut digits = [[0u8; 3]; 256];
        let mut lens = [0u8; 256];
        let mut i = 0;
        while i < 256 {
            let n = i as u8;
            if n >= 100 {
                digits[i] = [b'0' + n / 100, b'0' + (n / 10) % 10, b'0' + n % 10];
                lens[i] = 3;
            } else if n >= 10 {
                digits[i] = [b'0' + n / 10, b'0' + n % 10, 0];
                lens[i] = 2;
            } else {
                digits[i] = [b'0' + n, 0, 0];
                lens[i] = 1;
            }
            i += 1;
        }
        Self(digits, lens)
    }

    #[inline]
    fn push(&self, out: &mut Vec<u8>, n: u8) {
        let n = n as usize;
        out.extend_from_slice(&self.0[n][..self.1[n] as usize]);
    }
}

static DEC: DecTable = DecTable::new();

fn push_usize(out: &mut Vec<u8>, n: usize) {
    let mut buf = itoa_buf(n);
    out.append(&mut buf);
}

fn itoa_buf(mut n: usize) -> Vec<u8> {
    if n == 0 {
        return vec![b'0'];
    }
    let mut v = Vec::with_capacity(5);
    while n > 0 {
        v.push(b'0' + (n % 10) as u8);
        n /= 10;
    }
    v.reverse();
    v
}

pub struct HalfBlock {
    /// Terminal area available for the image, in cells (from `set_area`).
    area: (usize, usize),
    /// (cols, rows, src_w, src_h) the current layout was computed for.
    fitted: Option<(usize, usize, usize, usize)>,
    /// Output image size in pixels (rows * 2 tall at most) and its placement.
    out_w: usize,
    out_h: usize,
    off_col: usize,
    off_row: usize,
    /// For each output pixel column/row, the source range to box-average.
    x_ranges: Vec<(usize, usize)>,
    y_ranges: Vec<(usize, usize)>,
    /// Scaled pixels for the current frame (out_w * out_h).
    scaled: Vec<Rgb>,
    /// Previously emitted (top, bottom) per cell; `None` forces a redraw.
    prev: Vec<Option<(Rgb, Rgb)>>,
    out: Vec<u8>,
    last: Stats,
    /// Integer-only scaling (sharper, but may leave more unused space).
    integer_scale: bool,
    square_pixels: bool,
}

impl HalfBlock {
    pub fn new(integer_scale: bool) -> Self {
        Self {
            area: (0, 0),
            fitted: None,
            out_w: 0,
            out_h: 0,
            off_col: 0,
            off_row: 0,
            x_ranges: Vec::new(),
            y_ranges: Vec::new(),
            scaled: Vec::new(),
            prev: Vec::new(),
            out: Vec::with_capacity(1 << 20),
            last: Stats::default(),
            integer_scale,
            square_pixels: false,
        }
    }

    /// Recompute the scaling layout if the terminal area or source size changed.
    fn fit(&mut self, src_w: usize, src_h: usize) {
        let (cols, rows) = self.area;
        let key = (cols, rows, src_w, src_h);
        if self.fitted == Some(key) {
            return;
        }
        self.fitted = Some(key);

        // A cell is roughly twice as tall as it is wide, so 1 cell = 1x2 square
        // pixels. Fit the source into cols x (rows * 2) pixels, preserving
        // aspect (of the square-pixel picture: hi-res frames come out half
        // as wide, their pixel pairs averaged).
        let (sx, sy) = if self.square_pixels {
            (1, 1)
        } else {
            super::stretch(src_w, src_h)
        };
        let (disp_w, disp_h) = (src_w * sx, src_h * sy);
        let max_w = cols.max(1) as f64;
        let max_h = (rows.max(1) * 2) as f64;
        let mut scale = (max_w / disp_w as f64).min(max_h / disp_h as f64);
        if self.integer_scale && scale >= 1.0 {
            scale = scale.floor();
        }
        let out_w = ((disp_w as f64 * scale).floor() as usize).clamp(1, cols.max(1));
        let mut out_h = ((disp_h as f64 * scale).floor() as usize).clamp(2, rows.max(1) * 2);
        out_h &= !1; // whole cells only

        self.out_w = out_w;
        self.out_h = out_h;
        self.off_col = cols.saturating_sub(out_w) / 2;
        self.off_row = rows.saturating_sub(out_h / 2) / 2;

        let ranges = |out: usize, src: usize| -> Vec<(usize, usize)> {
            (0..out)
                .map(|i| {
                    let a = i * src / out;
                    let b = ((i + 1) * src / out).max(a + 1).min(src);
                    (a, b)
                })
                .collect()
        };
        self.x_ranges = ranges(out_w, src_w);
        self.y_ranges = ranges(out_h, src_h);
        self.scaled = vec![[0; 3]; out_w * out_h];
        self.invalidate();
    }

    fn scale(&mut self, frame: &Frame<'_>) {
        for (oy, &(ya, yb)) in self.y_ranges.iter().enumerate() {
            for (ox, &(xa, xb)) in self.x_ranges.iter().enumerate() {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for sy in ya..yb {
                    let row = &frame.row(sy)[xa * BYTES_PER_PIXEL..xb * BYTES_PER_PIXEL];
                    for px in row.chunks_exact(BYTES_PER_PIXEL) {
                        r += px[0] as u32;
                        g += px[1] as u32;
                        b += px[2] as u32;
                    }
                }
                let n = ((yb - ya) * (xb - xa)) as u32;
                self.scaled[oy * self.out_w + ox] = [(r / n) as u8, (g / n) as u8, (b / n) as u8];
            }
        }
    }

    /// Encode a frame as an ANSI byte stream. If `full` is set, every cell is
    /// emitted regardless of the previous frame.
    fn encode(&mut self, frame: &Frame<'_>, full: bool) -> Stats {
        self.fit(frame.width(), frame.height());
        self.scale(frame);
        let out = &mut self.out;
        out.clear();
        // Begin synchronized update (DEC mode 2026) so the terminal presents the
        // frame atomically instead of tearing mid-draw.
        out.extend_from_slice(b"\x1b[?2026h");

        let cell_rows = self.out_h / 2;
        let mut fg: Option<Rgb> = None;
        let mut bg: Option<Rgb> = None;
        let mut changed = 0usize;

        for cy in 0..cell_rows {
            // Where the terminal cursor currently is on this row, if known.
            let mut cursor_col: Option<usize> = None;
            for cx in 0..self.out_w {
                let top = self.scaled[(cy * 2) * self.out_w + cx];
                let bot = self.scaled[(cy * 2 + 1) * self.out_w + cx];
                let idx = cy * self.out_w + cx;
                if !full && self.prev[idx] == Some((top, bot)) {
                    continue;
                }
                self.prev[idx] = Some((top, bot));
                changed += 1;

                if cursor_col != Some(cx) {
                    out.extend_from_slice(b"\x1b[");
                    push_usize(out, self.off_row + cy + 1);
                    out.push(b';');
                    push_usize(out, self.off_col + cx + 1);
                    out.push(b'H');
                }

                // Solid cells: a space only needs the background color.
                let solid = top == bot;
                let need_fg = !solid && fg != Some(top);
                let need_bg = bg != Some(bot);
                if need_fg || need_bg {
                    out.extend_from_slice(b"\x1b[");
                    if need_fg {
                        out.extend_from_slice(b"38;2;");
                        DEC.push(out, top[0]);
                        out.push(b';');
                        DEC.push(out, top[1]);
                        out.push(b';');
                        DEC.push(out, top[2]);
                        fg = Some(top);
                    }
                    if need_bg {
                        if need_fg {
                            out.push(b';');
                        }
                        out.extend_from_slice(b"48;2;");
                        DEC.push(out, bot[0]);
                        out.push(b';');
                        DEC.push(out, bot[1]);
                        out.push(b';');
                        DEC.push(out, bot[2]);
                        bg = Some(bot);
                    }
                    out.push(b'm');
                }
                if solid {
                    out.push(b' ');
                } else {
                    out.extend_from_slice(UPPER_HALF);
                }
                cursor_col = Some(cx + 1);
            }
        }

        out.extend_from_slice(b"\x1b[0m\x1b[?2026l");
        Stats {
            bytes: out.len(),
            cells_changed: changed,
            cells_total: cell_rows * self.out_w,
        }
    }
}

impl Renderer for HalfBlock {
    fn set_area(&mut self, cols: usize, rows: usize) {
        self.area = (cols, rows);
    }

    fn set_square_pixels(&mut self, square: bool) {
        if self.square_pixels != square {
            self.square_pixels = square;
            self.fitted = None;
        }
    }
    fn invalidate(&mut self) {
        self.prev = vec![None; (self.out_w) * (self.out_h / 2)];
    }
    fn render(&mut self, frame: &Frame<'_>, full: bool) -> Rendered<'_> {
        let stats = self.encode(frame, full);
        self.last = stats;
        Rendered {
            bytes: &self.out,
            stats,
        }
    }
    fn image_cells(&self) -> (usize, usize) {
        (self.out_w, self.out_h / 2)
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            col: self.off_col,
            row: self.off_row,
            cols: self.out_w,
            rows: self.out_h / 2,
        }
    }
    fn detail(&self) -> String {
        format!(
            "halfblock {}/{} cells",
            self.last.cells_changed, self.last.cells_total
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, px: impl Fn(usize) -> [u8; 4]) -> Vec<u8> {
        (0..w * h).flat_map(px).collect()
    }

    #[test]
    fn hires_frames_keep_their_aspect() {
        let mut hb = HalfBlock::new(true);
        hb.set_area(256, 112);
        let lo = frame(256, 224, |_| [0, 0, 0, 255]);
        hb.render(&Frame::packed(&lo, 256, 224).unwrap(), true);
        assert_eq!(hb.image_cells(), (256, 112));
        // 512 wide: the same picture, each output pixel averaging two.
        let hi = frame(512, 224, |i| {
            if i % 2 == 0 {
                [200, 0, 0, 255]
            } else {
                [0, 0, 100, 255]
            }
        });
        hb.render(&Frame::packed(&hi, 512, 224).unwrap(), true);
        assert_eq!(hb.image_cells(), (256, 112));
        assert_eq!(hb.scaled[0], [100, 0, 50]);
        let tall = frame(256, 448, |_| [0, 0, 0, 255]);
        hb.render(&Frame::packed(&tall, 256, 448).unwrap(), true);
        assert_eq!(hb.image_cells(), (256, 112));
    }
}
