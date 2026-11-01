//! On-screen controls for touch screens: a D-pad, A/B, L/R and
//! Start/Select under the game screen. CSS shows them only on touch
//! devices (`pointer: coarse`).
//!
//! Each finger (pointer) is tracked separately and presses whatever is
//! under it, so you can hold two buttons and slide between them. On the
//! D-pad the direction comes from where the finger is relative to its
//! center, so rolling your thumb from right to down-right works.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, HtmlElement, PointerEvent};

use crate::{App, Button, el, listen};

/// Build the controls, append them to `parent`, and feed `app.touch`.
pub fn add(doc: &Document, parent: &HtmlElement, app: Rc<RefCell<App>>) -> Result<(), JsValue> {
    let pad = el(doc, "div")?;
    pad.set_class_name("pad");
    // Grid areas (see index.html): shoulders, D-pad and face buttons,
    // Start/Select.
    for (class, label) in [
        ("l", "L"),
        ("r", "R"),
        ("dpad", ""),
        ("b", "B"),
        ("a", "A"),
        ("select", "SELECT"),
        ("start", "START"),
    ] {
        let b = el(doc, "div")?;
        b.set_class_name(&format!("btn {class}"));
        b.set_attribute("data-btn", class)?;
        b.set_text_content(Some(label));
        pad.append_child(&b)?;
    }
    parent.append_child(&pad)?;

    // Buttons held by each pointer.
    let fingers: Rc<RefCell<HashMap<i32, u32>>> = Rc::default();

    let update = {
        let pad = pad.clone();
        let doc = doc.clone();
        move |e: &PointerEvent, held: &mut HashMap<i32, u32>, app: &RefCell<App>| {
            match e.type_().as_str() {
                "pointerup" | "pointercancel" => {
                    held.remove(&e.pointer_id());
                }
                _ => {
                    held.insert(e.pointer_id(), hit(&doc, e.client_x() as f64, e.client_y() as f64));
                }
            }
            let all = held.values().fold(0, |a, b| a | b);
            app.borrow_mut().touch = all;
            show_pressed(&pad, all);
        }
    };
    let update = Rc::new(update);

    for event in ["pointerdown", "pointermove", "pointerup", "pointercancel"] {
        let (fingers, app, update, pad2) = (fingers.clone(), app.clone(), update.clone(), pad.clone());
        listen(&pad, event, move |e: PointerEvent| {
            e.prevent_default();
            let mut held = fingers.borrow_mut();
            if event == "pointerdown" {
                // Keep getting this finger's moves even if it leaves the pad.
                let _ = pad2.set_pointer_capture(e.pointer_id());
            } else if !held.contains_key(&e.pointer_id()) {
                return; // a mouse hovering, not a press
            }
            update(&e, &mut held, &app);
        })?;
    }
    // No long-press menu or text selection on the controls.
    listen(&pad, "contextmenu", |e: web_sys::Event| e.prevent_default())?;
    // iOS zooms on a double tap based on touch events, not pointer events,
    // so cancel those too (pointer events still arrive first).
    no_zoom(&pad)?;
    Ok(())
}

/// Stop double taps on `target` from zooming the page (iOS).
pub fn no_zoom(target: &web_sys::EventTarget) -> Result<(), JsValue> {
    for event in ["touchstart", "touchend"] {
        listen(target, event, |e: web_sys::Event| e.prevent_default())?;
    }
    Ok(())
}

/// The buttons under (x, y).
fn hit(doc: &Document, x: f64, y: f64) -> u32 {
    let Some(target) = doc
        .element_from_point(x as f32, y as f32)
        .and_then(|e| e.closest("[data-btn]").ok().flatten())
    else {
        return 0;
    };
    match target.get_attribute("data-btn").as_deref() {
        Some("dpad") => dpad(&target, x, y),
        Some("a") => Button::A.bit(),
        Some("b") => Button::B.bit(),
        Some("l") => Button::L.bit(),
        Some("r") => Button::R.bit(),
        Some("start") => Button::Start.bit(),
        Some("select") => Button::Select.bit(),
        _ => 0,
    }
}

/// Eight-way D-pad: a direction is held when the finger is within 67.5° of
/// it, so the diagonals get 45° slices like the cardinals. The middle is
/// a dead zone.
fn dpad(dpad: &Element, x: f64, y: f64) -> u32 {
    let r = dpad.get_bounding_client_rect();
    let half = r.width() / 2.0;
    let dx = (x - (r.left() + half)) / half;
    let dy = (y - (r.top() + r.height() / 2.0)) / half;
    if dx * dx + dy * dy < 0.2 * 0.2 {
        return 0;
    }
    const TAN_22_5: f64 = 0.4142;
    let mut bits = 0;
    if dx > TAN_22_5 * dy.abs() {
        bits |= Button::Right.bit();
    }
    if -dx > TAN_22_5 * dy.abs() {
        bits |= Button::Left.bit();
    }
    if dy > TAN_22_5 * dx.abs() {
        bits |= Button::Down.bit();
    }
    if -dy > TAN_22_5 * dx.abs() {
        bits |= Button::Up.bit();
    }
    bits
}

/// Highlight held buttons, and the held directions on the D-pad.
fn show_pressed(pad: &HtmlElement, held: u32) {
    let buttons = pad.children();
    for i in 0..buttons.length() {
        let b = buttons.item(i).unwrap();
        let name = b.get_attribute("data-btn").unwrap_or_default();
        if name == "dpad" {
            let dirs: Vec<&str> = [
                (Button::Up, "up"),
                (Button::Down, "down"),
                (Button::Left, "left"),
                (Button::Right, "right"),
            ]
            .into_iter()
            .filter(|(btn, _)| held & btn.bit() != 0)
            .map(|(_, n)| n)
            .collect();
            let _ = b.set_attribute("data-held", &dirs.join(" "));
            continue;
        }
        let bit = match name.as_str() {
            "a" => Button::A,
            "b" => Button::B,
            "l" => Button::L,
            "r" => Button::R,
            "start" => Button::Start,
            "select" => Button::Select,
            _ => continue,
        }
        .bit();
        let _ = b.class_list().toggle_with_force("held", held & bit != 0);
    }
}
