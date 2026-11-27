//! [`GbaLink`]: two GBAs joined by a link cable, run as one [`Core`].
//!
//! The cable is mGBA's lockstep (`GBASIOLockstep`, what its own multiplayer
//! windows use). Player 1's GBA leads: it posts the cycles it has run for the
//! others to catch up to, and around each transfer waits for them to get
//! there. mGBA's frontend gives each core a thread and parks it while it
//! waits; here they share one thread, each running to its next event (a few
//! hundred cycles) in turn, and a parked one is just not run. The lockstep
//! callbacks are those of mGBA's Qt frontend, with that change.
//!
//! The picture is the screens side by side, the one the pad drives in full
//! color and the others dimmed; the sound is the driven one's. Snapshots
//! aren't supported: mGBA's states don't include the cable.

use std::ffi::{c_int, c_uint};
use std::ptr;

use anyhow::{Result, bail, ensure};
use mgba_sys as m;

use super::{GbaButton, GbaCore};
use crate::cores::{BYTES_PER_PIXEL, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::pad::PadState;
use crate::saves::SaveInfo;

const WIDTH: usize = 240;
const HEIGHT: usize = 160;
/// Black columns between two screens.
const GAP: usize = 8;
/// mGBA's lockstep takes up to 4; emuneko links two.
const PLAYERS: usize = 2;
/// The most CPU cycles (four frames) a GBA runs between two turns of
/// player 1's, however many it has been posted: a guard against a stuck
/// lockstep spinning forever.
const MAX_BURST: u64 = 4 * m::VIDEO_TOTAL_LENGTH as u64;
/// How much a screen that isn't driven is dimmed (out of 256).
const DIM: u16 = 100;

/// Linked GBAs, each with its own game and save.
pub struct GbaLink {
    players: Vec<Player>,
    /// Boxed and pinned for mGBA, which keeps pointers into it; freed in
    /// `drop`, once no core can reach it.
    link: *mut Link,
    /// The player the pad drives (and whose sound plays).
    active: usize,
    screen: Box<[u8]>,
    audio: Vec<f32>,
    /// Times every GBA was parked at once and player 1 had to be woken.
    stalls: u32,
}

struct Player {
    core: GbaCore,
    name: String,
    /// Its last finished frame (mGBA draws into the core's buffer line by
    /// line, so mid-frame it's half old, half new).
    shown: Box<[u8]>,
    frames: u32,
    /// CPU cycles run since joining, from the core's wrapping count
    /// (`last`).
    clock: u64,
    last: u32,
}

/// What mGBA's lockstep works on, plus each GBA's place in it.
struct Link {
    lockstep: m::GBASIOLockstep,
    nodes: [m::GBASIOLockstepNode; PLAYERS],
    run: [Run; PLAYERS],
}

/// One GBA's scheduling, as mGBA's Qt frontend keeps it per thread.
#[derive(Clone, Copy)]
struct Run {
    /// Runnable (its thread isn't parked).
    awake: bool,
    /// Player 1 only: the others it waits for.
    wait_mask: c_uint,
    /// The others: cycles player 1 has posted that they haven't run yet.
    posted: i32,
}

impl GbaLink {
    /// Join `players` (name and core; player 1 first) by a cable.
    pub fn new(players: Vec<(String, GbaCore)>) -> Result<Self> {
        ensure!(
            players.len() == PLAYERS,
            "a link takes {PLAYERS} GBAs, not {}",
            players.len()
        );
        let link = Box::into_raw(Box::new(Link {
            lockstep: Default::default(),
            nodes: Default::default(),
            run: [Run {
                awake: true,
                wait_mask: 0,
                posted: 0,
            }; PLAYERS],
        }));
        let n = players.len();
        let mut this = GbaLink {
            players: players
                .into_iter()
                .map(|(name, core)| Player {
                    shown: core.pixels().to_vec().into_boxed_slice(),
                    frames: core.frame_counter(),
                    clock: 0,
                    last: core.cycles(),
                    core,
                    name,
                })
                .collect(),
            link,
            active: 0,
            screen: vec![0; screen_width(n) * HEIGHT * BYTES_PER_PIXEL].into_boxed_slice(),
            audio: Vec::new(),
            stalls: 0,
        };
        // SAFETY: `link` is ours and outlives every core's use of it: `drop`
        // takes the nodes off the cores before freeing it. Nothing else
        // touches it during these calls.
        unsafe {
            let ls = &raw mut (*link).lockstep;
            m::mLockstepInit(&raw mut (*ls).d);
            (*ls).d.context = link.cast();
            (*ls).d.signal = Some(signal);
            (*ls).d.wait = Some(wait);
            (*ls).d.addCycles = Some(add_cycles);
            (*ls).d.useCycles = Some(use_cycles);
            (*ls).d.unusedCycles = Some(unused_cycles);
            (*ls).d.unload = Some(unload);
            m::GBASIOLockstepInit(ls);
            for (i, p) in this.players.iter().enumerate() {
                let node = &raw mut (*link).nodes[i];
                m::GBASIOLockstepNodeCreate(node);
                ensure!(
                    m::GBASIOLockstepAttachNode(ls, node),
                    "mGBA refused GBA {}",
                    i + 1
                );
                let sio = p.core.sio();
                m::GBASIOSetDriver(sio, &raw mut (*node).d, m::GBASIOMode_SIO_MULTI);
                m::GBASIOSetDriver(sio, &raw mut (*node).d, m::GBASIOMode_SIO_NORMAL_32);
            }
        }
        this.compose();
        Ok(this)
    }

    fn run(&self, i: usize) -> Run {
        // SAFETY: a copy out of the link, between calls into mGBA.
        unsafe { (*self.link).run[i] }
    }

    /// Run player `i` to its next event, keeping its frame once it's done.
    fn run_loop(&mut self, i: usize) {
        let p = &mut self.players[i];
        p.core.run_loop();
        let c = p.core.cycles();
        p.clock += u64::from(c.wrapping_sub(p.last));
        p.last = c;
        let f = p.core.frame_counter();
        if f != p.frames {
            p.frames = f;
            p.shown.copy_from_slice(p.core.pixels());
        }
    }

    /// Run until player 1 finishes a frame, the others keeping up.
    fn run_frame(&mut self) {
        let start = self.players[0].frames;
        while self.players[0].frames == start {
            let mut ran = false;
            if self.run(0).awake {
                self.run_loop(0);
                ran = true;
            }
            let lead = self.players[0].clock;
            for i in 1..self.players.len() {
                // On the cable with player 1, as far as the cycles player 1
                // posted go, as in mGBA (it may be ahead of player 1's clock:
                // a GBA that went on the cable first runs on its own until
                // the other joins). Off it, up to player 1's clock.
                let from = self.players[i].clock;
                loop {
                    let t = self.players[i].clock;
                    if !self.run(i).awake || (!self.on_cable(i) && t > lead) || t > from + MAX_BURST
                    {
                        break;
                    }
                    self.run_loop(i);
                    ran = true;
                }
            }
            if !ran {
                // Everyone parked: the lockstep lost track. Wake player 1
                // rather than hang (mGBA's frontend would deadlock).
                self.stalls += 1;
                // SAFETY: between calls into mGBA.
                unsafe {
                    (*self.link).run[0].awake = true;
                    (*self.link).run[0].wait_mask = 0;
                }
            }
        }
    }

    /// The screens side by side into `screen`, all but the active one
    /// dimmed.
    fn compose(&mut self) {
        let row = screen_width(self.players.len()) * BYTES_PER_PIXEL;
        for (i, p) in self.players.iter().enumerate() {
            let x = i * (WIDTH + GAP) * BYTES_PER_PIXEL;
            for y in 0..HEIGHT {
                let src = &p.shown[y * WIDTH * BYTES_PER_PIXEL..][..WIDTH * BYTES_PER_PIXEL];
                let dst = &mut self.screen[y * row + x..][..WIDTH * BYTES_PER_PIXEL];
                dst.copy_from_slice(src);
                if i != self.active {
                    for px in dst.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
                        for c in &mut px[..3] {
                            *c = (u16::from(*c) * DIM / 256) as u8;
                        }
                    }
                }
            }
        }
    }

    fn screen(&self) -> Frame<'_> {
        Frame::packed(&self.screen, screen_width(self.players.len()), HEIGHT)
            .expect("link screen size")
            .with_square_pixels()
    }

    /// Player `i` is on the cable in the same mode as player 1, so the
    /// lockstep paces it.
    fn on_cable(&self, i: usize) -> bool {
        // SAFETY: plain reads between calls into mGBA.
        let (lead, mode) = unsafe { ((*self.link).nodes[0].mode, (*self.link).nodes[i].mode) };
        mode == lead && mode <= m::GBASIOMode_SIO_MULTI
    }

    /// Both nodes in multiplayer mode: the games are talking (or ready to).
    fn connected(&self) -> bool {
        // SAFETY: plain reads between calls into mGBA.
        unsafe {
            (0..self.players.len()).all(|i| (*self.link).nodes[i].mode == m::GBASIOMode_SIO_MULTI)
        }
    }
}

/// For the link cable test ROM (`tests_roms`).
#[cfg(test)]
impl GbaLink {
    pub(super) fn player(&self, i: usize) -> &GbaCore {
        &self.players[i].core
    }

    pub(super) fn stalls(&self) -> u32 {
        self.stalls
    }
}

fn screen_width(players: usize) -> usize {
    players * WIDTH + (players - 1) * GAP
}

impl Drop for GbaLink {
    fn drop(&mut self) {
        // SAFETY: take the nodes off the cores (unloading them, which calls
        // back into the link), then free the link; the cores drop after.
        unsafe {
            for p in &self.players {
                let sio = p.core.sio();
                m::GBASIOSetDriver(sio, ptr::null_mut(), m::GBASIOMode_SIO_MULTI);
                m::GBASIOSetDriver(sio, ptr::null_mut(), m::GBASIOMode_SIO_NORMAL_32);
            }
            drop(Box::from_raw(self.link));
        }
    }
}

impl Core for GbaLink {
    type Button = GbaButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            visible: Rect {
                x: 0,
                y: 0,
                w: screen_width(self.players.len()),
                h: HEIGHT,
            },
            frame_rate: self.players[0].core.video().frame_rate,
        }
    }

    fn set_audio(&mut self, rate: Option<u32>) {
        for p in &mut self.players {
            p.core.set_audio(rate);
        }
    }

    fn step(&mut self, pad: PadState<GbaButton>) -> Result<FrameOutput<'_>> {
        let active = self.active;
        for (i, p) in self.players.iter_mut().enumerate() {
            p.core.set_keys(if i == active {
                pad
            } else {
                PadState::default()
            });
        }
        let rates: Vec<u32> = self.players.iter().map(|p| p.core.audio_rate()).collect();
        self.run_frame();
        // Every core's sound is drained (so none fills up); the active
        // one's plays.
        let mut format = None;
        for (i, p) in self.players.iter_mut().enumerate() {
            let f = p.core.take_audio(rates[i]);
            if i == active && f.is_some() {
                self.audio.clear();
                self.audio.extend_from_slice(p.core.audio());
                format = f;
            }
        }
        self.compose();
        let audio = match format {
            Some(f) => Some(Samples::new(&self.audio, f)?),
            None => None,
        };
        Ok(FrameOutput {
            video: self.screen(),
            audio,
        })
    }

    fn frame(&mut self) -> Frame<'_> {
        self.screen()
    }

    fn reset(&mut self) {
        for p in &mut self.players {
            p.core.reset();
        }
    }

    fn emulator(&self) -> String {
        self.players[0].core.emulator()
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        bail!("snapshots don't work while games are linked")
    }

    fn restore(&mut self, _: &[u8]) -> Result<()> {
        bail!("snapshots don't work while games are linked")
    }

    /// The active player's.
    fn save(&self) -> Option<SaveInfo> {
        self.players[self.active].core.save()
    }

    fn status(&self) -> Option<String> {
        let names: Vec<String> = self
            .players
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mark = if i == self.active { " ◀" } else { "" };
                format!("P{} {}{mark}", i + 1, p.name)
            })
            .collect();
        let cable = if self.connected() {
            "connected"
        } else {
            "idle"
        };
        let stalls = match self.stalls {
            0 => String::new(),
            n => format!(", {n} stalls"),
        };
        Some(format!("{} | cable {cable}{stalls}", names.join(" | ")))
    }

    fn swap_player(&mut self) -> Result<String> {
        self.active = (self.active + 1) % self.players.len();
        self.compose();
        let p = &self.players[self.active];
        Ok(format!("P{} {}", self.active + 1, p.name))
    }
}

// ---- lockstep callbacks (mGBA's Qt MultiplayerController, threadless) ----

/// # Safety
/// `ls` is the lockstep in a live [`Link`], with `context` pointing to it.
unsafe fn link<'a>(ls: *mut m::mLockstep) -> &'a mut Link {
    // SAFETY: the caller's.
    unsafe { &mut *(*ls).context.cast::<Link>() }
}

/// The others have reached player 1 (the GBAs in `mask`): wake it once all
/// it waits for have.
unsafe extern "C" fn signal(ls: *mut m::mLockstep, mask: c_uint) -> bool {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    let p = &mut l.run[0];
    p.wait_mask &= !mask;
    if p.wait_mask == 0 && !p.awake {
        p.awake = true;
        return true;
    }
    false
}

/// Player 1 waits for the GBAs in `mask`.
unsafe extern "C" fn wait(ls: *mut m::mLockstep, mask: c_uint) -> bool {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    let p = &mut l.run[0];
    p.wait_mask |= mask;
    if p.awake {
        p.awake = false;
        return true;
    }
    false
}

/// Player 1 (`id` 0) ran `cycles` more: the others may run that far too.
unsafe extern "C" fn add_cycles(ls: *mut m::mLockstep, id: c_int, cycles: i32) {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    let cycles = cycles.max(0);
    let Ok(id) = usize::try_from(id) else { return };
    if id != 0 {
        if let Some(r) = l.run.get_mut(id) {
            r.posted += cycles;
        }
        return;
    }
    for i in 1..PLAYERS {
        let node = &mut l.nodes[i];
        // SAFETY: an attached node's driver points at its core's SIO.
        let mode = unsafe { (*node.d.p).mode };
        if mode > m::GBASIOMode_SIO_MULTI {
            continue; // not on the cable
        }
        let r = &mut l.run[i];
        r.posted += cycles;
        if !r.awake {
            node.nextEvent += r.posted;
        }
        r.awake = true;
    }
}

/// GBA `id` ran `cycles` of what was posted: park it if that's all.
unsafe extern "C" fn use_cycles(ls: *mut m::mLockstep, id: c_int, cycles: i32) -> i32 {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    let Some(r) = usize::try_from(id).ok().and_then(|i| l.run.get_mut(i)) else {
        return 0;
    };
    r.posted -= cycles;
    if r.posted <= 0 {
        r.awake = false;
    }
    r.posted
}

unsafe extern "C" fn unused_cycles(ls: *mut m::mLockstep, id: c_int) -> i32 {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    usize::try_from(id)
        .ok()
        .and_then(|i| l.run.get(i))
        .map_or(0, |r| r.posted)
}

/// GBA `id` left the cable (changed serial mode): don't wait on it, or for
/// player 1, let the others run free.
unsafe extern "C" fn unload(ls: *mut m::mLockstep, id: c_int) {
    // SAFETY: mGBA passes our lockstep.
    let l = unsafe { link(ls) };
    let Ok(id) = usize::try_from(id) else { return };
    if id != 0 {
        if id < PLAYERS {
            l.run[id].posted = 0;
        }
        let p = &mut l.run[0];
        p.wait_mask &= !(1 << id);
        if p.wait_mask == 0 {
            p.awake = true;
        }
        return;
    }
    // SAFETY: player 1's node is attached.
    let diff = unsafe { (*l.lockstep.players[0]).eventDiff };
    for i in 1..PLAYERS {
        let r = &mut l.run[i];
        r.posted += diff;
        if !r.awake {
            l.nodes[i].nextEvent += r.posted;
        }
        r.awake = true;
    }
}
