//! Half-block renderer: each terminal cell shows two vertically stacked pixels
//! using `▀` (upper half block). The foreground color paints the top pixel and
//! the background color paints the bottom pixel.
//!
//! Output is diffed against the previous frame so only changed cells are
//! re-emitted, and redundant SGR color sequences are skipped.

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

/// Source image description: an RGBA buffer plus the sub-rectangle to show.
pub struct Source<'a> {
    pub rgba: &'a [u8],
    pub stride_px: usize,
    pub x0: usize,
    pub y0: usize,
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub bytes: usize,
    pub cells_changed: usize,
    pub cells_total: usize,
}

pub struct HalfBlock {
    /// Terminal area available for the image, in cells.
    cols: usize,
    rows: usize,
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
    pub out: Vec<u8>,
    src_dims: (usize, usize),
    /// Integer-only scaling (sharper, but may leave more unused space).
    integer_scale: bool,
}

impl HalfBlock {
    pub fn new(integer_scale: bool) -> Self {
        Self {
            cols: 0,
            rows: 0,
            out_w: 0,
            out_h: 0,
            off_col: 0,
            off_row: 0,
            x_ranges: Vec::new(),
            y_ranges: Vec::new(),
            scaled: Vec::new(),
            prev: Vec::new(),
            out: Vec::with_capacity(1 << 20),
            src_dims: (0, 0),
            integer_scale,
        }
    }

    /// Image size in cells (cols, rows) after the last layout.
    pub fn image_cells(&self) -> (usize, usize) {
        (self.out_w, self.out_h / 2)
    }

    /// Recompute the scaling layout for a terminal area of `cols` x `rows` cells.
    pub fn layout(&mut self, cols: usize, rows: usize, src_w: usize, src_h: usize) {
        if (cols, rows) == (self.cols, self.rows) && (src_w, src_h) == self.src_dims {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.src_dims = (src_w, src_h);

        // A cell is roughly twice as tall as it is wide, so 1 cell = 1x2 square
        // pixels. Fit the source into cols x (rows * 2) pixels, preserving aspect.
        let max_w = cols.max(1) as f64;
        let max_h = (rows.max(1) * 2) as f64;
        let mut scale = (max_w / src_w as f64).min(max_h / src_h as f64);
        if self.integer_scale && scale >= 1.0 {
            scale = scale.floor();
        }
        let out_w = ((src_w as f64 * scale).floor() as usize).clamp(1, cols.max(1));
        let mut out_h = ((src_h as f64 * scale).floor() as usize).clamp(2, rows.max(1) * 2);
        out_h &= !1; // whole cells only

        self.out_w = out_w;
        self.out_h = out_h;
        self.off_col = (cols - out_w) / 2;
        self.off_row = (rows - out_h / 2) / 2;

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

    /// Force the next frame to redraw every cell (e.g. after resize/clear).
    pub fn invalidate(&mut self) {
        self.prev = vec![None; (self.out_w) * (self.out_h / 2)];
    }

    fn scale(&mut self, src: &Source<'_>) {
        for (oy, &(ya, yb)) in self.y_ranges.iter().enumerate() {
            for (ox, &(xa, xb)) in self.x_ranges.iter().enumerate() {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for sy in ya..yb {
                    let row = (src.y0 + sy) * src.stride_px;
                    for sx in xa..xb {
                        let i = (row + src.x0 + sx) * 4;
                        r += src.rgba[i] as u32;
                        g += src.rgba[i + 1] as u32;
                        b += src.rgba[i + 2] as u32;
                    }
                }
                let n = ((yb - ya) * (xb - xa)) as u32;
                self.scaled[oy * self.out_w + ox] = [(r / n) as u8, (g / n) as u8, (b / n) as u8];
            }
        }
    }

    /// Render a frame into `self.out` as an ANSI byte stream. If `full` is set,
    /// every cell is emitted regardless of the previous frame.
    pub fn render(&mut self, src: &Source<'_>, full: bool) -> Stats {
        self.scale(src);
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

/// What `run()` needs from a renderer, so it can drive either the half-block
/// or the kitty graphics backend.
pub trait Renderer {
    /// Fit a `src_w` x `src_h` image into `cols` x `rows` cells. Cheap to call
    /// every frame; only recomputes when something changed.
    fn layout(&mut self, cols: usize, rows: usize, src_w: usize, src_h: usize);
    /// Force the next frame to be fully re-sent (e.g. after a screen clear).
    fn invalidate(&mut self);
    /// Encode a frame into [`Renderer::out`]. `full` disables diffing/skipping.
    fn render(&mut self, src: &Source<'_>, full: bool) -> Stats;
    /// Bytes to write to the terminal for the last rendered frame.
    fn out(&self) -> &[u8];
    /// Image size in cells after the last layout.
    fn image_cells(&self) -> (usize, usize);
    /// Renderer-specific part of the status line.
    fn detail(&self, last: &Stats) -> String;
}

impl Renderer for HalfBlock {
    fn layout(&mut self, cols: usize, rows: usize, src_w: usize, src_h: usize) {
        HalfBlock::layout(self, cols, rows, src_w, src_h)
    }
    fn invalidate(&mut self) {
        HalfBlock::invalidate(self)
    }
    fn render(&mut self, src: &Source<'_>, full: bool) -> Stats {
        HalfBlock::render(self, src, full)
    }
    fn out(&self) -> &[u8] {
        &self.out
    }
    fn image_cells(&self) -> (usize, usize) {
        HalfBlock::image_cells(self)
    }
    fn detail(&self, last: &Stats) -> String {
        format!(
            "halfblock {}/{} cells",
            last.cells_changed, last.cells_total
        )
    }
}
