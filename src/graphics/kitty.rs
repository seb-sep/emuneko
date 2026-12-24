//! Kitty graphics protocol renderer.
//!
//! Each frame is sent as a 24-bit RGB image (`f=24`) and placed over a block of
//! cells (`c=`/`r=`) so kitty scales it on the GPU. The same image id +
//! placement id is re-transmitted every frame with `a=T`, which atomically
//! replaces the previous image and its placement; the whole thing is wrapped in
//! synchronized output (`CSI ? 2026 h/l`) so there is no flicker.
//!
//! Transmission:
//! - **shm** (`t=s`): the pixels go into a fresh POSIX shared memory object and
//!   only its name travels over the tty (~130 B/frame). kitty unlinks the object
//!   after reading it.
//! - **direct** (`t=d`): zlib-compressed (`o=z`), base64-encoded, chunked
//!   (`m=1`, <= 4096 bytes per chunk). Works over SSH.
//!
//! kitty samples images with linear filtering and the protocol has no way to
//! ask for nearest-neighbour, so frames are pre-upscaled by a small integer
//! factor before sending: the GPU then only bridges the remaining < 2x, which
//! keeps pixel edges sharp to within one screen pixel. The cost is k² more
//! pixel data per frame (cheap through shm, expensive for direct).
//!
//! All commands use `q=2` so kitty never sends responses that would end up in
//! the input stream (and be parsed as key presses).
//!
//! Stale shm policy: a terminal that claims shm support but doesn't read an
//! object (or a forced `--kitty-transmit shm` on a terminal without it) would
//! leak them. The names of the last [`SHM_KEEP`] objects are remembered; when
//! an older one falls out of that window we `shm_unlink` it ourselves (ENOENT
//! means the terminal already consumed it; success is counted as "stale").
//! Everything still pending is unlinked on exit, including from the panic hook.

use std::{
    collections::VecDeque,
    ffi::CString,
    io::{self, Write},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use flate2::{Compression, write::ZlibEncoder};

use super::{Rendered, Renderer, Stats, Viewport};
use crate::term::{self, Replies};
use emuneko_core::cores::{BYTES_PER_PIXEL, Frame};

/// Max base64 payload bytes per escape code (protocol limit).
pub const CHUNK: usize = 4096;
/// How many not-yet-confirmed shm objects to keep before unlinking them ourselves.
pub const SHM_KEEP: usize = 64;
/// Default cap for the automatic pre-upscale factor, per transmission mode.
const AUTO_UPSCALE_CAP_SHM: u32 = 4;
const AUTO_UPSCALE_CAP_DIRECT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transmit {
    Shm,
    Direct,
}

impl Transmit {
    fn label(self) -> &'static str {
        match self {
            Transmit::Shm => "shm",
            Transmit::Direct => "direct",
        }
    }
}

// --------------------------------------------------------------------------
// Global state for cleanup (also reachable from the panic hook)
// --------------------------------------------------------------------------

/// Image id currently on screen (0 = none).
static ACTIVE_ID: AtomicU32 = AtomicU32::new(0);
/// shm objects written but not known to be consumed, oldest first.
static PENDING_SHM: Mutex<VecDeque<CString>> = Mutex::new(VecDeque::new());

/// Returns the escape that deletes our image (if any) and unlinks all pending
/// shm objects. Safe to call more than once.
pub fn shutdown() -> Vec<u8> {
    if let Ok(mut q) = PENDING_SHM.lock() {
        for name in q.drain(..) {
            unsafe { libc::shm_unlink(name.as_ptr()) };
        }
    }
    match ACTIVE_ID.swap(0, Ordering::SeqCst) {
        0 => Vec::new(),
        id => delete_cmd(id).into_bytes(),
    }
}

fn delete_cmd(id: u32) -> String {
    // d=I: delete all placements of this id *and* free the image data.
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

// --------------------------------------------------------------------------
// Shared memory
// --------------------------------------------------------------------------

fn shm_name(seq: u32) -> CString {
    // macOS limits shm names to 31 chars (PSHMNAMLEN); this is <= 23.
    CString::new(format!("/nesk{:x}.{:x}", std::process::id(), seq)).unwrap()
}

/// Create a new shm object `name` holding exactly `data`.
fn shm_write(name: &CString, data: &[u8]) -> io::Result<()> {
    unsafe {
        let fd = libc::shm_open(
            name.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600 as libc::c_uint,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fail = |fd| {
            let e = io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(name.as_ptr());
            Err(e)
        };
        // macOS only allows one ftruncate on a shm object, right after creation.
        if libc::ftruncate(fd, data.len() as libc::off_t) != 0 {
            return fail(fd);
        }
        let p = libc::mmap(
            std::ptr::null_mut(),
            data.len(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        if p == libc::MAP_FAILED {
            return fail(fd);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
        libc::munmap(p, data.len());
        libc::close(fd);
    }
    Ok(())
}

/// Remember `name` as pending; unlink whatever falls out of the window.
/// Returns how many of those were still present (i.e. never consumed).
fn shm_track(name: CString) -> usize {
    let mut stale = 0;
    if let Ok(mut q) = PENDING_SHM.lock() {
        q.push_back(name);
        while q.len() > SHM_KEEP {
            let old = q.pop_front().unwrap();
            if unsafe { libc::shm_unlink(old.as_ptr()) } == 0 {
                stale += 1;
            }
        }
    }
    stale
}

// --------------------------------------------------------------------------
// Capability probe (graphics part; sent by `term::Terminal::probe`)
// --------------------------------------------------------------------------

const QID_DIRECT: u32 = 0x4e45_5101;
const QID_SHM: u32 = 0x4e45_5102;

/// What the startup probe found out about kitty graphics.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Probe {
    /// Terminal answered the graphics query (direct transmission works).
    pub graphics: bool,
    /// Terminal could read our shm test object.
    pub shm: bool,
    /// Cell size from `CSI 16 t`, if asked and answered.
    pub cell_px: Option<(u16, u16)>,
}

/// The graphics queries to include in the startup probe: a 1x1 direct
/// image, optionally a 1x1 shm image, and `CSI 16 t` if TIOCGWINSZ doesn't
/// report pixels. Call [`GfxQuery::finish`] with the replies.
pub struct GfxQuery {
    pub text: String,
    shm_obj: Option<CString>,
}

impl GfxQuery {
    pub fn new(test_shm: bool) -> Self {
        let mut text = format!("\x1b_Gi={QID_DIRECT},s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
        let mut shm_obj = None;
        if test_shm {
            let name = CString::new(format!("/nesk{:x}.q", std::process::id())).unwrap();
            if shm_write(&name, &[0, 0, 0]).is_ok() {
                text += &format!(
                    "\x1b_Gi={QID_SHM},s=1,v=1,a=q,t=s,f=24;{}\x1b\\",
                    B64.encode(name.as_bytes())
                );
                shm_obj = Some(name);
            }
        }
        if term::cell_px().is_none() {
            text += "\x1b[16t";
        }
        Self { text, shm_obj }
    }

    pub fn finish(self, r: &Replies) -> Probe {
        if let Some(name) = &self.shm_obj {
            // The terminal unlinks it after reading; if it didn't, we do.
            unsafe { libc::shm_unlink(name.as_ptr()) };
        }
        interpret(r)
    }
}

fn interpret(r: &Replies) -> Probe {
    let mut p = Probe {
        cell_px: r.cell_px,
        ..Probe::default()
    };
    for (id, msg) in &r.graphics {
        match *id {
            QID_DIRECT => p.graphics = true,
            QID_SHM => p.shm = msg == "OK",
            _ => {}
        }
    }
    p
}

// --------------------------------------------------------------------------
// Renderer
// --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Placement {
    col: usize,
    row: usize,
    cols: usize,
    rows: usize,
    /// Pre-upscale factor applied before sending.
    k: usize,
}

pub struct KittyGfx {
    transmit: Transmit,
    integer_scale: bool,
    square_pixels: bool,
    /// Fixed pre-upscale factor; `None` = automatic.
    upscale: Option<u32>,
    /// Cell pixel size fallback when TIOCGWINSZ has no pixel info.
    cell_px_fallback: (f64, f64),
    /// If false (offline benchmarks), don't touch shm or global cleanup state.
    live: bool,
    id: u32,
    /// Terminal area in cells, from `set_area`.
    term: (usize, usize),
    /// (cols, rows, src_w, src_h, cell px bits) the placement was computed for.
    area: (usize, usize, usize, usize, (u64, u64)),
    place: Placement,
    /// Cropped RGB of the last frame sent; `None` forces a send.
    prev: Option<Vec<u8>>,
    need_delete: bool,
    cur: Vec<u8>,
    big: Vec<u8>,
    z: Vec<u8>,
    b64: String,
    out: Vec<u8>,
    seq: u32,
    /// Pixel payload of the last frame sent (shm bytes or compressed bytes).
    pub last_payload: usize,
    last_sent: bool,
    sent: u64,
    skipped: u64,
    stale_shm: usize,
}

impl KittyGfx {
    pub fn new(
        transmit: Transmit,
        integer_scale: bool,
        upscale: Option<u32>,
        cell_px: Option<(u16, u16)>,
    ) -> Self {
        let cell_px_fallback = cell_px
            .map(|(w, h)| (w as f64, h as f64))
            .unwrap_or((8.0, 16.0));
        Self {
            transmit,
            integer_scale,
            square_pixels: false,
            upscale,
            cell_px_fallback,
            live: true,
            // Fairly unique per process so we don't clobber other programs' images.
            id: 0x4e45_0000 | (std::process::id() & 0xffff),
            term: (0, 0),
            area: (0, 0, 0, 0, (0, 0)),
            place: Placement::default(),
            prev: None,
            need_delete: false,
            cur: Vec::new(),
            big: Vec::new(),
            z: Vec::new(),
            b64: String::new(),
            out: Vec::with_capacity(1 << 16),
            seq: 0,
            last_payload: 0,
            last_sent: false,
            sent: 0,
            skipped: 0,
            stale_shm: 0,
        }
    }

    /// A renderer that only encodes (direct mode, fixed cell size) and never
    /// touches shm or the global cleanup state. For headless benchmarks.
    pub fn offline(integer_scale: bool, upscale: Option<u32>, cell_px: (u16, u16)) -> Self {
        let mut k = Self::new(Transmit::Direct, integer_scale, upscale, Some(cell_px));
        k.live = false;
        k
    }

    pub fn last_sent(&self) -> bool {
        self.last_sent
    }

    pub fn pixel_size(&self) -> (usize, usize) {
        let (_, _, w, h, _) = self.area;
        (w * self.place.k, h * self.place.k)
    }

    fn cell_px(&self) -> (f64, f64) {
        if self.live
            && let Some(px) = term::cell_px()
        {
            return px;
        }
        self.cell_px_fallback
    }

    fn compute_place(
        &self,
        cols: usize,
        rows: usize,
        src_w: usize,
        src_h: usize,
        (cw, ch): (f64, f64),
    ) -> Placement {
        let (cols, rows) = (cols.max(1), rows.max(1));
        let avail_w = cols as f64 * cw;
        let avail_h = rows as f64 * ch;
        let mut scale = (avail_w / src_w as f64).min(avail_h / src_h as f64);
        if self.integer_scale && scale >= 1.0 {
            scale = scale.floor();
        }
        let disp_w = src_w as f64 * scale / cw;
        let disp_h = src_h as f64 * scale / ch;
        // Round to whole cells. kitty letterboxes inside the c x r box, so the
        // aspect ratio is preserved either way; with --integer-scale round down
        // so the picture never exceeds the integer factor.
        let fit = |v: f64| {
            if self.integer_scale {
                (v + 1e-6).floor()
            } else {
                v.round()
            }
        };
        let c = (fit(disp_w) as usize).clamp(1, cols);
        let r = (fit(disp_h) as usize).clamp(1, rows);
        let cap = match self.transmit {
            Transmit::Shm => AUTO_UPSCALE_CAP_SHM,
            Transmit::Direct => AUTO_UPSCALE_CAP_DIRECT,
        };
        let k = self
            .upscale
            .unwrap_or_else(|| ((scale - 0.05).ceil().max(1.0) as u32).min(cap))
            .clamp(1, 16) as usize;
        Placement {
            col: (cols - c) / 2,
            row: (rows - r) / 2,
            cols: c,
            rows: r,
            k,
        }
    }

    /// Recompute the placement if the terminal area, cell size or source
    /// size changed.
    fn fit(&mut self, src_w: usize, src_h: usize) {
        let (cols, rows) = self.term;
        let (cw, ch) = self.cell_px();
        let key = (cols, rows, src_w, src_h, (cw.to_bits(), ch.to_bits()));
        if key == self.area {
            return;
        }
        let first = self.area.0 == 0;
        self.area = key;
        let p = self.compute_place(cols, rows, src_w, src_h, (cw, ch));
        if p != self.place {
            self.place = p;
            // Old placement may be elsewhere / a different size: remove it.
            self.need_delete = !first;
        }
        self.prev = None;
    }

    /// Copy the frame into `cur` as tightly packed RGB (kitty's `f=24`),
    /// each pixel repeated `sx` times across and each row `sy` times, for
    /// square pixels (see [`super::stretch`]).
    fn pack_rgb(&mut self, frame: &Frame<'_>, (sx, sy): (usize, usize)) {
        self.cur.clear();
        let row_bytes = frame.width() * sx * 3;
        self.cur.reserve(row_bytes * frame.height() * sy);
        for y in 0..frame.height() {
            let start = self.cur.len();
            for px in frame.row(y).chunks_exact(BYTES_PER_PIXEL) {
                for _ in 0..sx {
                    self.cur.extend_from_slice(&px[..3]);
                }
            }
            for _ in 1..sy {
                self.cur.extend_from_within(start..start + row_bytes);
            }
        }
    }

    fn transmit_frame(&mut self) {
        let (_, _, w, h, _) = self.area;
        let k = self.place.k;
        let data: &[u8] = if k == 1 {
            &self.cur
        } else {
            upscale(&self.cur, w, h, k, &mut self.big);
            &self.big
        };
        let (pw, ph) = (w * k, h * k);
        let Placement { cols, rows, .. } = self.place;
        let id = self.id;
        // Common keys: transmit+display, fixed image & placement id, quiet,
        // RGB, scaled to c x r cells, don't move the cursor, below non-default
        // cell backgrounds (z < INT32_MIN/2) so terminal overlays paint on top.
        const Z_BELOW_BG: i32 = i32::MIN / 2 - 1;
        let keys = format!(
            "a=T,i={id},p=1,q=2,f=24,s={pw},v={ph},c={cols},r={rows},C=1,z={Z_BELOW_BG}"
        );

        if self.transmit == Transmit::Shm && self.live {
            self.seq = self.seq.wrapping_add(1);
            let name = shm_name(self.seq);
            if shm_write(&name, data).is_ok() {
                let _ = write!(
                    self.out,
                    "\x1b_G{keys},t=s,S={};{}\x1b\\",
                    data.len(),
                    B64.encode(name.as_bytes())
                );
                self.last_payload = data.len();
                self.stale_shm += shm_track(name);
                return;
            }
            // Fall through to direct for this frame if shm failed (e.g. ENOSPC).
        }

        self.z.clear();
        let mut enc = ZlibEncoder::new(std::mem::take(&mut self.z), Compression::fast());
        enc.write_all(data).expect("in-memory zlib");
        self.z = enc.finish().expect("in-memory zlib");
        self.b64.clear();
        B64.encode_string(&self.z, &mut self.b64);
        self.last_payload = self.z.len();
        let b = self.b64.as_bytes();
        let n = b.len().div_ceil(CHUNK).max(1);
        for (i, chunk) in b.chunks(CHUNK).enumerate() {
            let more = u8::from(i + 1 < n);
            if i == 0 {
                let _ = write!(self.out, "\x1b_G{keys},t=d,o=z,m={more};");
            } else {
                // Continuation chunks may only carry m (and q).
                let _ = write!(self.out, "\x1b_Gm={more},q=2;");
            }
            self.out.extend_from_slice(chunk);
            self.out.extend_from_slice(b"\x1b\\");
        }
    }
}

/// Nearest-neighbour integer upscale of a tightly packed RGB image.
fn upscale(src: &[u8], w: usize, h: usize, k: usize, dst: &mut Vec<u8>) {
    let ow = w * k;
    let row_bytes = ow * 3;
    dst.resize(row_bytes * h * k, 0);
    for y in 0..h {
        let s = &src[y * w * 3..(y + 1) * w * 3];
        let base = y * k * row_bytes;
        let d = &mut dst[base..base + row_bytes];
        for (x, px) in s.chunks_exact(3).enumerate() {
            for j in 0..k {
                let o = (x * k + j) * 3;
                d[o..o + 3].copy_from_slice(px);
            }
        }
        for r in 1..k {
            dst.copy_within(base..base + row_bytes, base + r * row_bytes);
        }
    }
}

impl Renderer for KittyGfx {
    fn set_area(&mut self, cols: usize, rows: usize) {
        self.term = (cols, rows);
    }

    fn set_square_pixels(&mut self, square: bool) {
        self.square_pixels = square;
    }

    fn invalidate(&mut self) {
        self.prev = None;
    }

    fn render(&mut self, frame: &Frame<'_>, full: bool) -> Rendered<'_> {
        self.out.clear();
        let (sx, sy) = if self.square_pixels {
            (1, 1)
        } else {
            super::stretch(frame.width(), frame.height())
        };
        self.fit(frame.width() * sx, frame.height() * sy);
        self.pack_rgb(frame, (sx, sy));
        if !full && self.prev.as_deref() == Some(&self.cur[..]) {
            self.skipped += 1;
            self.last_sent = false;
            return Rendered {
                bytes: &self.out,
                stats: Stats {
                    bytes: 0,
                    cells_changed: 0,
                    cells_total: self.place.cols * self.place.rows,
                },
            };
        }
        self.out.extend_from_slice(b"\x1b[?2026h");
        if self.need_delete {
            self.out.extend_from_slice(delete_cmd(self.id).as_bytes());
            self.need_delete = false;
        }
        let _ = write!(
            self.out,
            "\x1b[{};{}H",
            self.place.row + 1,
            self.place.col + 1
        );
        self.transmit_frame();
        self.out.extend_from_slice(b"\x1b[?2026l");
        if self.live {
            ACTIVE_ID.store(self.id, Ordering::SeqCst);
        }
        // Keep the frame for the unchanged check (swap avoids a copy).
        let mut prev = self.prev.take().unwrap_or_default();
        std::mem::swap(&mut prev, &mut self.cur);
        self.prev = Some(prev);
        self.sent += 1;
        self.last_sent = true;
        let cells = self.place.cols * self.place.rows;
        Rendered {
            bytes: &self.out,
            stats: Stats {
                bytes: self.out.len(),
                cells_changed: cells,
                cells_total: cells,
            },
        }
    }

    fn image_cells(&self) -> (usize, usize) {
        (self.place.cols, self.place.rows)
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            col: self.place.col,
            row: self.place.row,
            cols: self.place.cols,
            rows: self.place.rows,
        }
    }

    fn detail(&self) -> String {
        let (pw, ph) = self.pixel_size();
        let payload = match self.transmit {
            Transmit::Shm => format!("{} KB shm", self.last_payload / 1024),
            Transmit::Direct => format!("{} KB zlib", self.last_payload / 1024),
        };
        // Stale = shm objects the terminal never read (see module docs).
        let stale = if self.stale_shm > 0 {
            format!(", {} stale", self.stale_shm)
        } else {
            String::new()
        };
        format!(
            "kitty/{} {}x {pw}x{ph} {payload}{stale} | {} sent {} same",
            self.transmit.label(),
            self.place.k,
            self.sent,
            self.skipped
        )
    }
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpret_probe_replies() {
        let r = Replies {
            graphics: vec![(QID_DIRECT, "OK".into()), (QID_SHM, "EBADF:nope".into())],
            cell_px: Some((8, 16)),
            kbd_flags: Some(0),
            mouse_pixel: false,
            da1: true,
        };
        let p = interpret(&r);
        assert!(p.graphics && !p.shm);
        assert_eq!(p.cell_px, Some((8, 16)));
        assert_eq!(interpret(&Replies::default()), Probe::default());
    }

    #[test]
    fn upscale_nearest() {
        let src = [1, 2, 3, 4, 5, 6]; // 2x1
        let mut d = Vec::new();
        upscale(&src, 2, 1, 2, &mut d);
        assert_eq!(
            d,
            [
                1, 2, 3, 1, 2, 3, 4, 5, 6, 4, 5, 6, 1, 2, 3, 1, 2, 3, 4, 5, 6, 4, 5, 6
            ]
        );
    }

    #[test]
    fn direct_chunks_and_skip() {
        let mut k = KittyGfx::offline(false, Some(1), (8, 16));
        k.set_area(100, 40);
        let fb = vec![7u8; 256 * 240 * 4];
        let full = Frame::packed(&fb, 256, 240).unwrap();
        let src = full
            .crop(emuneko_core::cores::Rect {
                x: 0,
                y: 8,
                w: 256,
                h: 224,
            })
            .unwrap();
        let r = k.render(&src, false);
        assert_eq!(r.stats.bytes, r.bytes.len());
        let out = String::from_utf8(r.bytes.to_vec()).unwrap();
        assert!(out.starts_with("\x1b[?2026h") && out.ends_with("\x1b[?2026l"));
        assert!(out.contains("a=T,") && out.contains("q=2") && out.contains("o=z"));
        assert!(out.contains("s=256,v=224,"));
        // Same frame again: nothing sent.
        assert!(k.render(&src, false).bytes.is_empty());
        // Forced: sent again.
        assert!(!k.render(&src, true).bytes.is_empty());
    }

    #[test]
    fn hires_frames_get_square_pixels() {
        let mut k = KittyGfx::offline(false, Some(1), (10, 20));
        k.set_area(200, 50);
        // 512x224, columns alternating red and blue.
        let px: Vec<u8> = (0..512 * 224)
            .flat_map(|i| {
                if i % 2 == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
            .collect();
        let f = Frame::packed(&px, 512, 224).unwrap();
        k.render(&f, true);
        assert_eq!(k.pixel_size(), (512, 448), "rows doubled");
        let lo = Frame::packed(&px[..256 * 224 * 4], 256, 224).unwrap();
        k.render(&lo, true);
        assert_eq!(k.pixel_size(), (256, 224));
        let tall = Frame::packed(&px[..256 * 448 * 4], 256, 448).unwrap();
        k.render(&tall, true);
        assert_eq!(k.pixel_size(), (512, 448), "columns doubled");
        let prev = k.prev.as_ref().unwrap();
        assert_eq!(&prev[..12], &[255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255]);
    }

    #[test]
    fn placement_fits_and_centers() {
        let k = KittyGfx::offline(false, None, (10, 20));
        // 200 cols x 50 rows of 10x20 px = 2000x1000 px; 256x224 -> scale 4.46.
        let p = k.compute_place(200, 50, 256, 224, (10.0, 20.0));
        assert_eq!(p.rows, 50);
        assert_eq!(p.cols, (256.0 * 1000.0 / 224.0 / 10.0_f64).round() as usize);
        assert_eq!(p.col, (200 - p.cols) / 2);
        let ki = KittyGfx::offline(true, None, (10, 20));
        let p = ki.compute_place(200, 50, 256, 224, (10.0, 20.0));
        // integer scale 4: 1024x896 px -> 102 x 44 cells (rounded down)
        assert_eq!((p.cols, p.rows), (102, 44));
    }
}
