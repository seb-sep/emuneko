//! On-screen controls for touch screens, under the game screen. CSS shows
//! them only on touch devices (`pointer: coarse`).
//!
//! What's on the pad comes from the console: a [`Layout`] lists its
//! controls (the D-pad, then buttons by name) and the CSS class that places
//! them (`.pad.nes`, `.pad.gba` in index.html). [`WebPad`] gives each
//! console's button enum its layout. The pad is rebuilt on every load.
//!
//! Each finger (pointer) is tracked separately and presses whatever is
//! under it, so you can hold two buttons and slide between them. On the
//! D-pad the direction comes from where the finger is relative to its
//! center, so rolling your thumb from right to down-right works.

use std::collections::BTreeSet;

use emuneko_core::cores::gba::GbaButton;
use emuneko_core::cores::nes::NesButton;
use emuneko_core::pad::PadButton;

/// One control on the pad.
pub enum Control {
    /// The four directions, by button name: up, down, left, right.
    Dpad([&'static str; 4]),
    /// A button: its name (`PadButton::name`) and label.
    Button(&'static str, &'static str),
}

pub struct Layout {
    /// CSS class on the pad, which picks its grid (index.html).
    pub class: &'static str,
    pub controls: &'static [Control],
}

/// A console's button enum, with how its pad looks on a touch screen.
pub trait WebPad: PadButton {
    const LAYOUT: Layout;
}

const DPAD: Control = Control::Dpad(["up", "down", "left", "right"]);

impl WebPad for NesButton {
    const LAYOUT: Layout = Layout {
        class: "nes",
        controls: &[
            DPAD,
            Control::Button("b", "B"),
            Control::Button("a", "A"),
            Control::Button("select", "SELECT"),
            Control::Button("start", "START"),
        ],
    };
}

impl WebPad for GbaButton {
    const LAYOUT: Layout = Layout {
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
}

/// Buttons held on the pad, by name.
pub type Held = BTreeSet<&'static str>;

/// The D-pad's directions held at (dx, dy), relative to its center in
/// units of its half-width (down is +y). Eight-way: a direction is held
/// when the finger is within 67.5° of it, so the diagonals get 45° slices
/// like the cardinals. The middle is a dead zone.
fn dpad_dirs(dirs: [&'static str; 4], dx: f64, dy: f64) -> Vec<&'static str> {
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
        /// Make the pad (empty until [`show`](Pad::show)), append it to
        /// `parent`, and listen for touches.
        pub fn add(doc: &Document, parent: &HtmlElement) -> Result<Rc<RefCell<Pad>>, JsValue> {
            let el = el(doc, "div")?;
            parent.append_child(&el)?;
            let pad = Rc::new(RefCell::new(Pad {
                el: el.clone(),
                doc: doc.clone(),
                layout: &GbaButton::LAYOUT,
                fingers: HashMap::new(),
                held: Held::new(),
            }));
            pad.borrow_mut().show(&GbaButton::LAYOUT)?;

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
                    Control::Button(n, _) if n == name => return vec![n],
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

    /// Every button is on the pad exactly once, under its real name.
    fn covers<B: WebPad + Copy>() {
        let mut names: Vec<&str> = Vec::new();
        for c in B::LAYOUT.controls {
            match c {
                Control::Dpad(d) => names.extend(d),
                Control::Button(n, _) => names.push(n),
            }
        }
        let mut want: Vec<&str> = B::ALL.iter().map(|b| b.name()).collect();
        for n in &names {
            assert!(B::from_name(n).is_some(), "{}: no button {n:?}", B::CONSOLE);
        }
        names.sort();
        want.sort();
        assert_eq!(names, want, "{}", B::CONSOLE);
    }

    #[test]
    fn layouts_cover_every_button() {
        covers::<NesButton>();
        covers::<GbaButton>();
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
