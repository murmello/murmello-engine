use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use platform_macos::permissions::status::screen_recording_granted;
use screencapturekit::cg::{CGPoint, CGRect, CGSize};
use screencapturekit::prelude::{
    CMSampleBuffer, CMSampleBufferExt, CMTime, SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamOutputType,
};
use screencapturekit::screenshot_manager::{CGImageExt as _, SCScreenshotManager};

use crate::{link, live};

const LONGEST: f64 = 1600.0;
const A_SECOND: i32 = 15;
const QUALITY: u8 = 82;
const CORNER: usize = 96;
const MOST_ROUND: f64 = 40.0;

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

fn follow(waiting: &Receiver<Asked>) {
    let mut watching = false;
    let mut window = 0;
    let mut measured = 0;
    let mut open: Option<(u32, SCStream)> = None;
    while let Ok(first) = waiting.recv() {
        for asked in std::iter::once(first).chain(waiting.try_iter()) {
            match asked {
                Asked::Watch(on) => watching = on,
                Asked::Window(other) => window = other,
            }
        }
        let wanted = watching && window != 0;
        if open.as_ref().is_some_and(|(own, _)| !wanted || *own != window)
            && let Some((_, stream)) = open.take()
        {
            let _ = stream.stop_capture();
        }
        if window == 0 || !screen_recording_granted() || (!wanted && measured == window) {
            continue;
        }
        let Some(filter) = filter(window) else { continue };
        if wanted && open.is_none() {
            open = stream(&filter).map(|stream| (window, stream));
        }
        if measured != window {
            measured = window;
            if let Some(radius) = radius(&filter) {
                live::round(window, radius);
            }
        }
    }
}

fn filter(window: u32) -> Option<SCContentFilter> {
    let content = SCShareableContent::get().ok()?;
    let window = content.windows().into_iter().find(|each| each.window_id() == window)?;
    Some(SCContentFilter::create().with_window(&window).build())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn stream(filter: &SCContentFilter) -> Option<SCStream> {
    let size = filter.content_rect().size;
    let scale = f64::from(filter.point_pixel_scale()).min(LONGEST / size.width.max(size.height).max(1.0));
    let along = |length: f64| (length * scale).round().max(2.0) as u32;
    let config = SCStreamConfiguration::new()
        .with_width(along(size.width))
        .with_height(along(size.height))
        .with_queue_depth(3)
        .with_minimum_frame_interval(&CMTime::new(1, A_SECOND))
        .with_ignores_shadows_single_window(true)
        .with_shows_cursor(false)
        .with_captures_audio(false);
    let mut stream = SCStream::new(filter, &config);
    stream
        .add_output_handler(|sample: CMSampleBuffer, _: SCStreamOutputType| seen(&sample), SCStreamOutputType::Screen);
    stream.start_capture().ok()?;
    Some(stream)
}

fn seen(sample: &CMSampleBuffer) {
    if link::crowded() {
        return;
    }
    let Some(buffer) = sample.image_buffer() else { return };
    let Ok(held) = buffer.lock_read_only() else { return };
    let (width, height, row) = (held.width(), held.height(), held.bytes_per_row());
    let bytes = held.as_slice();
    if bytes.len() < row * height {
        return;
    }
    let mut colors = Vec::with_capacity(width * height * 3);
    for line in bytes.chunks_exact(row).take(height) {
        for dot in line[..width * 4].as_chunks::<4>().0 {
            colors.extend_from_slice(&[dot[2], dot[1], dot[0]]);
        }
    }
    drop(held);
    let mut picture = Vec::with_capacity(256 * 1024);
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else { return };
    let done =
        JpegEncoder::new_with_quality(&mut picture, QUALITY).encode(&colors, width, height, ExtendedColorType::Rgb8);
    if done.is_ok() {
        link::picture(picture);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn radius(filter: &SCContentFilter) -> Option<f64> {
    let scale = f64::from(filter.point_pixel_scale()).max(1.0);
    let side = CORNER as f64 / scale;
    let config = SCStreamConfiguration::new()
        .with_width(CORNER as u32)
        .with_height(CORNER as u32)
        .with_source_rect(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: side, height: side } })
        .with_ignores_shadows_single_window(true)
        .with_shows_cursor(false);
    let picture = SCScreenshotManager::capture_image(filter, &config).ok()?;
    let dots = picture.rgba_data().ok()?;
    let width = picture.width();
    let first = (0..width.min(picture.height())).find(|at| dots.get((at * width + at) * 4 + 3) > Some(&127))?;
    let radius = first as f64 / scale / (1.0 - std::f64::consts::FRAC_1_SQRT_2);
    Some(radius.clamp(0.0, MOST_ROUND))
}
