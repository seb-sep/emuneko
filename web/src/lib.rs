//! emuneko web: emuneko's cores in the browser, as a Rust single-page app.
//! Pick a NES or GBA ROM (or a zip holding one) and play with the keyboard,
//! or with on-screen controls on a touch screen. No saves yet.
//!
//! The emulation is `emuneko-core`, the same crate the terminal frontend
//! uses; this crate is only the browser side of it:
//!
//! - [`game`]: opens a ROM with the right core, behind the console-agnostic
//!   [`Game`](game::Game) trait. Nothing else here names a console.
//! - [`keys`]: `KeyboardEvent.code` to buttons, via each console's default
//!   keys.
//! - [`touch`]: on-screen controls, laid out per console.
//! - [`audio`]: Web Audio playback of the cores' samples.
//! - `libc_glue`: what mGBA's C needs to run in a browser.
//!
//! The flow: `start` builds the page; picking a file reads it into memory
//! and [`game::open`]s it; a requestAnimationFrame loop steps the game at
//! its own frame rate, draws the latest frame onto a canvas and queues its
//! sound.

// Natively only the pure-Rust parts are built, for their tests.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

mod audio;
mod game;
mod keys;
#[cfg(target_arch = "wasm32")]
mod libc_glue;
mod touch;

#[cfg(target_arch = "wasm32")]
pub use page::*;

#[cfg(target_arch = "wasm32")]
mod page {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;

    use emuneko_core::cores::Frame;
    use wasm_bindgen::{Clamped, JsCast, prelude::*};
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{
        CanvasRenderingContext2d, Document, HtmlCanvasElement, HtmlElement, HtmlInputElement,
        ImageData, KeyboardEvent,
    };

    use crate::game::{self, Game};
    use crate::{audio, libc_glue, touch};

    struct App {
        game: Option<Box<dyn Game>>,
        screen: Screen,
        status: HtmlElement,
        help: HtmlElement,
        pad: Rc<RefCell<touch::Pad>>,
        /// Keys held, as `KeyboardEvent.code`s.
        keys: HashSet<String>,
        /// Timestamp of the previous animation frame.
        last: Option<f64>,
        /// Time owed to the emulator, in ms.
        owed: f64,
        audio: audio::Audio,
    }

    type Shared = Rc<RefCell<App>>;

    /// The canvas, sized to whatever the game draws.
    struct Screen {
        canvas: HtmlCanvasElement,
        ctx: CanvasRenderingContext2d,
        rgba: Vec<u8>,
    }

    impl Screen {
        fn draw(&mut self, frame: Frame) {
            let (w, h) = (frame.width(), frame.height());
            if (self.canvas.width(), self.canvas.height()) != (w as u32, h as u32) {
                self.canvas.set_width(w as u32);
                self.canvas.set_height(h as u32);
                // Square pixels, scaled up by CSS.
                let _ = self
                    .canvas
                    .style()
                    .set_property("aspect-ratio", &format!("{w} / {h}"));
            }
            self.rgba.clear();
            for y in 0..h {
                self.rgba.extend_from_slice(&frame.row(y)[..w * 4]);
            }
            // Cores' alpha means nothing; the canvas would blend it.
            for px in self.rgba.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let img = ImageData::new_with_u8_clamped_array_and_sh(
                Clamped(&self.rgba),
                w as u32,
                h as u32,
            )
            .unwrap();
            self.ctx.put_image_data(&img, 0.0, 0.0).unwrap();
        }
    }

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
        picker.set_text_content(Some("Load ROM"));
        let input: HtmlInputElement = doc.create_element("input")?.dyn_into()?;
        input.set_type("file");
        // No `accept` filter: iOS only allows file types it knows, and it
        // doesn't know .nes or .gba, so it greys every ROM out. `game::open`
        // checks the header instead.
        picker.append_child(&input)?;

        let canvas: HtmlCanvasElement = doc.create_element("canvas")?.dyn_into()?;
        canvas.set_width(240);
        canvas.set_height(160);
        let ctx: CanvasRenderingContext2d = canvas.get_context("2d")?.unwrap().dyn_into()?;
        ctx.set_fill_style_str("#000");
        ctx.fill_rect(0.0, 0.0, 240.0, 160.0);

        let status = el(&doc, "p")?;
        status.set_id("status");
        status.set_text_content(Some("No game loaded. NES and GBA ROMs (or zips) work."));

        let help = el(&doc, "p")?;
        help.set_class_name("help");

        for node in [&title, &picker, canvas.unchecked_ref(), &status] {
            body.append_child(node)?;
        }
        let pad = touch::Pad::add(&doc, &body)?;
        touch::no_zoom(&canvas)?;
        body.append_child(&help)?;

        let app: Shared = Rc::new(RefCell::new(App {
            game: None,
            screen: Screen {
                canvas,
                ctx,
                rgba: Vec::new(),
            },
            status,
            help,
            pad,
            keys: HashSet::new(),
            last: None,
            owed: 0.0,
            audio: audio::Audio::new(),
        }));

        // Picking a file: read it, then load it.
        {
            let app = app.clone();
            let input2 = input.clone();
            listen(&input, "change", move |_: web_sys::Event| {
                let Some(file) = input2.files().and_then(|f| f.get(0)) else {
                    return;
                };
                let app = app.clone();
                spawn_local(async move {
                    let name = file.name();
                    match JsFuture::from(file.array_buffer()).await {
                        Ok(buf) => load(&app, js_sys::Uint8Array::new(&buf).to_vec(), &name),
                        Err(e) => set_status(&app, &format!("Couldn't read {name}: {e:?}")),
                    }
                });
            })?;
        }

        // Browsers only allow sound after a click, tap or key press.
        for event in ["pointerdown", "keydown"] {
            let app = app.clone();
            listen(&window, event, move |_: web_sys::Event| {
                app.borrow().audio.resume()
            })?;
        }

        // Keyboard. `code` is the physical key.
        {
            let app = app.clone();
            listen(&window, "keydown", move |e: KeyboardEvent| {
                if e.meta_key() || e.ctrl_key() || e.alt_key() {
                    return; // leave browser shortcuts alone
                }
                let mut a = app.borrow_mut();
                let code = e.code();
                if a.game.as_ref().is_some_and(|g| g.uses_key(&code)) {
                    e.prevent_default(); // no scrolling or "back" on Backspace
                    a.keys.insert(code);
                }
            })?;
        }
        {
            let app = app.clone();
            listen(&window, "keyup", move |e: KeyboardEvent| {
                app.borrow_mut().keys.remove(&e.code());
            })?;
        }
        {
            // Keys released while the tab is in the background never send keyup.
            let app = app.clone();
            listen(&window, "blur", move |_: web_sys::Event| {
                app.borrow_mut().keys.clear()
            })?;
        }

        run_loop(app);
        Ok(())
    }

    fn load(app: &Shared, rom: Vec<u8>, name: &str) {
        let mut a = app.borrow_mut();
        let rate = a.audio.rate();
        // Drop the old game first: two cores at once may not fit in memory.
        a.game = None;
        let game = match game::open(name, rom, rate) {
            Ok(g) => g,
            Err(e) => {
                a.status
                    .set_text_content(Some(&format!("Couldn't load {name}: {e:#}")));
                return;
            }
        };
        let mut status = format!("Playing {} ({})", game.name(), game.console());
        if let Some(s) = game.status() {
            status += &format!(" · {s}");
        }
        a.status.set_text_content(Some(&status));
        a.help.set_text_content(Some(&game.help()));
        if let Err(e) = a.pad.borrow_mut().show(game.layout()) {
            web_sys::console::error_1(&e);
        }
        a.keys.clear();
        a.audio.clear();
        a.game = Some(game);
        a.last = None;
        a.owed = 0.0;
    }

    /// requestAnimationFrame forever: run however many emulator frames the
    /// elapsed time calls for, then draw the latest one.
    fn run_loop(app: Shared) {
        type FrameCallback = Closure<dyn FnMut(f64)>;
        let cb: Rc<RefCell<Option<FrameCallback>>> = Rc::new(RefCell::new(None));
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
        let a = &mut *a;
        let Some(mut game) = a.game.take() else {
            return;
        };
        let frame_ms = 1000.0 / game.frame_rate();
        // After a pause (background tab), resume instead of catching up.
        let dt = a.last.map_or(frame_ms, |last| (now - last).min(100.0));
        a.last = Some(now);
        a.owed += dt;
        let touch = a.pad.borrow().held().clone();
        let mut ran = 0;
        while a.owed >= frame_ms && ran < 4 {
            let audio = &mut a.audio;
            if let Err(e) = game.step(&a.keys, &touch, &mut |s| audio.push(s)) {
                // Dropping the game here stops the loop.
                a.status
                    .set_text_content(Some(&format!("The emulator stopped: {e:#}")));
                return;
            }
            a.owed -= frame_ms;
            ran += 1;
        }
        if a.owed >= frame_ms {
            a.owed = 0.0; // too slow to keep up: drop the backlog
        }
        if ran > 0 {
            a.screen.draw(game.picture());
            a.audio.flush();
        }
        a.game = Some(game);
    }

    fn set_status(app: &Shared, text: &str) {
        app.borrow().status.set_text_content(Some(text));
    }

    pub(crate) fn el(doc: &Document, tag: &str) -> Result<HtmlElement, JsValue> {
        Ok(doc.create_element(tag)?.dyn_into()?)
    }

    /// addEventListener with a Rust closure that lives forever.
    pub(crate) fn listen<E: JsCast + 'static>(
        target: &web_sys::EventTarget,
        event: &str,
        mut f: impl FnMut(E) + 'static,
    ) -> Result<(), JsValue> {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            f(e.unchecked_into())
        });
        target.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref())?;
        cb.forget();
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
use page::{el, listen};
