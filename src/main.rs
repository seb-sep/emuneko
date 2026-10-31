mod audio;
mod input;
mod kitty_gfx;
mod render;

use std::{
    io::{self, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    terminal::{self, ClearType},
};
use tetanes_core::{prelude::*, video::VideoFilter};

use crate::audio::{Audio, Pacer, WavDump};
use crate::input::{Button, InputBackend, KittyInput, LegacyInput, LegacyTiming};
use crate::kitty_gfx::{KittyGfx, Transmit};
use crate::render::{HalfBlock, Renderer, Source, Stats};

const NES_W: usize = 256;
const NES_H: usize = 240;
/// NTSC NES frame rate.
const NES_FPS: f64 = 60.0988;

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum InputMode {
    Auto,
    Kitty,
    Legacy,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum RendererMode {
    Auto,
    Halfblock,
    Kitty,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum TransmitMode {
    Auto,
    Shm,
    Direct,
}

#[derive(Parser, Debug)]
#[command(
    version,
    about = "emuterm: proof-of-concept NES emulator for the terminal (half-block or kitty graphics, with audio)"
)]
struct Args {
    /// Path to an iNES (.nes) ROM.
    rom: PathBuf,

    /// Show the full 240 scanlines instead of cropping 8 lines of overscan
    /// from the top and bottom (most TVs hid them).
    #[arg(long)]
    no_crop: bool,

    /// Only scale by whole-number factors when upscaling.
    #[arg(long)]
    integer_scale: bool,

    /// Use tetanes' NTSC composite filter instead of raw palette colors.
    /// Looks more like a CRT but changes pixels every frame, which defeats diffing.
    #[arg(long)]
    ntsc: bool,

    /// Redraw every cell every frame instead of diffing (for comparison).
    #[arg(long)]
    no_diff: bool,

    /// Keyboard input backend. `auto` uses the kitty keyboard protocol if the
    /// terminal answers the support query, else the legacy timeout heuristic.
    #[arg(long, value_enum, default_value_t = InputMode::Auto)]
    input: InputMode,

    /// Legacy input: ms a key stays held after a single press (must cover the
    /// OS delay before auto-repeat). Default: derived from macOS key repeat settings.
    #[arg(long, value_name = "MS")]
    legacy_initial_ms: Option<u64>,

    /// Legacy input: ms a key stays held after an auto-repeat event.
    #[arg(long, value_name = "MS")]
    legacy_repeat_ms: Option<u64>,

    /// Video backend. `auto` uses the kitty graphics protocol if the terminal
    /// answers its query, else half-block characters.
    #[arg(long, value_enum, default_value_t = RendererMode::Auto)]
    renderer: RendererMode,

    /// Kitty graphics: how pixels reach the terminal. `shm` = POSIX shared
    /// memory (local only), `direct` = zlib+base64 inline (works over SSH),
    /// `auto` = shm if the terminal can read our test object.
    #[arg(long, value_enum, default_value_t = TransmitMode::Auto)]
    kitty_transmit: TransmitMode,

    /// Kitty graphics: pre-upscale frames by this integer factor before
    /// sending (kitty scales with linear filtering, so this keeps pixels
    /// sharp). Default: auto (up to 4x with shm, 1x with direct).
    #[arg(long, value_name = "N")]
    kitty_upscale: Option<u32>,

    /// Headless: run N frames, print the final frame as ANSI to stdout, print
    /// bandwidth stats to stderr, and exit. Useful for screenshots/benchmarks.
    #[arg(long, value_name = "N")]
    dump: Option<u32>,

    /// Terminal size to assume in --dump mode, as COLSxROWS.
    #[arg(long, default_value = "128x60", value_name = "COLSxROWS")]
    dump_size: String,

    /// Scripted input for --dump mode: BUTTON:FROM-TO (frame numbers),
    /// e.g. `start:90-95`. Can be repeated.
    #[arg(long = "hold", value_name = "BUTTON:FROM-TO")]
    holds: Vec<String>,

    /// Disable audio (and audio-driven pacing; frames are paced by a timer).
    #[arg(long)]
    mute: bool,

    /// Output volume, 0.0-1.0. 0 keeps audio-driven pacing but plays silence.
    #[arg(long, default_value_t = 1.0, value_name = "V")]
    volume: f32,

    /// Audio pacing target: emulate a frame whenever less than this much audio is queued.
    #[arg(long, default_value_t = audio::DEFAULT_TARGET_MS, value_name = "MS",
          value_parser = clap::value_parser!(u32).range(20..=250))]
    audio_buffer_ms: u32,

    /// Headless: also write the --dump run's audio to a 16-bit mono WAV at 48 kHz.
    #[arg(long, value_name = "PATH", requires = "dump")]
    dump_wav: Option<PathBuf>,
    /// With --dump: also write the final frame (cropped, 1:1) as a PNG.
    #[arg(long, value_name = "PATH")]
    dump_png: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let mut cfg = Config::default();
    cfg.filter = if args.ntsc {
        VideoFilter::Ntsc
    } else {
        VideoFilter::Pixellate
    };
    // Interactive: audio unless --mute. Headless: only when a WAV is wanted.
    let silent = match args.dump {
        Some(_) => args.dump_wav.is_none(),
        None => args.mute,
    };
    let cfg = cfg
        .with_headless_mode(if silent {
            HeadlessMode::NO_AUDIO
        } else {
            HeadlessMode::empty()
        })
        .with_sram_dir(None);
    let mut deck = ControlDeck::with_config(cfg);
    deck.load_rom_path(&args.rom)
        .with_context(|| format!("loading ROM {}", args.rom.display()))?;

    if let Some(n) = args.dump {
        return dump(&mut deck, &args, n);
    }
    run(&mut deck, &args)
}

fn crop_rect(args: &Args) -> (usize, usize) {
    if args.no_crop {
        (0, NES_H)
    } else {
        (8, NES_H - 16)
    }
}

fn apply_buttons(deck: &mut ControlDeck, pressed: impl Fn(Button) -> bool) {
    let pad = deck.joypad_mut(Player::One);
    for b in Button::ALL {
        pad.set_button(b.nes(), pressed(b));
    }
}

// --------------------------------------------------------------------------
// Headless dump mode
// --------------------------------------------------------------------------

fn parse_holds(holds: &[String]) -> Result<Vec<(Button, u32, u32)>> {
    holds
        .iter()
        .map(|h| {
            let (name, range) = h.split_once(':').context("expected BUTTON:FROM-TO")?;
            let (a, b) = range.split_once('-').context("expected FROM-TO")?;
            let btn = Button::from_name(name).with_context(|| format!("unknown button {name}"))?;
            Ok((btn, a.parse()?, b.parse()?))
        })
        .collect()
}

fn dump(deck: &mut ControlDeck, args: &Args, frames: u32) -> Result<()> {
    let (cols, rows) = args
        .dump_size
        .split_once('x')
        .context("--dump-size must be COLSxROWS")?;
    let (cols, rows): (usize, usize) = (cols.parse()?, rows.parse()?);
    let holds = parse_holds(&args.holds)?;
    let (y0, h) = crop_rect(args);

    let mut hb = HalfBlock::new(args.integer_scale);
    hb.layout(cols, rows, NES_W, h);

    let mut diff_total = 0usize;
    let mut full_total = 0usize;
    let mut emu_time = Duration::ZERO;
    let mut render_time = Duration::ZERO;
    let mut last = Stats::default();
    let mut wav = args
        .dump_wav
        .as_ref()
        .map(|_| WavDump::new(tetanes_core::apu::Apu::DEFAULT_SAMPLE_RATE as u32));
    // `--renderer kitty` in dump mode: also measure what the kitty renderer
    // would send in direct mode (the dump itself stays half-block ANSI).
    let mut kitty = (args.renderer == RendererMode::Kitty)
        .then(|| KittyGfx::offline(args.integer_scale, args.kitty_upscale, (8, 16)));
    if let Some(k) = &mut kitty {
        k.layout(cols, rows, NES_W, h);
    }
    let (mut k_bytes, mut k_sent, mut k_time) = (0usize, 0u32, Duration::ZERO);
    for f in 0..frames {
        apply_buttons(deck, |b| {
            holds
                .iter()
                .any(|&(hb, a, z)| hb == b && (a..=z).contains(&f))
        });
        let t = Instant::now();
        let _ = deck.clock_frame()?;
        emu_time += t.elapsed();
        if let Some(w) = &mut wav {
            w.push(deck.audio_samples());
        }
        let fb = deck.frame_buffer();
        let src = Source {
            rgba: fb,
            stride_px: NES_W,
            x0: 0,
            y0,
        };
        let t = Instant::now();
        let s = hb.render(&src, args.no_diff);
        render_time += t.elapsed();
        diff_total += s.bytes;
        last = s;
        if let Some(k) = &mut kitty {
            let t = Instant::now();
            k_bytes += k.render(&src, args.no_diff).bytes;
            k_time += t.elapsed();
            k_sent += u32::from(k.last_sent());
        }
        // Measure what a full redraw would have cost without disturbing diff state.
        let mut hb_full = HalfBlock::new(args.integer_scale);
        hb_full.layout(cols, rows, NES_W, h);
        full_total += hb_full.render(&src, true).bytes;
    }

    // Final frame as a full redraw so the dump is a standalone picture.
    let fb = deck.frame_buffer();
    let src = Source {
        rgba: fb,
        stride_px: NES_W,
        x0: 0,
        y0,
    };
    let mut hb_out = HalfBlock::new(args.integer_scale);
    hb_out.layout(cols, rows, NES_W, h);
    hb_out.render(&src, true);
    let (iw, ih) = hb_out.image_cells();
    let mut stdout = io::stdout().lock();
    // Re-encode as plain lines (no absolute cursor moves) so it can be `cat`ed.
    stdout.write_all(&linearize(&hb_out.out, ih))?;
    stdout.flush()?;

    let n = frames.max(1) as f64;
    eprintln!(
        "image: {iw}x{ih} cells ({}x{} px) | frames: {frames}\n\
         avg bytes/frame: diffed {:.0} B, full {:.0} B  => at 60 fps: {:.2} MB/s vs {:.2} MB/s\n\
         last frame: {}/{} cells changed\n\
         avg emu {:.3} ms/frame, avg render {:.3} ms/frame",
        iw,
        ih * 2,
        diff_total as f64 / n,
        full_total as f64 / n,
        diff_total as f64 / n * 60.0 / 1e6,
        full_total as f64 / n * 60.0 / 1e6,
        last.cells_changed,
        last.cells_total,
        emu_time.as_secs_f64() * 1e3 / n,
        render_time.as_secs_f64() * 1e3 / n,
    );
    if let (Some(w), Some(path)) = (&wav, &args.dump_wav) {
        eprintln!("{}", w.write(path)?);
    }
    if let Some(k) = &kitty {
        let (pw, ph) = k.pixel_size();
        let (ic, ir) = Renderer::image_cells(k);
        eprintln!(
            "kitty direct (zlib+base64), {pw}x{ph} px over {ic}x{ir} cells (8x16 px cells):\n  \
             sent {k_sent}/{frames} frames (rest unchanged) | avg {:.0} B/frame overall, {:.0} B per sent frame \
             => {:.2} MB/s @ 60 fps | encode {:.3} ms/sent frame\n  \
             shm would move {} B/sent frame through shared memory (+ ~130 B escape on the tty)",
            k_bytes as f64 / n,
            k_bytes as f64 / f64::from(k_sent.max(1)),
            k_bytes as f64 / n * 60.0 / 1e6,
            k_time.as_secs_f64() * 1e3 / f64::from(k_sent.max(1)),
            pw * ph * 3,
        );
    }
    if let Some(path) = &args.dump_png {
        write_png(path, &src, NES_W, h)?;
    }
    Ok(())
}

/// Write the source rectangle as an 8-bit RGB PNG (no external encoder needed).
fn write_png(path: &std::path::Path, src: &Source<'_>, w: usize, h: usize) -> Result<()> {
    use flate2::{Compression, Crc, write::ZlibEncoder};
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0); // filter: none
        let row = (src.y0 + y) * src.stride_px + src.x0;
        for px in src.rgba[row * 4..(row + w) * 4].chunks_exact(4) {
            raw.extend_from_slice(&px[..3]);
        }
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, RGB
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (ty, data) in [(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &Vec::new())] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = Crc::new();
        crc.update(ty);
        crc.update(data);
        png.extend_from_slice(ty);
        png.extend_from_slice(data);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    }
    std::fs::write(path, png).with_context(|| format!("writing {}", path.display()))
}

/// Convert a full-redraw byte stream (which positions each row with CSI H)
/// into newline-separated rows, for piping to a file or `cat`. Colors are reset
/// at each line end and re-applied at the start of the next line, since the
/// encoder assumes SGR state carries across rows.
fn linearize(stream: &[u8], rows: usize) -> Vec<u8> {
    let s = String::from_utf8_lossy(stream);
    let mut out = String::with_capacity(stream.len() + rows * 48);
    let (mut fg, mut bg) = (String::new(), String::new());
    let mut first = true;
    let mut rest: &str = &s;
    while let Some(pos) = rest.find("\x1b[") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 2..];
        let end = tail
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(tail.len() - 1);
        let (params, cmd) = (&tail[..end], &tail[end..end + 1]);
        match cmd {
            "H" => {
                if !first {
                    out.push_str("\x1b[0m\n");
                }
                first = false;
                for sgr in [&fg, &bg] {
                    if !sgr.is_empty() {
                        out.push_str(&format!("\x1b[{sgr}m"));
                    }
                }
            }
            "m" => {
                let p: Vec<&str> = params.split(';').collect();
                let mut i = 0;
                while i < p.len() {
                    match p[i] {
                        "38" | "48" if i + 4 < p.len() => {
                            let v = p[i..i + 5].join(";");
                            if p[i] == "38" {
                                fg = v
                            } else {
                                bg = v
                            }
                            i += 5;
                        }
                        "0" | "" => {
                            fg.clear();
                            bg.clear();
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                out.push_str(&format!("\x1b[{params}m"));
            }
            _ => {} // drop sync-update and other private modes
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out.push_str("\x1b[0m\n");
    out.into_bytes()
}

// --------------------------------------------------------------------------
// Interactive mode
// --------------------------------------------------------------------------

struct TermGuard {
    kitty: bool,
    /// Set when using kitty graphics.
    gfx: Option<GfxChoice>,
}

impl TermGuard {
    /// Enter raw mode + alternate screen and decide which input backend to use.
    fn enter(mode: InputMode, renderer: RendererMode, transmit: TransmitMode) -> Result<Self> {
        terminal::enable_raw_mode()?;
        // Graphics probe first: it reads its own replies (up to the DA1
        // sentinel) before crossterm's keyboard query below starts reading.
        let gfx = detect_graphics(renderer, transmit)?;
        let mut out = io::stdout();
        execute!(
            out,
            terminal::EnterAlternateScreen,
            cursor::Hide,
            terminal::Clear(ClearType::All),
            // Focus reports let us drop held keys when the window loses focus,
            // since release events for keys let go elsewhere never arrive.
            event::EnableFocusChange,
        )?;
        let kitty = match mode {
            InputMode::Legacy => false,
            InputMode::Kitty => true,
            // Sends `CSI ? u` + a device-attributes query; supporting terminals
            // answer the first one.
            InputMode::Auto => matches!(terminal::supports_keyboard_enhancement(), Ok(true)),
        };
        if kitty {
            use crossterm::event::{KeyboardEnhancementFlags as F, PushKeyboardEnhancementFlags};
            execute!(
                out,
                PushKeyboardEnhancementFlags(
                    // 1: unambiguous escape codes, 2: press/repeat/release,
                    // 8: report plain text keys (WASD, ZX) as events too.
                    F::DISAMBIGUATE_ESCAPE_CODES
                        | F::REPORT_EVENT_TYPES
                        | F::REPORT_ALL_KEYS_AS_ESCAPE_CODES
                )
            )?;
        }
        Ok(Self { kitty, gfx })
    }
}

/// Kitty graphics transmission mode + cell size from `CSI 16 t` (if asked).
type GfxChoice = (Transmit, Option<(u16, u16)>);

fn detect_graphics(renderer: RendererMode, transmit: TransmitMode) -> Result<Option<GfxChoice>> {
    if renderer == RendererMode::Halfblock {
        return Ok(None);
    }
    let probe = kitty_gfx::probe(transmit == TransmitMode::Auto, Duration::from_millis(1000))?;
    if renderer == RendererMode::Auto && !probe.graphics {
        return Ok(None);
    }
    let t = match transmit {
        TransmitMode::Shm => Transmit::Shm,
        TransmitMode::Direct => Transmit::Direct,
        TransmitMode::Auto if probe.shm => Transmit::Shm,
        TransmitMode::Auto => Transmit::Direct,
    };
    Ok(Some((t, probe.cell_px)))
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore_terminal(self.kitty);
    }
}

fn restore_terminal(kitty: bool) {
    let mut out = io::stdout();
    // Delete our kitty image (if any) and unlink pending shm objects.
    let _ = out.write_all(&kitty_gfx::shutdown());
    if kitty {
        let _ = execute!(out, crossterm::event::PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        event::DisableFocusChange,
        crossterm::style::ResetColor,
        cursor::Show,
        terminal::LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
}

fn run(deck: &mut ControlDeck, args: &Args) -> Result<()> {
    // Open audio before entering the alternate screen so errors stay visible.
    let mut pacer = if args.mute {
        Pacer::new(None, "muted", NES_FPS, args.audio_buffer_ms)
    } else {
        match Audio::open(args.volume.clamp(0.0, 1.0)) {
            Ok(a) => Pacer::new(Some(a), "", NES_FPS, args.audio_buffer_ms),
            Err(e) => {
                eprintln!("audio disabled: {e:#}");
                Pacer::new(None, "no audio", NES_FPS, args.audio_buffer_ms)
            }
        }
    };
    match pacer.sample_rate() {
        Some(rate) => deck.set_sample_rate(rate as f32),
        None => deck.set_headless_mode(HeadlessMode::NO_AUDIO),
    }

    let guard = TermGuard::enter(args.input, args.renderer, args.kitty_transmit)?;
    let kitty = guard.kitty;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal(kitty);
        default_hook(info);
    }));

    let (y0, h) = crop_rect(args);
    let mut hb: Box<dyn Renderer> = match guard.gfx {
        Some((t, cell_px)) => Box::new(KittyGfx::new(
            t,
            args.integer_scale,
            args.kitty_upscale,
            cell_px,
        )),
        None => Box::new(HalfBlock::new(args.integer_scale)),
    };
    let mut input: Box<dyn InputBackend> = if kitty {
        Box::new(KittyInput::default())
    } else {
        Box::new(LegacyInput::new(LegacyTiming::detect(
            args.legacy_initial_ms,
            args.legacy_repeat_ms,
        )))
    };
    let input_label = input.label();
    let mut stdout = io::stdout().lock();

    let mut need_clear = true;
    let mut paused = false;
    let mut show_stats = true;

    // Rolling stats.
    let mut win_start = Instant::now();
    let mut win_frames = 0u32;
    let mut win_drawn = 0u32;
    let mut win_bytes = 0usize;
    let mut win_render = Duration::ZERO;
    let mut fps = 0.0;
    let mut drawn_fps = 0.0;
    let mut mbps = 0.0;
    let mut render_ms = 0.0;

    'main: loop {
        // ---- input ----
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(k) => {
                    let ctrl_c =
                        k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
                    if k.kind == KeyEventKind::Press {
                        match k.code {
                            KeyCode::Esc | KeyCode::Char('q') => break 'main,
                            _ if ctrl_c => break 'main,
                            KeyCode::Char('p') => {
                                paused = !paused;
                                pacer.set_paused(paused);
                            }
                            KeyCode::Char('r') => {
                                deck.reset(ResetKind::Soft);
                                pacer.clear();
                            }
                            KeyCode::Tab => {
                                show_stats = !show_stats;
                                need_clear = true;
                            }
                            _ => {}
                        }
                    }
                    input.on_key(&k, Instant::now());
                }
                Event::Resize(..) => need_clear = true,
                Event::FocusLost => input.clear(),
                _ => {}
            }
        }

        // ---- layout ----
        let (tc, tr) = terminal::size()?;
        let status_rows = usize::from(show_stats);
        hb.layout(
            tc as usize,
            (tr as usize).saturating_sub(status_rows).max(1),
            NES_W,
            h,
        );
        if need_clear {
            queue!(
                stdout,
                crossterm::style::ResetColor,
                terminal::Clear(ClearType::All)
            )?;
            hb.invalidate();
            need_clear = false;
        }

        // ---- emulate ----
        let now = Instant::now();
        if !paused {
            let held = input.held(now);
            apply_buttons(deck, |b| held.contains(b));
            let _ = deck.clock_frame()?;
            pacer.push(deck.audio_samples());
            win_frames += 1;
        }

        // Skip drawing (but keep emulating) if we've fallen more than a frame behind.
        let behind = pacer.behind();
        if !behind {
            let fb = deck.frame_buffer();
            let src = Source {
                rgba: fb,
                stride_px: NES_W,
                x0: 0,
                y0,
            };
            let t = Instant::now();
            let last = hb.render(&src, args.no_diff);
            win_render += t.elapsed();
            stdout.write_all(hb.out())?;
            win_bytes += last.bytes;
            win_drawn += 1;

            if show_stats {
                let (iw, ih) = hb.image_cells();
                let line = format!(
                    " input: {input_label} | pad: {:<10} | {} | {fps:5.1} emu fps | {drawn_fps:5.1} drawn | {mbps:6.2} MB/s | {:6} B/frame | {} | render {render_ms:.2} ms | {iw}x{ih}{}",
                    input.held(Instant::now()).display(),
                    pacer.label(),
                    last.bytes,
                    hb.detail(&last),
                    if paused { " | PAUSED" } else { "" },
                );
                let line: String = line.chars().take(tc as usize).collect();
                queue!(
                    stdout,
                    cursor::MoveTo(0, tr.saturating_sub(1)),
                    crossterm::style::ResetColor,
                    terminal::Clear(ClearType::CurrentLine),
                    crossterm::style::Print(line)
                )?;
            }
            stdout.flush()?;
        }

        let el = win_start.elapsed();
        if el >= Duration::from_millis(500) {
            let s = el.as_secs_f64();
            fps = win_frames as f64 / s;
            drawn_fps = win_drawn as f64 / s;
            mbps = win_bytes as f64 / s / 1e6;
            render_ms = if win_drawn > 0 {
                win_render.as_secs_f64() * 1e3 / win_drawn as f64
            } else {
                0.0
            };
            win_start = Instant::now();
            (win_frames, win_drawn, win_bytes, win_render) = (0, 0, 0, Duration::ZERO);
        }

        // ---- pace ----
        pacer.wait();
    }

    drop(stdout);
    drop(guard);
    Ok(())
}
