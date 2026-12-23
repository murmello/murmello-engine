use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use platform_macos::permissions::status::screen_recording_granted;
use screencapturekit::prelude::{SCContentFilter, SCShareableContent, SCStreamConfiguration};
use screencapturekit::screenshot_manager::{CGImageExt as _, SCScreenshotManager};

use crate::{link, live};

const LONGEST: f64 = 1600.0;
const QUALITY: u8 = 82;
const MOST_ROUND: f64 = 40.0;
const BUSY: Duration = Duration::from_millis(70);
const RESTING: Duration = Duration::from_millis(400);
const FITS_FOR: Duration = Duration::from_secs(2);

enum Asked {
    Watch(bool),
    Window(u32),
}

static ASKED: OnceLock<Sender<Asked>> = OnceLock::new();

fn ask(asked: Asked) {
    let sender = ASKED.get_or_init(|| {
        let (sender, waiting) = channel();
        std::thread::spawn(move || follow(&waiting));
        sender
    });
    let _ = sender.send(asked);
}

pub fn watch(on: bool) {
    ask(Asked::Watch(on));
}

pub fn window(window: u32) {
    ask(Asked::Window(window));
}

struct Aimed {
    window: u32,
    filter: SCContentFilter,
    config: SCStreamConfiguration,
    scale: f64,
    since: Instant,
}

struct Seen {
    width: usize,
    height: usize,
    dots: Vec<u8>,
}

fn follow(waiting: &Receiver<Asked>) {
    let mut watching = false;
    let mut window = 0;
    let mut measured = 0;
    let mut aimed: Option<Aimed> = None;
    let mut last = 0;
    loop {
        let busy = live::running();
        let first = if watching && window != 0 {
            match waiting.recv_timeout(if busy { BUSY } else { RESTING }) {
                Ok(asked) => Some(asked),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(asked) = waiting.recv() else { return };
            Some(asked)
        };
        for asked in first.into_iter().chain(waiting.try_iter()) {
            match asked {
                Asked::Watch(on) => {
                    watching = on;
                    last = 0;
                }
                Asked::Window(other) => {
                    window = other;
                    aimed = None;
                }
            }
        }
        if window == 0 || !(watching || measured != window) || link::crowded() || !screen_recording_granted() {
            continue;
        }
        if aimed.as_ref().is_none_or(|aimed| aimed.window != window || aimed.since.elapsed() > FITS_FOR) {
            aimed = aim(window);
        }
        let Some(aimed) = &aimed else { continue };
        let Some(seen) = take(aimed) else { continue };
        if measured != window {
            measured = window;
            if let Some(radius) = radius(&seen, aimed.scale) {
                live::round(window, radius);
            }
        }
        if !watching {
            continue;
        }
        let mut hasher = DefaultHasher::new();
        (seen.width, &seen.dots).hash(&mut hasher);
        let mark = hasher.finish();
        if mark != last {
            last = mark;
            send(&seen);
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn aim(window: u32) -> Option<Aimed> {
    let content = SCShareableContent::get().ok()?;
    let found = content.windows().into_iter().find(|each| each.window_id() == window)?;
    let filter = SCContentFilter::create().with_window(&found).build();
    let size = filter.content_rect().size;
    let scale = f64::from(filter.point_pixel_scale()).min(LONGEST / size.width.max(size.height).max(1.0));
    let along = |length: f64| (length * scale).round().max(2.0) as u32;
    let config = SCStreamConfiguration::new()
        .with_width(along(size.width))
        .with_height(along(size.height))
        .with_ignores_shadows_single_window(true)
        .with_shows_cursor(false);
    Some(Aimed { window, filter, config, scale, since: Instant::now() })
}

fn take(aimed: &Aimed) -> Option<Seen> {
    let picture = SCScreenshotManager::capture_image(&aimed.filter, &aimed.config).ok()?;
    let (width, height, dots) = (picture.width(), picture.height(), picture.rgba_data().ok()?);
    (width > 0 && dots.len() == width * height * 4).then_some(Seen { width, height, dots })
}

fn send(seen: &Seen) {
    let colors: Vec<u8> = seen.dots.as_chunks::<4>().0.iter().flat_map(|dot| [dot[0], dot[1], dot[2]]).collect();
    let mut picture = Vec::with_capacity(256 * 1024);
    let (Ok(width), Ok(height)) = (u32::try_from(seen.width), u32::try_from(seen.height)) else { return };
    let done =
        JpegEncoder::new_with_quality(&mut picture, QUALITY).encode(&colors, width, height, ExtendedColorType::Rgb8);
    if done.is_ok() {
        link::picture(picture);
    }
}

#[allow(clippy::cast_precision_loss)]
fn radius(seen: &Seen, scale: f64) -> Option<f64> {
    let across = seen.width.min(seen.height) / 2;
    let first = (0..across).find(|at| seen.dots[(at * seen.width + at) * 4 + 3] > 127)?;
    let radius = first as f64 / scale / (1.0 - std::f64::consts::FRAC_1_SQRT_2);
    Some(radius.clamp(0.0, MOST_ROUND))
}
