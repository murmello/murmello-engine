use std::rc::Rc;
use std::time::{Duration, Instant};

use platform_macos::apps::frontmost_pid;
use platform_macos::ax::bindings::enable_chromium_accessibility;
use platform_macos::capture::{resize_png_if_needed, screenshot_window_bytes};
use platform_macos::input::keyboard;
use platform_macos::input::mouse::{
    WindowClickDelivery, click_at_xy_with_window_local, prepare_background_pixel_click,
};
use platform_macos::input::skylight::{post_app_defocus_record, post_window_key_records};

use crate::apps::{self, Found};
use crate::element::Element;
use crate::gate;
use crate::live::{self, Place};
use crate::view::{FIELDS, For, Node, Query, View, changes};

const LOOK_AGAIN: Duration = Duration::from_millis(20);
const WAKES_WITHIN: Duration = Duration::from_secs(5);
const TAKES_WITHIN: Duration = Duration::from_millis(600);
const PAGE_ANSWERS: Duration = Duration::from_millis(400);
const NEWS_WITHIN: Duration = Duration::from_millis(500);
const ROUSES: Duration = Duration::from_millis(80);
const MOST_STEPS: usize = 200;
const STILL: Duration = Duration::from_millis(40);
const STILL_AFTER_PRESS: Duration = Duration::from_millis(150);
const BUSY_WITHIN: Duration = Duration::from_secs(3);
const SETTLES_WITHIN: Duration = Duration::from_millis(1500);
const LONGEST_CHANGES: usize = 4000;

type Lines = Vec<(usize, String)>;

pub struct Target {
    pub pid: i32,
    pub name: String,
    app: Element,
    window: Option<String>,
    web: bool,
    before: Option<Lines>,
    seen: Option<Rc<View>>,
    last: Lines,
    pressed: Option<Instant>,
    prior: Option<(Instant, Lines)>,
    did: bool,
    settled: bool,
    roused: Option<u32>,
}

pub enum Fill {
    Text(String),
    On(bool),
}

#[derive(Default)]
pub struct Hand {
    pub targets: Vec<Target>,
    pub done: Vec<String>,
    pub deadline: Option<Instant>,
}

fn same(one: &str, other: &str) -> bool {
    let plain = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
    plain(one).trim_end_matches('\n') == plain(other).trim_end_matches('\n')
}

fn split_keys(keys: &str) -> (String, Vec<String>) {
    let mut parts: Vec<String> =
        keys.split('+').map(|part| part.trim().to_lowercase()).filter(|part| !part.is_empty()).collect();
    let key = parts.pop().unwrap_or_else(|| "+".to_owned());
    (key, parts)
}

impl Target {
    fn look(&mut self) -> Rc<View> {
        let view = Rc::new(View::of(&self.app, self.window.as_deref()));
        let lines = view.lines();
        if self.before.is_none() {
            self.before = Some(lines.clone());
        }
        self.last = lines;
        self.seen = Some(Rc::clone(&view));
        view
    }

    fn rouse(&mut self) {
        if self.web || self.roused.is_some() || frontmost_pid() == Some(self.pid) {
            return;
        }
        let view = self.seen.clone().unwrap_or_else(|| self.look());
        if let Some(window) = view.nodes.first().and_then(|top| top.element.window())
            && post_window_key_records(self.pid, self.app.one("AXFocusedWindow").and_then(|own| own.window()), window)
        {
            self.roused = Some(window);
            gate::nap(ROUSES);
        }
    }

    fn rest(&mut self) {
        if let Some(window) = self.roused.take()
            && frontmost_pid() != Some(self.pid)
        {
            post_app_defocus_record(self.pid, window);
        }
    }

    fn settled(&mut self) -> Rc<View> {
        let quiet = if self.web && self.prior.is_some() && self.did { STILL_AFTER_PRESS } else { STILL };
        let started = Instant::now();
        let mut view = if self.seen.is_none() || self.pressed.is_some() { self.answered() } else { self.look() };
        let mut still = Instant::now();
        loop {
            let busy = view.busy();
            let most = if busy { BUSY_WITHIN } else { SETTLES_WITHIN };
            if (still.elapsed() >= quiet && !busy) || started.elapsed() > most {
                self.settled = true;
                return view;
            }
            gate::nap(STILL);
            let last = std::mem::take(&mut self.last);
            view = self.look();
            if self.last != last {
                still = Instant::now();
            }
        }
    }

    fn answered(&mut self) -> Rc<View> {
        let Some(pressed) = self.pressed.take().filter(|_| self.web) else { return self.look() };
        let old = std::mem::take(&mut self.last);
        let mut view = self.look();
        while self.last == old && pressed.elapsed() < PAGE_ANSWERS {
            gate::nap(LOOK_AGAIN / 2);
            view = self.look();
        }
        while self.last != old && pressed.elapsed() < SETTLES_WITHIN {
            let last = std::mem::take(&mut self.last);
            gate::nap(LOOK_AGAIN);
            view = self.look();
            if self.last == last {
                break;
            }
        }
        view
    }

    fn wake(&mut self) {
        let family = || platform_macos::apps::bundles_chromium_runtime(self.pid);
        let pointer = self.app.pointer() as platform_macos::ax::bindings::AXUIElementRef;
        let opted = unsafe { enable_chromium_accessibility(pointer, family) };
        let started = Instant::now();
        loop {
            let view = self.look();
            let pages: Vec<usize> = (0..view.nodes.len()).filter(|&each| view.nodes[each].role == "WebArea").collect();
            self.web = !pages.is_empty();
            let read = pages.iter().any(|&page| view.end(page) > page + 1);
            let waits =
                matches!(format!("{opted:?}").as_str(), "ManualAccessibility" | "EnhancedUserInterface" | "Deferred");
            if read || !waits || started.elapsed() > WAKES_WITHIN {
                return;
            }
            gate::nap(LOOK_AGAIN);
        }
    }
}

impl Hand {
    fn left(&self, most: Duration) -> Duration {
        self.deadline.map_or(most, |deadline| deadline.saturating_duration_since(Instant::now()).min(most))
    }

    fn take(&mut self, found: Found, window: Option<String>) -> usize {
        if let Some(at) = self.targets.iter().position(|each| each.pid == found.pid && each.window == window) {
            return at;
        }
        let app = Element::app(found.pid);
        let mut target = Target {
            pid: found.pid,
            name: found.name,
            app,
            window,
            web: false,
            before: None,
            seen: None,
            last: Vec::new(),
            pressed: None,
            prior: None,
            did: false,
            settled: false,
            roused: None,
        };
        target.wake();
        self.targets.push(target);
        let at = self.targets.len() - 1;
        self.placed(at);
        self.step(at, "open", "", None);
        at
    }

    fn placed(&self, at: usize) -> bool {
        let target = &self.targets[at];
        let Some(top) = target.seen.as_ref().and_then(|view| view.nodes.first()) else { return false };
        let (Some(window), Some(frame)) = (top.element.window(), top.frame) else { return false };
        let (app, title) = (target.name.clone(), top.label.clone());
        live::place(Place { app, pid: target.pid, window, title, frame });
        true
    }

    fn step(&self, at: usize, kind: &str, what: &str, value: Option<&str>) {
        live::step(&self.targets[at].name, kind, what, value);
    }

    fn aim(&self, at: usize, view: &View, index: usize, press: bool) {
        let node = &view.nodes[index];
        let Some(frame) = node.frame.filter(|frame| frame.w > 0.0 && frame.h > 0.0) else { return };
        if self.placed(at) {
            let long =
                matches!(node.role.as_str(), "TextField" | "TextArea" | "SearchField" | "ComboBox" | "Row" | "Cell");
            let across = if long { (frame.w / 2.0).min(90.0) } else { frame.w / 2.0 };
            live::point(frame.x + across, frame.y + (frame.h / 2.0).min(60.0), press);
        }
    }

    pub fn open(&mut self, name: &str, file: Option<&str>, window: Option<String>) -> Result<usize, String> {
        let found = apps::open(name, file)?;
        Ok(self.take(found, window))
    }

    pub fn attach(&mut self, pid: i32, window: Option<String>) -> Result<usize, String> {
        let found = apps::by_pid(pid)?;
        Ok(self.take(found, window))
    }

    pub fn look(&mut self, at: usize) -> Rc<View> {
        let target = &mut self.targets[at];
        let view = if target.pressed.is_some() { target.settled() } else { target.look() };
        self.placed(at);
        view
    }

    pub fn reads(&mut self, at: usize, find: &str) -> Rc<View> {
        self.step(at, "look", find, None);
        self.look(at)
    }

    fn find(&mut self, at: usize, query: &Query, purpose: For, most: Duration) -> Result<(Rc<View>, usize), String> {
        let until = Instant::now() + self.left(most);
        let ready = |view: &View, index: usize| view.nodes[index].enabled || purpose == For::Any;
        if self.targets[at].pressed.is_none()
            && let Some(view) = self.targets[at].seen.clone()
            && let Ok(index) = view.find(query, purpose)
            && ready(&view, index)
            && view.nodes[index].element.text("AXRole").is_some()
        {
            return Ok((view, index));
        }
        let mut view = self.targets[at].answered();
        loop {
            match view.find(query, purpose) {
                Ok(index) if ready(&view, index) => return Ok((view, index)),
                Ok(index) if gate::over(until) => {
                    return Err(format!("{} can’t be used now", view.say(index).unwrap_or_default()));
                }
                Err(refusal) if !refusal.may_come || gate::over(until) => return Err(refusal.words),
                _ => gate::nap(LOOK_AGAIN),
            }
            view = self.targets[at].look();
        }
    }

    fn did(&mut self, at: usize, what: String) {
        self.targets[at].did = true;
        self.targets[at].settled = false;
        self.done.push(what);
    }

    fn pressed(&mut self, at: usize, what: String) {
        let target = &mut self.targets[at];
        target.pressed = Some(Instant::now());
        target.prior = Some((Instant::now(), target.last.clone()));
        target.seen = None;
        self.did(at, what);
    }

    fn click(&mut self, at: usize, view: &View, index: usize, count: usize) -> Result<(), String> {
        let node = &view.nodes[index];
        let _ = node.element.act("AXScrollToVisible");
        let frame = node.element.read().ok().and_then(|read| read.frame).or(node.frame);
        let frame = frame.filter(|frame| frame.w > 0.0 && frame.h > 0.0).ok_or("it has no place on the screen")?;
        let mut top = index;
        while view.nodes[top].parent != usize::MAX {
            top = view.nodes[top].parent;
        }
        let window = view.nodes[top].element.window().ok_or("its window couldn’t be told")?;
        let bounds = view.nodes[top].frame.ok_or("its window has no place on the screen")?;
        let (x, y) = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
        self.point(at, window, (x, y), (x - bounds.x, y - bounds.y), count)
    }

    fn point(
        &mut self,
        at: usize,
        window: u32,
        screen: (f64, f64),
        local: (f64, f64),
        count: usize,
    ) -> Result<(), String> {
        let pid = self.targets[at].pid;
        prepare_background_pixel_click(pid, window);
        let how = WindowClickDelivery::Background;
        click_at_xy_with_window_local(pid, screen.0, screen.1, local.0, local.1, window, count, &[], how)
            .map_err(|error| error.to_string())
    }

    pub fn press(&mut self, at: usize, query: &Query, most: Duration, twice: bool) -> Result<(), String> {
        self.targets[at].rouse();
        let (view, index) = self.find(at, query, For::Press, most)?;
        let node = &view.nodes[index];
        let said = view.say(index).unwrap_or_default();
        let role = node.role.as_str();
        self.aim(at, &view, index, true);
        self.step(at, if twice { "open_item" } else { "press" }, &view.called(index), None);
        let pressed = if twice {
            node.element.act("AXOpen").is_ok()
        } else if matches!(role, "TextField" | "TextArea" | "ComboBox") {
            node.element.set_flag("AXFocused", true)
        } else if matches!(role, "Row" | "Cell") && !view.nodes[index].web {
            let mut row = index;
            while row != usize::MAX && view.nodes[row].role != "Row" {
                row = view.nodes[row].parent;
            }
            row != usize::MAX && view.nodes[row].element.set_flag("AXSelected", true)
        } else if matches!(role, "StaticText" | "Group" | "Image" | "Heading" | "Row" | "Cell") {
            node.element.actions().iter().any(|each| each == "AXPress") && node.element.act("AXPress").is_ok()
        } else {
            node.element.act("AXPress").or_else(|_| node.element.act("AXPick")).is_ok()
        };
        if !pressed {
            self.click(at, &view, index, if twice { 2 } else { 1 }).map_err(|error| format!("{said}: {error}"))?;
        }
        self.pressed(at, format!("press {said}"));
        Ok(())
    }

    pub fn tick(&mut self, at: usize, query: &Query, on: bool, most: Duration) -> Result<(), String> {
        let (view, index) = self.find(at, query, For::Press, most)?;
        let element = &view.nodes[index].element;
        let said = view.say(index).unwrap_or_default();
        let wanted = if on { "1" } else { "0" };
        self.aim(at, &view, index, true);
        self.step(at, if on { "tick" } else { "untick" }, &view.called(index), None);
        if !Self::holds(element, wanted, Duration::ZERO) {
            let _ = element.act("AXPress");
            if !Self::holds(element, wanted, TAKES_WITHIN) {
                self.click(at, &view, index, 1)?;
                if !Self::holds(element, wanted, TAKES_WITHIN) {
                    return Err(format!("{said} didn’t turn {}", if on { "on" } else { "off" }));
                }
            }
        }
        self.did(at, format!("{said} → {}", if on { "on" } else { "off" }));
        Ok(())
    }

    pub fn fill_all(&mut self, at: usize, all: &[(Query, Fill)], most: Duration) -> Result<(), String> {
        let mut set = Vec::new();
        for (query, what) in all {
            let purpose = if matches!(what, Fill::Text(_)) { For::Fill } else { For::Press };
            let (view, index) = self.find(at, query, purpose, most)?;
            let node = &view.nodes[index];
            self.aim(at, &view, index, false);
            let wanted = match what {
                Fill::Text(text)
                    if FIELDS.contains(&node.role.as_str())
                        && !matches!(node.role.as_str(), "Slider" | "Incrementor")
                        && node.subrole != "AXSecureTextField" =>
                {
                    Self::put(node, text);
                    text.as_str()
                }
                Fill::Text(_) => "",
                Fill::On(on) => {
                    let wanted = if *on { "1" } else { "0" };
                    if !Self::holds(&node.element, wanted, Duration::ZERO) {
                        let _ = node.element.act("AXPress");
                    }
                    wanted
                }
            };
            set.push((node.element.clone(), wanted, view.say(index).unwrap_or_default(), view.called(index)));
        }
        let started = Instant::now();
        for ((element, wanted, said, name), (query, what)) in set.into_iter().zip(all) {
            let left = if wanted.is_empty() { Duration::ZERO } else { TAKES_WITHIN.saturating_sub(started.elapsed()) };
            if Self::holds(&element, wanted, left) {
                match what {
                    Fill::Text(text) => self.step(at, "fill", &name, Some(text)),
                    Fill::On(on) => self.step(at, if *on { "tick" } else { "untick" }, &name, None),
                }
                self.did(at, format!("fill {said}"));
                continue;
            }
            match what {
                Fill::Text(text) => self.fill(at, query, text, most)?,
                Fill::On(on) => self.tick(at, query, *on, most)?,
            }
        }
        Ok(())
    }

    fn ready(item: &Element) -> bool {
        let started = Instant::now();
        loop {
            if item.text("AXEnabled").as_deref() == Some("1") {
                return true;
            }
            if started.elapsed() > TAKES_WITHIN / 2 || gate::stopped() {
                return false;
            }
            gate::nap(LOOK_AGAIN);
        }
    }

    fn holds(element: &Element, text: &str, within: Duration) -> bool {
        let started = Instant::now();
        loop {
            if element.text("AXValue").is_some_and(|value| same(&value, text)) {
                return true;
            }
            if started.elapsed() > within || gate::stopped() {
                return false;
            }
            gate::nap(Duration::from_millis(5));
        }
    }

    pub fn fill(&mut self, at: usize, query: &Query, text: &str, most: Duration) -> Result<(), String> {
        let (view, index) = self.find(at, query, For::Fill, most)?;
        let node = &view.nodes[index];
        let said = view.say(index).unwrap_or_default();
        if node.subrole == "AXSecureTextField" {
            return Err(format!("{said} asks for a secret, and only the person types those"));
        }
        if node.role == "PopUpButton" {
            return self.choose(at, query, text, most);
        }
        self.aim(at, &view, index, false);
        self.step(at, "fill", &view.called(index), Some(text));
        if matches!(node.role.as_str(), "Slider" | "Incrementor") {
            Self::dial(node, text).map_err(|error| format!("{said} {error}"))?;
            self.did(at, format!("fill {said} with {text}"));
            return Ok(());
        }
        let set = Self::put(node, text) && Self::holds(&node.element, text, TAKES_WITHIN);
        if !set {
            node.element.set_flag("AXFocused", true);
            keyboard::press_key(self.targets[at].pid, "a", &["cmd"]).map_err(|error| error.to_string())?;
            self.keys(at, text)?;
            if !Self::holds(&node.element, text, TAKES_WITHIN) {
                let has = node.element.text("AXValue").unwrap_or_default();
                return Err(format!("{said} didn’t take the text: it says \"{has}\""));
            }
        }
        self.did(at, format!("fill {said}"));
        Ok(())
    }

    fn dial(node: &Node, text: &str) -> Result<(), String> {
        let wanted: f64 = text.trim().parse().map_err(|_| format!("takes a number, not \"{text}\""))?;
        let now = || node.element.text("AXValue").and_then(|value| value.trim().parse::<f64>().ok());
        let there = |within: Duration| {
            let started = Instant::now();
            loop {
                if now().is_some_and(|value| (value - wanted).abs() < 1e-6) {
                    return true;
                }
                if started.elapsed() > within {
                    return false;
                }
                gate::nap(Duration::from_millis(5));
            }
        };
        if there(Duration::ZERO)
            || (node.element.set_text("AXValue", text.trim()) && there(TAKES_WITHIN / 2))
            || (node.element.set_number("AXValue", wanted) && there(TAKES_WITHIN / 2))
        {
            return Ok(());
        }
        for _ in 0..MOST_STEPS {
            let before = now().unwrap_or(0.0);
            let step = if before < wanted { "AXIncrement" } else { "AXDecrement" };
            if node.element.act(step).is_err() {
                break;
            }
            let started = Instant::now();
            while now() == Some(before) && started.elapsed() < TAKES_WITHIN / 2 {
                gate::nap(Duration::from_millis(5));
            }
            let after = now().unwrap_or(before);
            if there(Duration::ZERO) {
                return Ok(());
            }
            if (after - before).abs() < 1e-9 || (before < wanted) != (after < wanted) {
                break;
            }
        }
        Err(format!("didn’t take {text}: it says \"{}\"", node.element.text("AXValue").unwrap_or_default()))
    }

    fn put(node: &Node, text: &str) -> bool {
        if !node.web && node.role == "TextArea" {
            let long = node.element.text("AXValue").unwrap_or_default().encode_utf16().count();
            if node.element.select(0, long)
                && node.element.set_text("AXSelectedText", text)
                && Self::holds(&node.element, text, TAKES_WITHIN / 3)
            {
                return true;
            }
        }
        node.element.set_text("AXValue", text)
    }

    fn shortcut(&self, at: usize, key: &str, held: &[&str]) -> Option<Element> {
        let wanted = held.iter().try_fold(0_u8, |sum, each| match *each {
            "cmd" | "command" | "meta" => Some(sum),
            "shift" => Some(sum | 1),
            "alt" | "option" | "opt" => Some(sum | 2),
            "ctrl" | "control" => Some(sum | 4),
            _ => None,
        })?;
        if !held.iter().any(|each| matches!(*each, "cmd" | "command" | "meta")) || key.chars().count() != 1 {
            return None;
        }
        let mut waiting = self.targets[at].app.one("AXMenuBar")?.many("AXChildren");
        while let Some(each) = waiting.pop() {
            if each.text("AXMenuItemCmdChar").is_some_and(|own| own.eq_ignore_ascii_case(key))
                && each.text("AXMenuItemCmdModifiers").is_none_or(|own| own == wanted.to_string())
            {
                return Some(each);
            }
            waiting.extend(each.many("AXChildren"));
        }
        None
    }

    fn keys(&mut self, at: usize, text: &str) -> Result<(), String> {
        self.targets[at].rouse();
        let target = &self.targets[at];
        if target.web {
            keyboard::type_text_while_keys(target.pid, text, 0, || true).map(drop)
        } else {
            keyboard::type_text_batched(target.pid, text)
        }
        .map_err(|error| error.to_string())
    }

    pub fn write(&mut self, at: usize, query: Option<&Query>, text: &str, most: Duration) -> Result<(), String> {
        let Some(query) = query else {
            let focused = self.targets[at].app.one("AXFocusedUIElement");
            if focused.and_then(|field| field.text("AXSubrole")).as_deref() == Some("AXSecureTextField") {
                return Err("the field with the focus asks for a secret, and only the person types those".to_owned());
            }
            self.placed(at);
            self.step(at, "type", "", Some(text));
            self.keys(at, text)?;
            self.pressed(at, "type".to_owned());
            return Ok(());
        };
        let (view, index) = self.find(at, query, For::Fill, most)?;
        let node = &view.nodes[index];
        let said = view.say(index).unwrap_or_default();
        if node.subrole == "AXSecureTextField" {
            return Err(format!("{said} asks for a secret, and only the person types those"));
        }
        self.aim(at, &view, index, true);
        self.step(at, "type", &view.called(index), Some(text));
        let before = node.element.text("AXValue").unwrap_or_default();
        node.element.select(before.encode_utf16().count(), 0);
        if !node.element.set_text("AXSelectedText", text)
            || !Self::holds(&node.element, &format!("{before}{text}"), TAKES_WITHIN / 3)
        {
            let has = node.element.text("AXValue").unwrap_or_default();
            if same(&has, &before) {
                node.element.set_flag("AXFocused", true);
                self.keys(at, text)?;
            }
        }
        self.did(at, format!("type in {said}"));
        Ok(())
    }

    pub fn key(&mut self, at: usize, keys: &str) -> Result<(), String> {
        self.targets[at].rouse();
        self.placed(at);
        self.step(at, "key", keys, None);
        let (key, held) = split_keys(keys);
        let held: Vec<&str> = held.iter().map(String::as_str).collect();
        let item = self.shortcut(at, &key, &held);
        if !item.is_some_and(|item| Self::ready(&item) && item.act("AXPress").is_ok()) {
            keyboard::press_key(self.targets[at].pid, &key, &held).map_err(|error| error.to_string())?;
        }
        self.pressed(at, format!("key {keys}"));
        Ok(())
    }

    pub fn choose(&mut self, at: usize, query: &Query, option: &str, most: Duration) -> Result<(), String> {
        let (view, index) = self.find(at, query, For::Fill, most)?;
        let node = &view.nodes[index];
        let said = view.say(index).unwrap_or_default();
        self.aim(at, &view, index, true);
        self.step(at, "choose", &view.called(index), Some(option));
        let has = |element: &Element, within: Duration| Self::holds(element, option, within);
        if has(&node.element, Duration::ZERO)
            || (node.element.can_set("AXValue")
                && node.element.set_text("AXValue", option)
                && has(&node.element, TAKES_WITHIN / 3))
        {
            self.pressed(at, format!("choose {option} in {said}"));
            return Ok(());
        }
        if node.web && node.element.set_flag("AXFocused", true) {
            gate::nap(LOOK_AGAIN);
            self.keys(at, option)?;
            if has(&node.element, TAKES_WITHIN) {
                self.pressed(at, format!("choose {option} in {said}"));
                return Ok(());
            }
        }
        node.element.act("AXPress").map_err(|_| format!("{said} didn’t open"))?;
        let started = Instant::now();
        while started.elapsed() < self.left(Duration::from_secs(2)) {
            let mut waiting = node.element.many("AXChildren");
            while let Some(each) = waiting.pop() {
                let Ok(read) = each.read() else { continue };
                let names = [Some(read.title.as_str()), Some(read.about.as_str()), read.value.as_deref()];
                if read.role == "AXMenuItem" && names.into_iter().flatten().any(|name| same(name, option)) {
                    each.act("AXPress").map_err(|_| format!("{option} couldn’t be chosen"))?;
                    self.pressed(at, format!("choose {option} in {said}"));
                    return Ok(());
                }
                waiting.extend(read.children);
            }
            gate::nap(LOOK_AGAIN);
        }
        let _ = node.element.act("AXCancel");
        Err(format!("{said} has no choice called \"{option}\""))
    }

    pub fn menu(&mut self, at: usize, path: &[String]) -> Result<(), String> {
        self.targets[at].rouse();
        let bar = self.targets[at].app.one("AXMenuBar").ok_or("this app has no menus")?;
        let _ = self.targets[at].look();
        self.placed(at);
        self.step(at, "menu", &path.join(" › "), None);
        let mut here = bar;
        for (step, asked) in path.iter().enumerate() {
            let mut names = Vec::new();
            let mut next = None;
            let mut waiting: Vec<Element> = here.many("AXChildren").into_iter().rev().collect();
            while let Some(each) = waiting.pop() {
                let Ok(read) = each.read() else { continue };
                if read.role == "AXMenu" {
                    waiting.extend(read.children.into_iter().rev());
                    continue;
                }
                let plain = |text: &str| text.trim_end_matches(['…', '.']).to_lowercase();
                if plain(&read.title) == plain(asked) {
                    if !read.enabled && step + 1 == path.len() && !Self::ready(&each) {
                        return Err(format!("the menu item {asked} can’t be used now"));
                    }
                    next = Some(each);
                    break;
                }
                if !read.title.is_empty() {
                    names.push(read.title);
                }
            }
            here = next.ok_or_else(|| format!("no menu item {asked}. There is: {}", names.join(", ")))?;
        }
        here.act("AXPress").map_err(|_| "the menu item couldn’t be used".to_owned())?;
        self.pressed(at, format!("menu {}", path.join(" > ")));
        Ok(())
    }

    pub fn replace(&mut self, at: usize, query: &Query, old: &str, new: &str, most: Duration) -> Result<(), String> {
        let named = query.name.is_some() || query.role.is_some() || query.nth.is_some();
        let (view, index) = if named {
            self.find(at, query, For::Fill, most)?
        } else {
            let view = self.look(at);
            let has = |node: &Node| {
                FIELDS.contains(&node.role.as_str()) && node.value.as_deref().is_some_and(|value| value.contains(old))
            };
            let index = view.nodes.iter().position(has).ok_or_else(|| format!("no field here says \"{old}\""))?;
            (view, index)
        };
        let node = &view.nodes[index];
        let value = node.element.text("AXValue").unwrap_or_default();
        let times = value.matches(old).count();
        if times != 1 {
            return Err(format!("\"{old}\" is there {times} times: give more of the words around it"));
        }
        self.aim(at, &view, index, true);
        self.step(at, "replace", old, Some(new));
        let wanted = value.replacen(old, new, 1);
        let before = value.split(old).next().unwrap_or("").encode_utf16().count();
        let taken = !node.web
            && node.element.select(before, old.encode_utf16().count())
            && node.element.set_text("AXSelectedText", new)
            && Self::holds(&node.element, &wanted, TAKES_WITHIN);
        let taken = taken || (Self::put(node, &wanted) && Self::holds(&node.element, &wanted, TAKES_WITHIN));
        if !taken {
            return Err(format!("{} didn’t take the change", view.say(index).unwrap_or_default()));
        }
        self.did(at, format!("replace \"{old}\" with \"{new}\""));
        Ok(())
    }

    pub fn wait(&mut self, at: usize, query: &Query, gone: bool, most: Duration) -> Result<String, String> {
        if query.name.is_none() && query.role.is_none() {
            self.targets[at].settled();
            return Ok(String::new());
        }
        self.step(at, "wait", query.name.as_deref().unwrap_or(""), None);
        let until = Instant::now() + self.left(most);
        loop {
            let view = self.targets[at].look();
            let found = view.find(query, For::Seen);
            let there = match &found {
                Ok(index) => Some(*index),
                Err(refusal) if !refusal.may_come => Some(usize::MAX),
                Err(_) => None,
            };
            let line = there.and_then(|index| view.nodes.get(index).and_then(|_| view.say(index))).unwrap_or_default();
            let old = self.targets[at].prior.as_ref().is_some_and(|(pressed, lines)| {
                pressed.elapsed() < NEWS_WITHIN && lines.iter().any(|(_, each)| *each == line)
            });
            match there {
                Some(_) if !gone && !old => {
                    self.targets[at].pressed = None;
                    return Ok(line);
                }
                None if gone => {
                    self.targets[at].pressed = None;
                    return Ok(String::new());
                }
                _ if gate::over(until) => {
                    let words = query.name.as_deref().unwrap_or("it");
                    return Err(if gone {
                        format!("\"{words}\" is still there")
                    } else {
                        format!("\"{words}\" didn’t come. Now:\n{}", view.outline(None, 1500))
                    });
                }
                _ => gate::nap(LOOK_AGAIN),
            }
        }
    }

    pub fn picture(&mut self, at: usize) -> Result<Vec<u8>, String> {
        let view = self.look(at);
        let top = view.nodes.first().ok_or("no window is open")?;
        let window = top.element.window().ok_or("its window couldn’t be told")?;
        let bytes = screenshot_window_bytes(window).map_err(|error| error.to_string())?;
        self.placed(at);
        self.step(at, "picture", "", None);
        let longest = top.frame.map_or(1400.0, |frame| frame.w.max(frame.h));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        resize_png_if_needed(&bytes, longest as u32).map_err(|error| error.to_string())
    }

    pub fn click_at(&mut self, at: usize, x: f64, y: f64, count: usize) -> Result<(), String> {
        let view = self.look(at);
        let top = view.nodes.first().ok_or("no window is open")?;
        let window = top.element.window().ok_or("its window couldn’t be told")?;
        let bounds = top.frame.ok_or("its window has no place on the screen")?;
        if x < 0.0 || y < 0.0 || x > bounds.w || y > bounds.h {
            return Err(format!("{x},{y} is outside the window, which is {} by {}", bounds.w, bounds.h));
        }
        self.placed(at);
        live::point(bounds.x + x, bounds.y + y, true);
        self.step(at, "click", &format!("{x:.0}, {y:.0}"), None);
        self.point(at, window, (bounds.x + x, bounds.y + y), (x, y), count)?;
        self.pressed(at, format!("click {x},{y}"));
        Ok(())
    }

    pub fn scroll(&mut self, at: usize, query: Option<&Query>, pages: f64, most: Duration) -> Result<(), String> {
        if let Some(query) = query {
            let (view, index) = self.find(at, query, For::Any, most)?;
            self.aim(at, &view, index, false);
            self.step(at, "scroll", &view.called(index), None);
            view.nodes[index].element.act("AXScrollToVisible").map_err(|_| "it can’t be scrolled to".to_owned())?;
            self.pressed(at, format!("scroll to {}", view.say(index).unwrap_or_default()));
            return Ok(());
        }
        let view = self.look(at);
        self.placed(at);
        self.step(at, "scroll", "", None);
        let bars = view.nodes.iter().filter(|node| node.role == "ScrollArea").filter_map(|node| {
            Some((node.frame.map_or(0.0, |frame| frame.w * frame.h), node.element.one("AXVerticalScrollBar")?))
        });
        if let Some((_, bar)) = bars.max_by(|one, other| one.0.total_cmp(&other.0)) {
            let now = bar.text("AXValue").and_then(|value| value.parse::<f64>().ok()).unwrap_or(0.0);
            bar.set_number("AXValue", (now + pages * 0.1).clamp(0.0, 1.0));
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            for _ in 0..pages.abs().ceil() as usize {
                self.key(at, if pages > 0.0 { "pagedown" } else { "pageup" })?;
            }
        }
        self.pressed(at, "scroll".to_owned());
        Ok(())
    }

    pub fn value(&mut self, at: usize, query: &Query, most: Duration) -> Result<String, String> {
        let (view, index) = self.find(at, query, For::Any, most)?;
        let node = &view.nodes[index];
        if node.subrole == "AXSecureTextField" {
            return Err("that field holds a secret".to_owned());
        }
        let own = FIELDS.contains(&node.role.as_str()) || node.role == "StaticText" || node.role == "PopUpButton";
        let value = node.element.text("AXValue").unwrap_or_default();
        Ok(if own || !value.is_empty() { value } else { node.label.clone() })
    }

    pub fn rest(&mut self) {
        self.targets.iter_mut().for_each(Target::rest);
    }

    pub fn changed(&mut self, told: &str) -> String {
        let mut out = Vec::new();
        for target in &mut self.targets {
            let Some(before) = target.before.take().filter(|_| target.did) else { continue };
            if !target.settled {
                target.settled();
            }
            let whole = target.seen.as_ref().map(|view| view.outline(None, usize::MAX)).unwrap_or_default();
            if !whole.is_empty() && told.contains(&whole) {
                continue;
            }
            let said = changes(&before, &target.last, told, LONGEST_CHANGES);
            out.push(if said.is_empty() {
                format!("Nothing else changed in {}.", target.name)
            } else {
                format!("Changed in {}:\n{said}", target.name)
            });
        }
        out.join("\n")
    }
}
