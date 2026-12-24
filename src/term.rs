//! The terminal session, handled directly (no crossterm): raw mode, screen
//! setup/teardown escapes, window size, the tty reader, and the one-shot
//! startup capability probe.
//!
//! emuneko is the only reader of the tty. The probe reads its own replies
//! byte by byte up to the DA1 sentinel, and after that every byte goes to the
//! keyboard decoder (see [`crate::input::keys`]).

use std::{
    io::{self, Write},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

// --------------------------------------------------------------------------
// Quit signals
// --------------------------------------------------------------------------

static QUIT_SIGNAL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_quit_signal(_: libc::c_int) {
    QUIT_SIGNAL.store(true, Ordering::Relaxed);
}

/// While alive, SIGHUP (the terminal was closed) and SIGTERM set
/// [`quit_signal`] instead of killing the process, so a game quits normally.
pub struct QuitSignals {
    old: [(libc::c_int, libc::sighandler_t); 2],
}

impl QuitSignals {
    pub fn install() -> QuitSignals {
        QUIT_SIGNAL.store(false, Ordering::Relaxed);
        let handler = on_quit_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let old = [libc::SIGHUP, libc::SIGTERM].map(|s| (s, unsafe { libc::signal(s, handler) }));
        QuitSignals { old }
    }
}

impl Drop for QuitSignals {
    fn drop(&mut self) {
        for (s, h) in self.old {
            unsafe { libc::signal(s, h) };
        }
    }
}

pub fn quit_signal() -> bool {
    QUIT_SIGNAL.load(Ordering::Relaxed)
}

// --------------------------------------------------------------------------
// Escape sequences
// --------------------------------------------------------------------------

pub const ALT_SCREEN_ON: &str = "\x1b[?1049h";
pub const ALT_SCREEN_OFF: &str = "\x1b[?1049l";
pub const CURSOR_HIDE: &str = "\x1b[?25l";
pub const CURSOR_SHOW: &str = "\x1b[?25h";
pub const SGR_RESET: &str = "\x1b[0m";
pub const CLEAR_SCREEN: &str = "\x1b[2J";
pub const CLEAR_LINE: &str = "\x1b[2K";
/// Focus in/out reports (`CSI I` / `CSI O`).
pub const FOCUS_ON: &str = "\x1b[?1004h";
pub const FOCUS_OFF: &str = "\x1b[?1004l";
/// SGR button-event + drag mouse tracking (`1002` + `1006`) and optional pixel
/// coordinates (`1016`).
pub const MOUSE_ON: &str = "\x1b[?1002h\x1b[?1006h";
pub const MOUSE_PIXEL_ON: &str = "\x1b[?1016h";
pub const MOUSE_OFF: &str = "\x1b[?1016l\x1b[?1006l\x1b[?1002l";
/// Pop one entry off the kitty keyboard flag stack.
pub const KBD_POP: &str = "\x1b[<u";

/// `CSI row;col H`, 0-based arguments.
pub fn move_to(col: u16, row: u16) -> String {
    format!("\x1b[{};{}H", row + 1, col + 1)
}

// --------------------------------------------------------------------------
// Geometry
// --------------------------------------------------------------------------

/// (cols, rows, xpixel, ypixel) from TIOCGWINSZ (stdout, else the tty).
pub fn winsize() -> Option<(u16, u16, u16, u16)> {
    let get = |fd| {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0;
        ok.then_some((ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel))
    };
    get(libc::STDOUT_FILENO).or_else(|| get(libc::STDIN_FILENO))
}

/// Terminal size in cells.
pub fn size() -> (u16, u16) {
    winsize().map_or((80, 24), |(c, r, _, _)| (c, r))
}

/// Cell size in pixels from TIOCGWINSZ, if the terminal reports pixels.
pub fn cell_px() -> Option<(f64, f64)> {
    let (c, r, xp, yp) = winsize()?;
    (c > 0 && r > 0 && xp > 0 && yp > 0).then(|| (xp as f64 / c as f64, yp as f64 / r as f64))
}

// --------------------------------------------------------------------------
// tty input + raw mode
// --------------------------------------------------------------------------

/// The tty input side: stdin if it's a tty, else /dev/tty.
pub struct Tty {
    fd: libc::c_int,
    owned: bool,
}

impl Tty {
    pub fn open() -> io::Result<Self> {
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

    /// Wait up to `timeout` for input; true if readable.
    fn readable(&self, timeout: Duration) -> io::Result<bool> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
        let n = unsafe { libc::poll(&mut pfd, 1, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(e)
            };
        }
        Ok(n > 0)
    }

    /// Wait up to `timeout` for input (or a signal); true if there is some.
    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        self.readable(timeout)
    }

    /// One byte, or None on timeout.
    fn read_byte(&self, timeout: Duration) -> io::Result<Option<u8>> {
        if !self.readable(timeout.max(Duration::from_millis(1)))? {
            return Ok(None);
        }
        let mut b = 0u8;
        let r = unsafe { libc::read(self.fd, (&mut b as *mut u8).cast(), 1) };
        Ok((r == 1).then_some(b))
    }

    /// Append everything that's ready right now to `buf` without blocking.
    /// Returns false if the tty hit end-of-file (terminal went away).
    pub fn read_available(&self, buf: &mut Vec<u8>) -> io::Result<bool> {
        let mut chunk = [0u8; 4096];
        // Bounded so a flood of input can't starve the frame loop.
        for _ in 0..16 {
            if !self.readable(Duration::ZERO)? {
                break;
            }
            let r = unsafe { libc::read(self.fd, chunk.as_mut_ptr().cast(), chunk.len()) };
            if r == 0 {
                return Ok(false);
            }
            if r < 0 {
                let e = io::Error::last_os_error();
                match e.kind() {
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => break,
                    _ => return Err(e),
                }
            }
            buf.extend_from_slice(&chunk[..r as usize]);
        }
        Ok(true)
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        if self.owned {
            unsafe { libc::close(self.fd) };
        }
    }
}

/// Original termios (and the fd it belongs to), restored on exit or panic.
static SAVED_TERMIOS: Mutex<Option<(libc::c_int, libc::termios)>> = Mutex::new(None);
/// What [`teardown`] has to undo.
static SCREEN_ENTERED: AtomicBool = AtomicBool::new(false);
static KBD_PUSHED: AtomicBool = AtomicBool::new(false);
static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);

fn enable_raw(fd: libc::c_int) -> io::Result<()> {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let orig = t;
    // Same as crossterm: cfmakeraw (no echo, no line buffering, no signals
    // from ^C/^Z, no output post-processing).
    unsafe { libc::cfmakeraw(&mut t) };
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if let Ok(mut s) = SAVED_TERMIOS.lock() {
        s.get_or_insert((fd, orig));
    }
    Ok(())
}

/// Undo everything this module set up: kitty keyboard flags, focus reports,
/// alternate screen, cursor, raw mode. Idempotent, and safe to call from a
/// panic hook. `extra` is written first (e.g. the kitty image delete).
pub fn teardown(extra: &[u8]) {
    let mut out = io::stdout();
    let _ = out.write_all(extra);
    let mut s = String::new();
    // Kitty keeps a flag stack per screen: pop before leaving the alt screen.
    if KBD_PUSHED.swap(false, Ordering::SeqCst) {
        s += KBD_POP;
    }
    if MOUSE_ENABLED.swap(false, Ordering::SeqCst) {
        s += MOUSE_OFF;
    }
    if SCREEN_ENTERED.swap(false, Ordering::SeqCst) {
        s += FOCUS_OFF;
        s += SGR_RESET;
        s += CURSOR_SHOW;
        s += ALT_SCREEN_OFF;
    }
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
    if let Ok(mut saved) = SAVED_TERMIOS.lock()
        && let Some((fd, t)) = saved.take()
    {
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) };
    }
}

// --------------------------------------------------------------------------
// Session
// --------------------------------------------------------------------------

/// An interactive terminal session: the tty in raw mode. Dropping it runs
/// [`teardown`] (without any renderer cleanup; callers do that first).
pub struct Terminal {
    pub tty: Tty,
}

impl Terminal {
    pub fn open() -> io::Result<Self> {
        let tty = Tty::open()?;
        enable_raw(tty.fd)?;
        Ok(Self { tty })
    }

    /// Alternate screen, hidden cursor, cleared, focus reports on.
    pub fn enter_screen(&self) -> io::Result<()> {
        let mut out = io::stdout();
        write!(
            out,
            "{ALT_SCREEN_ON}{CURSOR_HIDE}{SGR_RESET}{CLEAR_SCREEN}{FOCUS_ON}"
        )?;
        out.flush()?;
        SCREEN_ENTERED.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Push kitty keyboard flags (popped again by [`teardown`]).
    pub fn push_kbd_flags(&self, flags: u32) -> io::Result<()> {
        let mut out = io::stdout();
        write!(out, "\x1b[>{flags}u")?;
        out.flush()?;
        KBD_PUSHED.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Enable SGR mouse tracking (and pixel coordinates if `pixel` is true).
    /// Turned off again by [`teardown`].
    pub fn enable_mouse(&self, pixel: bool) -> io::Result<()> {
        let mut out = io::stdout();
        write!(out, "{MOUSE_ON}")?;
        if pixel {
            write!(out, "{MOUSE_PIXEL_ON}")?;
        }
        out.flush()?;
        MOUSE_ENABLED.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Send `queries`, then the kitty keyboard query, SGR-pixel mouse query,
    /// and a DA1 sentinel, and collect the replies. Every terminal answers DA1,
    /// and answers in order, so once the DA1 reply is in, anything not answered
    /// is unsupported. Reads byte by byte and stops right after DA1, so key
    /// presses that follow stay in the tty for the keyboard decoder.
    pub fn probe(&self, queries: &str, timeout: Duration) -> io::Result<Replies> {
        let mut out = io::stdout();
        write!(out, "{queries}\x1b[?u\x1b[?1016$p\x1b[c")?;
        out.flush()?;
        let mut buf = Vec::with_capacity(256);
        let deadline = Instant::now() + timeout;
        let mut res = Replies::default();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.tty.read_byte(left)? {
                Some(b) => buf.push(b),
                None => break,
            }
            if buf.last() == Some(&b'c') && parse_replies(&buf, &mut res) {
                break;
            }
        }
        parse_replies(&buf, &mut res);
        Ok(res)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        teardown(&[]);
    }
}

/// Replies to the startup probe.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Replies {
    /// Kitty graphics replies: (image id, message), e.g. `(42, "OK")`.
    pub graphics: Vec<(u32, String)>,
    /// Cell size from `CSI 16 t` (`CSI 6 ; h ; w t`), as (w, h).
    pub cell_px: Option<(u16, u16)>,
    /// Current kitty keyboard flags (`CSI ? flags u`), if the protocol is supported.
    pub kbd_flags: Option<u32>,
    /// Terminal supports SGR-pixel mouse mode (`CSI ? 1016 ; 1|2 $ y`).
    pub mouse_pixel: bool,
    /// Got the DA1 sentinel (so the absence of other answers is meaningful).
    pub da1: bool,
}

/// Parse probe replies in `buf`. Returns true once the DA1 reply
/// (`CSI ? ... c`) has been seen.
fn parse_replies(buf: &[u8], res: &mut Replies) -> bool {
    *res = Replies::default();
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
                    if let Some(id) = keys
                        .split(',')
                        .find_map(|kv| kv.strip_prefix("i="))
                        .and_then(|v| v.parse::<u32>().ok())
                    {
                        res.graphics.push((id, msg.to_string()));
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
                    b'u' if params.starts_with('?') => {
                        res.kbd_flags = Some(params[1..].parse().unwrap_or(0));
                    }
                    b'y' if params.starts_with("?1016;") && params.ends_with('$') => {
                        // DECRPM: 1 = set, 2 = reset (both mean supported).
                        let state = &params["?1016;".len()..params.len() - 1];
                        res.mouse_pixel = matches!(state, "1" | "2");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_probe_replies() {
        let mut r = Replies::default();
        let buf = "\x1b_Gi=7;OK\x1b\\\x1b_Gi=8;EBADF:nope\x1b\\\x1b[6;16;8t\x1b[?0u\x1b[?62;22c";
        assert!(parse_replies(buf.as_bytes(), &mut r));
        assert_eq!(
            r.graphics,
            vec![(7, "OK".to_string()), (8, "EBADF:nope".to_string())]
        );
        assert_eq!(r.cell_px, Some((8, 16)));
        assert_eq!(r.kbd_flags, Some(0));
        assert!(r.da1);

        // DA1 only: nothing supported.
        let mut r = Replies::default();
        assert!(parse_replies(b"\x1b[?62;22c", &mut r));
        assert_eq!((r.graphics.len(), r.kbd_flags), (0, None));

        // Incomplete: no DA1 yet.
        let mut r = Replies::default();
        assert!(!parse_replies(
            b"\x1b_Gi=1;OK\x1b\\\x1b[?15u\x1b[?6",
            &mut r
        ));
        assert_eq!(r.kbd_flags, Some(15));
    }

    #[test]
    fn move_to_is_one_based() {
        assert_eq!(move_to(0, 0), "\x1b[1;1H");
        assert_eq!(move_to(4, 9), "\x1b[10;5H");
    }
}
