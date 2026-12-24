//! On-screen controls for touch screens, under the game screen. CSS shows
//! them only on touch devices (`pointer: coarse`).
//!
//! Each console's pad is designed by hand: [`layout`] has one [`Layout`]
//! per console (which controls, in what order, labeled how), and the CSS
//! class it names places them (`.pad.nes`, `.pad.gba`, `.pad.snes` in index.html). The
//! match over consoles is exhaustive, so a new console doesn't build until
//! it has a pad, and a test checks every pad has each of its console's
//! buttons exactly once. The pad is rebuilt on every load.
//!
//! Each finger (pointer) is tracked separately and presses whatever is
//! under it, so you can hold two buttons and slide between them. On the
//! D-pad the direction comes from where the finger is relative to its
//! center, so rolling your thumb from right to down-right works.

use std::collections::BTreeSet;

use emuneko_core::named::Named;
use emuneko_core::rom::Console;

/// One control on the pad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    /// The four directions, by button name: up, down, left, right.
    Dpad([&'static str; 4]),
    /// A button: its name (`PadButton::name`) and label.
    Button(&'static str, &'static str),
}

#[derive(Debug)]
pub struct Layout {
    /// CSS class on the pad, which picks its grid (index.html).
    pub class: &'static str,
    pub controls: &'static [Control],
}

const DPAD: Control = Control::Dpad(["up", "down", "left", "right"]);

/// NES controller: D-pad, B and A, Select and Start.
const NES: Layout = Layout {
    class: "nes",
    controls: &[
        DPAD,
        Control::Button("b", "B"),
        Control::Button("a", "A"),
        Control::Button("select", "SELECT"),
        Control::Button("start", "START"),
    ],
};

/// GBA: the NES's, plus the L and R shoulders across the top.
const GBA: Layout = Layout {
    class: "gba",
    controls: &[
        Control::Button("l", "L"),
        Control::Button("r", "R"),
        DPAD,
        Control::Button("b", "B"),
        Control::Button("a", "A"),
        Control::Button("select", "SELECT"),
        Control::Button("start", "START"),
    ],
};

/// SNES: L and R on top, the D-pad, the X/Y/B/A diamond, Select and
/// Start. (The web build has no SNES core, but the pad is ready.)
const SNES: Layout = Layout {
    class: "snes",
    controls: &[
        Control::Button("l", "L"),
        Control::Button("r", "R"),
        DPAD,
        Control::Button("x", "X"),
        Control::Button("y", "Y"),
        Control::Button("a", "A"),
        Control::Button("b", "B"),
        Control::Button("select", "SELECT"),
        Control::Button("start", "START"),
    ],
};

/// The pad for `console`.
pub fn layout(console: Console) -> &'static Layout {
    match console {
        Console::Nes => &NES,
        Console::Gba => &GBA,
        Console::Snes => &SNES,
        // Discs, NDS, and Genesis aren't wired into the web app.
        Console::Ps1 | Console::Nds | Console::Genesis => {
            unreachable!("the web app has no PS1/NDS/Genesis core")
        }
    }
}

/// The pad shown before any game is loaded: the first console this
/// build plays.
pub fn before_load() -> &'static Layout {
    let c = Console::ALL
        .iter()
        .copied()
        .find(|&c| !c.is_disc() && emuneko_core::cores::supported(c))
        .unwrap_or(Console::ALL[0]);
    layout(c)
}

/// Buttons held on the pad, by name.
pub type Held = BTreeSet<&'static str>;

/// The D-pad's directions held at (dx, dy), relative to its center in
/// units of its half-width (down is +y). Eight-way: a direction is held
/// when the finger is within 67.5° of it, so the diagonals get 45° slices
/// like the cardinals. The middle is a dead zone.
pub fn dpad_dirs(dirs: [&'static str; 4], dx: f64, dy: f64) -> Vec<&'static str> {
    if dx * dx + dy * dy < 0.2 * 0.2 {
        return Vec::new();
    }
    const TAN_22_5: f64 = 0.4142;
    let [up, down, left, right] = dirs;
    let mut out = Vec::new();
    if -dy > TAN_22_5 * dx.abs() {
        out.push(up);
    }
    if dy > TAN_22_5 * dx.abs() {
        out.push(down);
    }
    if -dx > TAN_22_5 * dy.abs() {
        out.push(left);
    }
    if dx > TAN_22_5 * dy.abs() {
        out.push(right);
    }
    out
}

#[cfg(target_arch = "wasm32")]
pub use dom::Pad;

#[cfg(target_arch = "wasm32")]
mod dom {
    use super::*;
    use crate::{el, listen};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use wasm_bindgen::prelude::*;
    use web_sys::{Document, Element, HtmlElement, PointerEvent};

    /// The pad element and what's held on it.
    pub struct Pad {
        el: HtmlElement,
        doc: Document,
        layout: &'static Layout,
        /// Buttons held by each pointer.
        fingers: HashMap<i32, Vec<&'static str>>,
        held: Held,
    }

    impl Pad {
        /// Make the pad, showing `first` until a game loads, append it to
        /// `parent`, and listen for touches.
        pub fn add(
            doc: &Document,
            parent: &HtmlElement,
            first: &'static Layout,
        ) -> Result<Rc<RefCell<Pad>>, JsValue> {
            let el = el(doc, "div")?;
            parent.append_child(&el)?;
            let pad = Rc::new(RefCell::new(Pad {
                el: el.clone(),
                doc: doc.clone(),
                layout: first,
                fingers: HashMap::new(),
                held: Held::new(),
            }));
            pad.borrow_mut().show(first)?;

            for event in ["pointerdown", "pointermove", "pointerup", "pointercancel"] {
                let (pad, el2) = (pad.clone(), el.clone());
                listen(&el, event, move |e: PointerEvent| {
                    e.prevent_default();
                    let mut p = pad.borrow_mut();
                    if event == "pointerdown" {
                        // Keep getting this finger's moves even if it leaves the pad.
                        let _ = el2.set_pointer_capture(e.pointer_id());
                    } else if !p.fingers.contains_key(&e.pointer_id()) {
                        return; // a mouse hovering, not a press
                    }
                    p.update(&e);
                })?;
            }
            // No long-press menu or text selection on the controls.
            listen(&el, "contextmenu", |e: web_sys::Event| e.prevent_default())?;
            // iOS zooms on a double tap based on touch events, not pointer
            // events, so cancel those too (pointer events still arrive first).
            no_zoom(&el)?;
            Ok(pad)
        }

        /// Lay the pad out for a console, releasing everything.
        pub fn show(&mut self, layout: &'static Layout) -> Result<(), JsValue> {
            self.layout = layout;
            self.fingers.clear();
            self.held.clear();
            self.el.set_class_name(&format!("pad {}", layout.class));
            self.el.set_inner_html("");
            for c in layout.controls {
                let b = el(&self.doc, "div")?;
                match c {
                    Control::Dpad(_) => {
                        b.set_class_name("btn dpad");
                        b.set_attribute("data-btn", "dpad")?;
                    }
                    Control::Button(name, label) => {
                        b.set_class_name(&format!("btn {name}"));
                        b.set_attribute("data-btn", name)?;
                        b.set_text_content(Some(label));
                    }
                }
                self.el.append_child(&b)?;
            }
            Ok(())
        }

        /// The buttons held, by name.
        pub fn held(&self) -> &Held {
            &self.held
        }

        fn update(&mut self, e: &PointerEvent) {
            match e.type_().as_str() {
                "pointerup" | "pointercancel" => {
                    self.fingers.remove(&e.pointer_id());
                }
                _ => {
                    let under = self.hit(e.client_x() as f64, e.client_y() as f64);
                    self.fingers.insert(e.pointer_id(), under);
                }
            }
            self.held = self.fingers.values().flatten().copied().collect();
            self.show_pressed();
        }

        /// The buttons under (x, y).
        fn hit(&self, x: f64, y: f64) -> Vec<&'static str> {
            let Some(target) = self
                .doc
                .element_from_point(x as f32, y as f32)
                .and_then(|e| e.closest("[data-btn]").ok().flatten())
            else {
                return Vec::new();
            };
            let name = target.get_attribute("data-btn").unwrap_or_default();
            for c in self.layout.controls {
                match *c {
                    Control::Dpad(dirs) if name == "dpad" => return dpad(&target, dirs, x, y),
                    Control::Button(n, _) if *n == name => return vec![n],
                    _ => {}
                }
            }
            Vec::new()
        }

        /// Highlight held buttons, and the held directions on the D-pad.
        fn show_pressed(&self) {
            let buttons = self.el.children();
            for (i, c) in self.layout.controls.iter().enumerate() {
                let Some(b) = buttons.item(i as u32) else {
                    continue;
                };
                match *c {
                    Control::Dpad(dirs) => {
                        // data-held="up left": the CSS lights those arms.
                        let held: Vec<&str> = ["up", "down", "left", "right"]
                            .into_iter()
                            .zip(dirs)
                            .filter(|(_, d)| self.held.contains(d))
                            .map(|(side, _)| side)
                            .collect();
                        let _ = b.set_attribute("data-held", &held.join(" "));
                    }
                    Control::Button(n, _) => {
                        let _ = b
                            .class_list()
                            .toggle_with_force("held", self.held.contains(n));
                    }
                }
            }
        }
    }

    fn dpad(dpad: &Element, dirs: [&'static str; 4], x: f64, y: f64) -> Vec<&'static str> {
        let r = dpad.get_bounding_client_rect();
        let half = r.width() / 2.0;
        let dx = (x - (r.left() + half)) / half;
        let dy = (y - (r.top() + r.height() / 2.0)) / half;
        dpad_dirs(dirs, dx, dy)
    }

    /// Stop double taps on `target` from zooming the page (iOS).
    pub fn no_zoom(target: &web_sys::EventTarget) -> Result<(), JsValue> {
        for event in ["touchstart", "touchend"] {
            listen(target, event, |e: web_sys::Event| e.prevent_default())?;
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
pub use dom::no_zoom;

#[cfg(test)]
mod tests {
    use super::*;

    use emuneko_core::pad::PadButton;
    use emuneko_core::rom::WithButtons;

    /// The console's pad has each of its buttons exactly once, under its
    /// real name, and its CSS class is the console's name.
    struct Covers;
    impl WithButtons for Covers {
        type Output = ();
        fn with<B: PadButton>(self, console: Console) {
            let l = layout(console);
            assert_eq!(l.class, console.name());
            let mut names: Vec<&str> = Vec::new();
            for c in l.controls {
                match c {
                    Control::Dpad(d) => names.extend(d),
                    Control::Button(n, _) => names.push(n),
                }
            }
            for n in &names {
                assert!(B::from_name(n).is_some(), "{}: no button {n:?}", B::CONSOLE);
            }
            let mut want: Vec<&str> = B::ALL.iter().map(|b| b.name()).collect();
            names.sort();
            want.sort();
            assert_eq!(names, want, "{}", B::CONSOLE);
        }
    }

    #[test]
    fn every_console_has_a_full_pad() {
        // Native-only consoles (PS1, NDS, Genesis) can't run in the browser, so have no pad.
        for c in Console::ALL
            .iter()
            .filter(|c| !c.is_disc() && !matches!(**c, Console::Nds | Console::Genesis))
        {
            c.with_buttons(Covers);
        }
    }

    #[test]
    fn dpad_eight_way() {
        let d = ["up", "down", "left", "right"];
        assert!(dpad_dirs(d, 0.05, 0.05).is_empty());
        assert_eq!(dpad_dirs(d, 0.9, 0.0), ["right"]);
        assert_eq!(dpad_dirs(d, 0.0, -0.9), ["up"]);
        assert_eq!(dpad_dirs(d, 0.6, 0.6), ["down", "right"]);
        assert_eq!(dpad_dirs(d, -0.9, 0.2), ["left"]);
    }
}
