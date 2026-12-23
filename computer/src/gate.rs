use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const REACHED_WITHIN: Duration = Duration::from_secs(3);
const PAUSED_AT_MOST: Duration = Duration::from_secs(40);

const STOPPED: &str = "the person stopped this. Don’t try it again now: say where it stands and ask how to go on";
const HELD: &str =
    "The person stopped your work in their apps. Don’t try it again now: say where it stands and ask how to go on.";
const OFF: &str =
    "The person has computer use turned off for you in Murmello. Go on without it, or ask them to turn it on.";
const OUTSIDE: &str = "Murmello starts this for its agents: run on its own, it uses no app.";
const ALONE: &str = "Murmello’s engine can’t be reached, so whether you may use apps isn’t known. Try again shortly.";
const TAKEN: &str =
    "The person has taken over the app for now. Wait for them to give it back: tell them what is left to do";
const BLIND: &str = "This Mac doesn’t let Murmello use its apps yet: the person can allow it under Settings, Computer use, in Murmello.";

#[derive(Clone, Copy)]
pub struct Access {
    pub on: bool,
    pub held: bool,
    pub paused: bool,
}

struct Now {
    linked: bool,
    known: bool,
    access: Access,
}

static NOW: Mutex<Now> =
    Mutex::new(Now { linked: false, known: false, access: Access { on: true, held: false, paused: false } });
static TURNED: Condvar = Condvar::new();
static STOP: AtomicBool = AtomicBool::new(false);

fn now() -> MutexGuard<'static, Now> {
    NOW.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn linked() {
    now().linked = true;
}

pub fn set(access: Access) -> bool {
    let mut now = now();
    let turned = !now.known || now.access.on != access.on;
    now.known = true;
    now.access = access;
    drop(now);
    TURNED.notify_all();
    turned
}

pub fn lost() {
    now().known = false;
}

fn known() -> Option<Access> {
    let (now, _) = TURNED
        .wait_timeout_while(now(), REACHED_WITHIN, |now| now.linked && !now.known)
        .unwrap_or_else(PoisonError::into_inner);
    now.known.then_some(now.access)
}

pub fn on() -> bool {
    known().is_some_and(|access| access.on)
}

pub fn begin() -> Result<(), String> {
    if !now().linked {
        return Err(OUTSIDE.to_owned());
    }
    let access = known().ok_or(ALONE)?;
    if !access.on {
        return Err(OFF.to_owned());
    }
    if access.held {
        return Err(HELD.to_owned());
    }
    if !platform_macos::permissions::status::accessibility_granted() {
        return Err(BLIND.to_owned());
    }
    STOP.store(false, SeqCst);
    Ok(())
}

pub fn stop() {
    STOP.store(true, SeqCst);
    TURNED.notify_all();
}

pub fn stopped() -> bool {
    STOP.load(SeqCst)
}

pub fn why() -> &'static str {
    if now().access.on { STOPPED } else { OFF }
}

pub fn pass() -> Result<Duration, String> {
    let started = Instant::now();
    let (now, waited) = TURNED
        .wait_timeout_while(now(), PAUSED_AT_MOST, |now| now.access.paused && !stopped())
        .unwrap_or_else(PoisonError::into_inner);
    let off = !now.access.on;
    drop(now);
    if stopped() {
        return Err(why().to_owned());
    }
    if off {
        return Err(OFF.to_owned());
    }
    if waited.timed_out() {
        return Err(TAKEN.to_owned());
    }
    Ok(started.elapsed())
}

pub fn nap(most: Duration) {
    if most < Duration::from_millis(60) {
        std::thread::sleep(most);
        return;
    }
    let until = Instant::now() + most;
    while !stopped() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(40)));
    }
}

pub fn over(until: Instant) -> bool {
    stopped() || Instant::now() >= until
}
