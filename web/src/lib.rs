//! emuneko web: a proof of concept of mGBA in the browser, as a Rust
//! single-page app. Pick a .gba ROM and play with the keyboard, or with
//! on-screen controls on a touch screen. No saves yet.
//!
//! The flow: `start` builds the page; picking a file reads it into memory
//! and hands it to mGBA (`shim.c`); a requestAnimationFrame loop runs the
//! core at the GBA's 59.73 fps, draws each frame onto a canvas and queues
//! its sound.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::{Clamped, JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    CanvasRenderingContext2d, Document, HtmlCanvasElement, HtmlElement, HtmlInputElement,
    ImageData, KeyboardEvent,
};

mod audio;
mod libc_glue;
mod touch;

unsafe extern "C" {
    fn emu_load(data: *const u8, size: usize, sample_rate: f64) -> i32;
    fn emu_run_frame(keys: u32);
    fn emu_video() -> *const u32;
}

const WIDTH: u32 = 240;
const HEIGHT: u32 = 160;
/// 280896 CPU cycles per frame at 16.78 MHz: 59.73 fps.
const FRAME_MS: f64 = 1000.0 * 280_896.0 / 16_777_216.0;

/// GBA buttons, in KEYINPUT bit order.
#[derive(Clone, Copy)]
enum Button {
    A,
    B,
    Select,
    Start,
    Right,
    Left,
    Up,
    Down,
    R,
    L,
}

impl Button {
    fn bit(self) -> u32 {
        1 << self as u32
    }
}

/// The terminal emulator's default GBA keys (`KeyboardEvent.code`, so the
/// layout doesn't matter).
fn key_button(code: &str) -> Option<Button> {
    Some(match code {
        "ArrowUp" | "KeyW" => Button::Up,
        "ArrowDown" | "KeyS" => Button::Down,
        "ArrowLeft" | "KeyA" => Button::Left,
        "ArrowRight" | "KeyD" => Button::Right,
        "KeyX" | "KeyK" => Button::A,
        "KeyZ" | "KeyJ" => Button::B,
        "KeyU" | "KeyC" => Button::L,
        "KeyI" | "KeyV" => Button::R,
        "Enter" | "NumpadEnter" => Button::Start,
        "Backspace" | "Space" | "ShiftLeft" | "ShiftRight" => Button::Select,
        _ => return None,
    })
}

struct App {
    ctx: CanvasRenderingContext2d,
    status: HtmlElement,
    /// A game is loaded.
    running: bool,
    /// Buttons held on the keyboard.
    keys: u32,
    /// Buttons held on the touch controls.
    touch: u32,
    /// Timestamp of the previous animation frame.
    last: Option<f64>,
    /// Time owed to the emulator, in ms.
    owed: f64,
    rgba: Vec<u8>,
    audio: audio::Audio,
}

type Shared = Rc<RefCell<App>>;

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    libc_glue::init();
    console_error_panic_hook::set_once();
    let window = web_sys::window().unwrap();
    let doc = window.document().unwrap();
    let body = doc.body().unwrap();

    let title = el(&doc, "h1")?;
    title.set_text_content(Some("emuneko web"));

    // A <label> around a hidden <input type=file>: clicking it opens the
    // browser's file dialog.
    let picker = el(&doc, "label")?;
    picker.set_class_name("button");
    picker.set_text_content(Some("Load GBA ROM"));
    let input: HtmlInputElement = doc.create_element("input")?.dyn_into()?;
    input.set_type("file");
    // No `accept` filter: iOS only allows file types it knows, and it
    // doesn't know .gba, so it greys every ROM out. `load` checks the
    // header instead.
    picker.append_child(&input)?;

    let canvas: HtmlCanvasElement = doc.create_element("canvas")?.dyn_into()?;
    canvas.set_width(WIDTH);
    canvas.set_height(HEIGHT);
    let ctx: CanvasRenderingContext2d = canvas.get_context("2d")?.unwrap().dyn_into()?;
    ctx.set_fill_style_str("#000");
    ctx.fill_rect(0.0, 0.0, WIDTH as f64, HEIGHT as f64);

    let status = el(&doc, "p")?;
    status.set_id("status");
    status.set_text_content(Some("No game loaded."));

    let help = el(&doc, "p")?;
    help.set_class_name("help");
    help.set_text_content(Some(
        "D-pad: arrows / WASD · A: X / K · B: Z / J · L: U / C · R: I / V · \
         Start: Enter · Select: Backspace / Space / Shift",
    ));

    for node in [&title, &picker, canvas.unchecked_ref(), &status] {
        body.append_child(node)?;
    }

    let app: Shared = Rc::new(RefCell::new(App {
        ctx,
        status,
        running: false,
        keys: 0,
        touch: 0,
        last: None,
        owed: 0.0,
        rgba: vec![0; (WIDTH * HEIGHT * 4) as usize],
        audio: audio::Audio::new(),
    }));

    touch::add(&doc, &body, app.clone())?;
    touch::no_zoom(&canvas)?;
    body.append_child(&help)?;

    // Picking a file: read it, then load it.
    {
        let app = app.clone();
        let input2 = input.clone();
        listen(&input, "change", move |_: web_sys::Event| {
            let Some(file) = input2.files().and_then(|f| f.get(0)) else { return };
            let app = app.clone();
            spawn_local(async move {
                let name = file.name();
                match JsFuture::from(file.array_buffer()).await {
                    Ok(buf) => load(&app, &js_sys::Uint8Array::new(&buf).to_vec(), &name),
                    Err(e) => set_status(&app, &format!("Couldn't read {name}: {e:?}")),
                }
            });
        })?;
    }

    // Browsers only allow sound after a click, tap or key press.
    for event in ["pointerdown", "keydown"] {
        let app = app.clone();
        listen(&window, event, move |_: web_sys::Event| app.borrow().audio.resume())?;
    }

    // Keyboard. `code` is the physical key.
    {
        let app = app.clone();
        listen(&window, "keydown", move |e: KeyboardEvent| {
            if e.meta_key() || e.ctrl_key() || e.alt_key() {
                return; // leave browser shortcuts alone
            }
            if let Some(b) = key_button(&e.code()) {
                e.prevent_default(); // no scrolling or "back" on Backspace
                app.borrow_mut().keys |= b.bit();
            }
        })?;
    }
    {
        let app = app.clone();
        listen(&window, "keyup", move |e: KeyboardEvent| {
            if let Some(b) = key_button(&e.code()) {
                app.borrow_mut().keys &= !b.bit();
            }
        })?;
    }
    {
        // Keys released while the tab is in the background never send keyup.
        let app = app.clone();
        listen(&window, "blur", move |_: web_sys::Event| app.borrow_mut().keys = 0)?;
    }

    run_loop(app);
    Ok(())
}

fn load(app: &Shared, rom: &[u8], name: &str) {
    // Every GBA header has 0x96 at 0xB2.
    if rom.len() < 0xC0 || rom[0xB2] != 0x96 {
        let hint = if rom.starts_with(b"PK") { " (it's a zip: unzip it first)" } else { "" };
        set_status(app, &format!("{name} isn't a GBA ROM{hint}."));
        return;
    }
    let rate = app.borrow().audio.rate();
    // SAFETY: the shim copies the ROM before returning.
    let rc = unsafe { emu_load(rom.as_ptr(), rom.len(), rate) };
    let mut a = app.borrow_mut();
    if rc != 0 {
        a.running = false;
        a.status.set_text_content(Some(&format!("mGBA couldn't load {name} (error {rc}).")));
        return;
    }
    let title: String = rom[0xA0..0xAC]
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as char)
        .collect();
    a.status.set_text_content(Some(&format!("Playing {} ({name})", title.trim())));
    a.running = true;
    a.last = None;
    a.owed = 0.0;
}

/// requestAnimationFrame forever: run however many emulator frames the
/// elapsed time calls for, then draw the latest one.
fn run_loop(app: Shared) {
    let cb: Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>> = Rc::new(RefCell::new(None));
    let cb2 = cb.clone();
    *cb.borrow_mut() = Some(Closure::new(move |now: f64| {
        tick(&app, now);
        request_frame(cb2.borrow().as_ref().unwrap());
    }));
    request_frame(cb.borrow().as_ref().unwrap());
}

fn request_frame(cb: &Closure<dyn FnMut(f64)>) {
    web_sys::window()
        .unwrap()
        .request_animation_frame(cb.as_ref().unchecked_ref())
        .unwrap();
}

fn tick(app: &Shared, now: f64) {
    let mut a = app.borrow_mut();
    if !a.running {
        return;
    }
    // After a pause (background tab), resume instead of catching up.
    let dt = a.last.map_or(FRAME_MS, |last| (now - last).min(100.0));
    a.last = Some(now);
    a.owed += dt;
    let mut ran = 0;
    while a.owed >= FRAME_MS && ran < 4 {
        // SAFETY: a game is loaded.
        unsafe { emu_run_frame(a.keys | a.touch) };
        a.audio.collect();
        a.owed -= FRAME_MS;
        ran += 1;
    }
    if a.owed >= FRAME_MS {
        a.owed = 0.0; // too slow to keep up: drop the backlog
    }
    if ran > 0 {
        draw(&mut a);
        a.audio.flush();
    }
}

fn draw(a: &mut App) {
    // SAFETY: the shim's 240x160 buffer, alive while a game is loaded.
    let px = unsafe { std::slice::from_raw_parts(emu_video(), (WIDTH * HEIGHT) as usize) };
    for (out, &p) in a.rgba.chunks_exact_mut(4).zip(px) {
        // XBGR8: R in the low byte.
        out.copy_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8, 255]);
    }
    let img = ImageData::new_with_u8_clamped_array_and_sh(Clamped(&a.rgba), WIDTH, HEIGHT).unwrap();
    a.ctx.put_image_data(&img, 0.0, 0.0).unwrap();
}

fn set_status(app: &Shared, text: &str) {
    app.borrow().status.set_text_content(Some(text));
}

fn el(doc: &Document, tag: &str) -> Result<HtmlElement, JsValue> {
    Ok(doc.create_element(tag)?.dyn_into()?)
}

/// addEventListener with a Rust closure that lives forever.
fn listen<E: JsCast + 'static>(
    target: &web_sys::EventTarget,
    event: &str,
    mut f: impl FnMut(E) + 'static,
) -> Result<(), JsValue> {
    let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| f(e.unchecked_into()));
    target.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref())?;
    cb.forget();
    Ok(())
}
