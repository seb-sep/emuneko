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
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use flate2::{Compression, write::ZlibEncoder};

use crate::render::{Renderer, Source, Stats};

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
// Terminal geometry + capability probe
// --------------------------------------------------------------------------

/// (cols, rows, xpixel, ypixel) from TIOCGWINSZ on stdout.
pub fn winsize() -> Option<(u16, u16, u16, u16)> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    ok.then_some((ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel))
}

/// Cell size in pixels from TIOCGWINSZ, if the terminal reports pixels.
fn winsize_cell_px() -> Option<(f64, f64)> {
    let (c, r, xp, yp) = winsize()?;
    (c > 0 && r > 0 && xp > 0 && yp > 0).then(|| (xp as f64 / c as f64, yp as f64 / r as f64))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Probe {
    /// Terminal answered the graphics query (direct transmission works).
    pub graphics: bool,
    /// Terminal could read our shm test object.
    pub shm: bool,
    /// Cell size from `CSI 16 t`, if asked and answered.
    pub cell_px: Option<(u16, u16)>,
    /// Got the DA1 sentinel (so the absence of other answers is meaningful).
    pub da1: bool,
}

const QID_DIRECT: u32 = 0x4e45_5101;
const QID_SHM: u32 = 0x4e45_5102;

/// Ask the terminal whether it speaks the kitty graphics protocol (and
/// whether it can read our shared memory), followed by a DA1 sentinel. Reads
/// the replies straight from the tty, byte by byte, stopping right after the
/// DA1 answer so nothing that comes later (e.g. the reply to crossterm's
/// keyboard query, or a key press) is swallowed. Must be called in raw mode,
/// before crossterm starts reading input.
pub fn probe(test_shm: bool, timeout: Duration) -> io::Result<Probe> {
    let mut q = format!("\x1b_Gi={QID_DIRECT},s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    let mut shm_obj = None;
    if test_shm {
        let name = CString::new(format!("/nesk{:x}.q", std::process::id())).unwrap();
        if shm_write(&name, &[0, 0, 0]).is_ok() {
            q += &format!(
                "\x1b_Gi={QID_SHM},s=1,v=1,a=q,t=s,f=24;{}\x1b\\",
                B64.encode(name.as_bytes())
            );
            shm_obj = Some(name);
        }
    }
    let ask_cell = winsize_cell_px().is_none();
    if ask_cell {
        q += "\x1b[16t";
    }
    q += "\x1b[c";
    let mut out = io::stdout();
    out.write_all(q.as_bytes())?;
    out.flush()?;

    let tty = TtyIn::open()?;
    let mut buf = Vec::with_capacity(256);
    let deadline = Instant::now() + timeout;
    let mut res = Probe::default();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match tty.read_byte(left)? {
            Some(b) => buf.push(b),
            None => break,
        }
        if buf.last() == Some(&b'c') && parse_replies(&buf, &mut res) {
            break;
        }
    }
    parse_replies(&buf, &mut res);
    if let Some(name) = shm_obj {
        // The terminal unlinks it after reading; if it didn't, we do.
        unsafe { libc::shm_unlink(name.as_ptr()) };
    }
    Ok(res)
}

/// Parse graphics / CSI 16 t / DA1 replies in `buf`. Returns true once the
/// DA1 reply (`CSI ? ... c`) has been seen.
fn parse_replies(buf: &[u8], res: &mut Probe) -> bool {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] != 0x1b {
            i += 1;
            continue;
        }
        match buf[i + 1] {
            b'_' => {
                // APC: ESC _ G <keys> ; <msg> ESC \
                let body = &buf[i + 2..];
                let Some(end) = body.windows(2).position(|w| w == b"\x1b\\") else {
                    return false;
                };
                let s = String::from_utf8_lossy(&body[..end]);
                if let Some(rest) = s.strip_prefix('G') {
                    let (keys, msg) = rest.split_once(';').unwrap_or((rest, ""));
                    let id = keys
                        .split(',')
                        .find_map(|kv| kv.strip_prefix("i="))
                        .and_then(|v| v.parse::<u32>().ok());
                    let ok = msg == "OK";
                    match id {
                        Some(QID_DIRECT) => res.graphics = true,
                        Some(QID_SHM) => res.shm = ok,
                        _ => {}
                    }
                }
                i += 2 + end + 2;
            }
            b'[' => {
                let body = &buf[i + 2..];
                let Some(end) = body.iter().position(|b| (0x40..=0x7e).contains(b)) else {
                    return false;
                };
                let params = String::from_utf8_lossy(&body[..end]);
                match body[end] {
                    b'c' if params.starts_with('?') => {
                        res.da1 = true;
                        return true;
                    }
                    b't' => {
                        // CSI 6 ; height ; width t
                        let p: Vec<&str> = params.split(';').collect();
                        if p.len() == 3
                            && p[0] == "6"
                            && let (Ok(h), Ok(w)) = (p[1].parse::<u16>(), p[2].parse::<u16>())
                            && w > 0
                            && h > 0
                        {
                            res.cell_px = Some((w, h));
                        }
                    }
                    _ => {}
                }
                i += 2 + end + 1;
            }
            _ => i += 1,
        }
    }
    false
}

/// The tty input side, as crossterm picks it (stdin if it's a tty, else /dev/tty).
struct TtyIn {
    fd: libc::c_int,
    owned: bool,
}

impl TtyIn {
    fn open() -> io::Result<Self> {
        if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
            return Ok(Self {
                fd: libc::STDIN_FILENO,
                owned: false,
            });
        }
        let fd = unsafe { libc::open(c"/dev/tty".as_ptr(), libc::O_RDONLY) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, owned: true })
    }

    fn read_byte(&self, timeout: Duration) -> io::Result<Option<u8>> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let n = unsafe { libc::poll(&mut pfd, 1, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted {
                Ok(Some(0))
            } else {
                Err(e)
            };
        }
        if n == 0 {
            return Ok(None);
        }
        let mut b = 0u8;
        let r = unsafe { libc::read(self.fd, (&mut b as *mut u8).cast(), 1) };
        if r == 1 { Ok(Some(b)) } else { Ok(None) }
    }
}

impl Drop for TtyIn {
    fn drop(&mut self) {
        if self.owned {
            unsafe { libc::close(self.fd) };
        }
    }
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
    /// Fixed pre-upscale factor; `None` = automatic.
    upscale: Option<u32>,
    /// Cell pixel size fallback when TIOCGWINSZ has no pixel info.
    cell_px_fallback: (f64, f64),
    /// If false (offline benchmarks), don't touch shm or global cleanup state.
    live: bool,
    id: u32,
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
            upscale,
            cell_px_fallback,
            live: true,
            // Fairly unique per process so we don't clobber other programs' images.
            id: 0x4e45_0000 | (std::process::id() & 0xffff),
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
            && let Some(px) = winsize_cell_px()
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

    fn crop(&mut self, src: &Source<'_>) {
        let (_, _, w, h, _) = self.area;
        self.cur.clear();
        self.cur.reserve(w * h * 3);
        for y in 0..h {
            let row = (src.y0 + y) * src.stride_px + src.x0;
            for px in src.rgba[row * 4..(row + w) * 4].chunks_exact(4) {
                self.cur.extend_from_slice(&px[..3]);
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
        // RGB, scaled to c x r cells, don't move the cursor.
        let keys = format!("a=T,i={id},p=1,q=2,f=24,s={pw},v={ph},c={cols},r={rows},C=1");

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
    fn layout(&mut self, cols: usize, rows: usize, src_w: usize, src_h: usize) {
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

    fn invalidate(&mut self) {
        self.prev = None;
    }

    fn render(&mut self, src: &Source<'_>, full: bool) -> Stats {
        self.out.clear();
        self.crop(src);
        if !full && self.prev.as_deref() == Some(&self.cur[..]) {
            self.skipped += 1;
            self.last_sent = false;
            return Stats {
                bytes: 0,
                cells_changed: 0,
                cells_total: self.place.cols * self.place.rows,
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
        Stats {
            bytes: self.out.len(),
            cells_changed: self.place.cols * self.place.rows,
            cells_total: self.place.cols * self.place.rows,
        }
    }

    fn out(&self) -> &[u8] {
        &self.out
    }

    fn image_cells(&self) -> (usize, usize) {
        (self.place.cols, self.place.rows)
    }

    fn detail(&self, _last: &Stats) -> String {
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
    fn parse_probe_replies() {
        let mut p = Probe::default();
        let buf = format!(
            "\x1b_Gi={QID_DIRECT};OK\x1b\\\x1b_Gi={QID_SHM};EBADF:nope\x1b\\\x1b[6;16;8t\x1b[?62;22c"
        );
        assert!(parse_replies(buf.as_bytes(), &mut p));
        assert!(p.graphics && !p.shm && p.da1);
        assert_eq!(p.cell_px, Some((8, 16)));

        let mut p = Probe::default();
        assert!(parse_replies(b"\x1b[?62;22c", &mut p));
        assert!(!p.graphics);
        // Incomplete: no DA1 yet.
        let mut p = Probe::default();
        assert!(!parse_replies(b"\x1b_Gi=1;OK\x1b\\\x1b[?6", &mut p));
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

    fn frame(v: u8) -> Vec<u8> {
        vec![v; 256 * 240 * 4]
    }

    #[test]
    fn direct_chunks_and_skip() {
        let mut k = KittyGfx::offline(false, Some(1), (8, 16));
        k.layout(100, 40, 256, 224);
        let fb = frame(7);
        let src = Source {
            rgba: &fb,
            stride_px: 256,
            x0: 0,
            y0: 8,
        };
        let s = k.render(&src, false);
        assert!(s.bytes > 0);
        let out = String::from_utf8(k.out().to_vec()).unwrap();
        assert!(out.starts_with("\x1b[?2026h") && out.ends_with("\x1b[?2026l"));
        assert!(out.contains("a=T,") && out.contains("q=2") && out.contains("o=z"));
        // Same frame again: nothing sent.
        assert_eq!(k.render(&src, false).bytes, 0);
        assert!(k.out().is_empty());
        // Forced: sent again.
        assert!(k.render(&src, true).bytes > 0);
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
