use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use crate::element::Frame;
use crate::stage::{self, Cue};
use crate::{eyes, gate, link};

const LONG: usize = 120;

#[derive(Clone, PartialEq)]
pub struct Place {
    pub app: String,
    pub pid: i32,
    pub window: u32,
    pub title: String,
    pub frame: Frame,
}

struct Now {
    place: Option<Place>,
    round: Option<(u32, f64)>,
    running: bool,
}

static NOW: Mutex<Now> = Mutex::new(Now { place: None, round: None, running: false });

fn now() -> MutexGuard<'static, Now> {
    NOW.lock().unwrap_or_else(PoisonError::into_inner)
}

fn placed(place: &Place, round: Option<(u32, f64)>) -> Value {
    let radius = round.filter(|(window, _)| *window == place.window).map(|(_, radius)| radius);
    json!({
        "type": "window", "app": place.app, "title": place.title,
        "width": place.frame.w, "height": place.frame.h, "radius": radius,
    })
}

pub fn again() {
    let now = now();
    if let Some(place) = &now.place {
        link::say(&placed(place, now.round));
    }
    link::say(&json!({ "type": "run", "on": now.running }));
}

pub fn run(on: bool) {
    now().running = on;
    link::say(&json!({ "type": "run", "on": on }));
    stage::cue(Cue::Run(on));
}

pub fn running() -> bool {
    now().running
}

pub fn rest() {
    stage::cue(Cue::Rest);
}

pub fn name(name: &str) {
    stage::cue(Cue::Name(name.to_owned()));
}

pub fn paused(on: bool) {
    stage::cue(Cue::Paused(on));
}

pub fn place(place: Place) {
    let mut now = now();
    if now.place.as_ref() == Some(&place) {
        return;
    }
    link::say(&placed(&place, now.round));
    if now.place.as_ref().is_none_or(|before| before.window != place.window) {
        eyes::window(place.window);
        stage::cue(Cue::Window { id: place.window, app: place.app.clone() });
    }
    now.place = Some(place);
}

pub fn round(window: u32, radius: f64) {
    now().round = Some((window, radius));
    link::say(&json!({ "type": "round", "radius": radius }));
    stage::cue(Cue::Round(window, radius));
}

pub fn point(x: f64, y: f64, press: bool) {
    let now = now();
    let Some(place) = &now.place else { return };
    let (x, y) = (x - place.frame.x, y - place.frame.y);
    let (x, y) = (x.clamp(0.0, place.frame.w), y.clamp(0.0, place.frame.h));
    link::say(&json!({ "type": "pointer", "x": x, "y": y, "press": press }));
    stage::cue(Cue::Point { x, y, press });
}

fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LONG { line } else { line.chars().take(LONG).chain(['…']).collect() }
}

pub fn step(app: &str, kind: &str, what: &str, value: Option<&str>) {
    link::say(&json!({
        "type": "step", "app": app, "kind": kind, "what": short(what), "value": value.map(short),
    }));
}

pub fn failed(why: &str) {
    let (kind, what) = if gate::stopped() { ("stopped", String::new()) } else { ("failed", short(why)) };
    link::say(&json!({ "type": "step", "app": "", "kind": kind, "what": what, "value": null }));
}

pub fn ask(id: u64, app: &str, bundle: &str) {
    link::say(&json!({ "type": "ask", "id": id, "app": app }));
    stage::cue(Cue::Ask { id, app: app.to_owned(), bundle: bundle.to_owned() });
}

pub fn asked(id: u64) {
    link::say(&json!({ "type": "asked", "id": id }));
    stage::cue(Cue::Asked(id));
}

pub fn show() {
    let Some(place) = now().place.clone() else { return };
    let app = crate::element::Element::app(place.pid);
    let window = app.many("AXWindows").into_iter().find(|each| each.window() == Some(place.window));
    if let Some(window) = window {
        window.set_flag("AXMinimized", false);
        let _ = window.act("AXRaise");
    }
    platform_macos::apps::reactivate_app(place.pid);
}
