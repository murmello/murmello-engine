use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSCursor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightRegular,
    NSFontWeightSemibold, NSPanel, NSScreen, NSStatusWindowLevel, NSStringDrawingOptions,
    NSStringNSExtendedStringDrawing as _, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowCollectionBehavior,
    NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{
    NSArray, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    ns_string,
};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming as _, CAMediaTimingFunction,
    CAShapeLayer, CATextLayer, CATransaction, kCACornerCurveContinuous, kCAFillModeBackwards, kCAFillRuleEvenOdd,
    kCALineJoinRound, kCATruncationEnd,
};
use platform_macos::windows::window_bounds_by_id;

use crate::{allow, gate, link};

const CORAL: [f64; 3] = [224.0 / 255.0, 96.0 / 255.0, 58.0 / 255.0];
const ROUND: f64 = 16.0;
const EDGE: f64 = 34.0;
const TICK: f64 = 1.0 / 60.0;
const LOOKS: Duration = Duration::from_millis(250);
const LINGERS: Duration = Duration::from_secs(14);
const FADES: Duration = Duration::from_millis(280);
const NAME_AT_MOST: usize = 30;
const PILL: f64 = 32.0;
const CARD: f64 = 372.0;

pub enum Cue {
    Name(String),
    Window { id: u32, app: String },
    Round(u32, f64),
    Point { x: f64, y: f64, press: bool },
    Run(bool),
    Rest,
    Paused(bool),
    Ask { id: u64, app: String, bundle: String },
    Asked(u64),
}

static CUES: OnceLock<Mutex<Sender<Cue>>> = OnceLock::new();
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn cue(cue: Cue) {
    let Some(cues) = CUES.get() else { return };
    if cues.lock().unwrap_or_else(PoisonError::into_inner).send(cue).is_ok() && OPEN.load(SeqCst) {
        wake();
    }
}

fn wake() {
    autoreleasepool(|_| {
        let event =
            NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                0,
                0,
                0,
            );
        let app: Option<Retained<AnyObject>> = unsafe { msg_send![objc2::class!(NSApplication), sharedApplication] };
        if let (Some(event), Some(app)) = (event, app) {
            let () = unsafe { msg_send![&*app, postEvent: &*event, atStart: false] };
        }
    });
}

pub fn host(work: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    let (sender, cues) = channel();
    let _ = CUES.set(Mutex::new(sender));
    std::thread::spawn(move || {
        let code = work();
        std::process::exit(i32::from(code != ExitCode::SUCCESS));
    });
    let Some(main) = MainThreadMarker::new() else { return ExitCode::FAILURE };
    let mut early = Vec::new();
    while let Ok(cue) = cues.recv() {
        let shows = matches!(cue, Cue::Window { .. } | Cue::Ask { .. });
        early.push(cue);
        if shows {
            show(main, early, &cues);
        }
    }
    ExitCode::SUCCESS
}

fn show(main: MainThreadMarker, early: Vec<Cue>, cues: &Receiver<Cue>) -> ! {
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    OPEN.store(true, SeqCst);
    let mut stage = autoreleasepool(|_| Stage::new(main));
    let mut early = early.into_iter();
    loop {
        autoreleasepool(|_| {
            for cue in early.by_ref().chain(cues.try_iter()) {
                stage.take(cue);
            }
            stage.tick();
            let until =
                if stage.awake() { NSDate::dateWithTimeIntervalSinceNow(TICK) } else { NSDate::distantFuture() };
            let mode = unsafe { NSDefaultRunLoopMode };
            let mut next =
                app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true);
            while let Some(event) = next {
                app.sendEvent(&event);
                next = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, None, mode, true);
            }
        });
    }
}

fn color([red, green, blue]: [f64; 3], alpha: f64) -> CFRetained<CGColor> {
    CGColor::new_srgb(red, green, blue, alpha)
}
fn white(alpha: f64) -> CFRetained<CGColor> {
    color([1.0; 3], alpha)
}
fn ink(alpha: f64) -> CFRetained<CGColor> {
    color([0.078, 0.078, 0.082], alpha)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

fn rounded(bounds: CGRect, radius: f64) -> CFRetained<CGPath> {
    let radius = radius.min(bounds.size.width / 2.0).min(bounds.size.height / 2.0).max(0.0);
    unsafe { CGPath::with_rounded_rect(bounds, radius, radius, std::ptr::null()) }
}

fn still(work: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    work();
    CATransaction::commit();
}

fn eased() -> Retained<CAMediaTimingFunction> {
    CAMediaTimingFunction::functionWithControlPoints(0.3, 0.7, 0.2, 1.0)
}

fn from_to(key: &NSString, from: f64, to: f64, seconds: f64) -> Retained<CABasicAnimation> {
    let animation = CABasicAnimation::animationWithKeyPath(Some(key));
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f64(from)));
        animation.setToValue(Some(&NSNumber::new_f64(to)));
    }
    animation.setDuration(seconds);
    animation.setTimingFunction(Some(&eased()));
    animation
}

fn add(layer: &CALayer, animation: &CAAnimation, name: &NSString) {
    layer.addAnimation_forKey(animation, Some(name));
}

#[derive(Clone, Copy)]
enum Weight {
    Regular,
    Semibold,
}

fn font(size: f64, weight: Weight) -> Retained<NSFont> {
    let weight: NSFontWeight = match weight {
        Weight::Regular => unsafe { NSFontWeightRegular },
        Weight::Semibold => unsafe { NSFontWeightSemibold },
    };
    NSFont::systemFontOfSize_weight(size, weight)
}

fn letters(
    text: &str,
    size: f64,
    weight: Weight,
    tone: &CGColor,
    widest: f64,
    lines: bool,
) -> (Retained<CATextLayer>, CGSize) {
    let font = font(size, weight);
    let words = NSString::from_str(text);
    let given = NSDictionary::from_slices(&[unsafe { NSFontAttributeName }], &[font.as_ref() as &AnyObject]);
    let room = NSSize::new(widest, if lines { 400.0 } else { 100.0 });
    let bounds = unsafe {
        words.boundingRectWithSize_options_attributes_context(
            room,
            NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&given),
            None,
        )
    };
    let took = CGSize::new((bounds.size.width.ceil() + 1.0).min(widest), bounds.size.height.ceil());
    let layer = CATextLayer::new();
    let () = unsafe { msg_send![&*layer, setFont: &*font] };
    layer.setFontSize(size);
    layer.setForegroundColor(Some(tone));
    layer.setContentsScale(2.0);
    layer.setWrapped(lines);
    if !lines {
        layer.setTruncationMode(unsafe { kCATruncationEnd });
    }
    unsafe { layer.setString(Some(&words)) };
    layer.setBounds(rect(0.0, 0.0, took.width, took.height));
    layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
    (layer, took)
}

fn arrow() -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    let to = Some(&*path);
    let none = std::ptr::null();
    unsafe {
        CGMutablePath::move_to_point(to, none, 3.0, 1.7);
        CGMutablePath::add_curve_to_point(to, none, 2.1, 1.3, 1.3, 2.1, 1.7, 3.0);
        CGMutablePath::add_line_to_point(to, none, 8.3, 20.0);
        CGMutablePath::add_curve_to_point(to, none, 8.7, 21.0, 10.1, 21.0, 10.4, 19.9);
        CGMutablePath::add_line_to_point(to, none, 12.2, 13.6);
        CGMutablePath::add_curve_to_point(to, none, 12.4, 12.9, 12.9, 12.4, 13.6, 12.2);
        CGMutablePath::add_line_to_point(to, none, 19.9, 10.4);
        CGMutablePath::add_curve_to_point(to, none, 21.0, 10.1, 21.0, 8.7, 20.0, 8.3);
    }
    CGMutablePath::close_subpath(to);
    path
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Stop,
    Resume,
    Answer(u64, &'static str),
}

fn act(what: Do) {
    match what {
        Do::Stop => {
            gate::stop();
            link::say(&serde_json::json!({ "type": "stop" }));
        }
        Do::Resume => link::say(&serde_json::json!({ "type": "resume" })),
        Do::Answer(id, answer) => allow::answered(id, answer),
    }
}

struct Hit {
    at: CGRect,
    layer: Retained<CALayer>,
    calm: CFRetained<CGColor>,
    warm: CFRetained<CGColor>,
    what: Do,
}

#[derive(Default)]
struct Hits {
    all: RefCell<Vec<Hit>>,
    down: Cell<Option<Do>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MurmelloPad"]
    #[ivars = Hits]
    struct Pad;

    unsafe impl NSObjectProtocol for Pad {}

    impl Pad {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let over = self.over(event);
            self.warm(over);
            if over.is_some() { NSCursor::pointingHandCursor().set() } else { NSCursor::arrowCursor().set() }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.warm(None);
            NSCursor::arrowCursor().set();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().down.set(self.over(event));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if let Some(what) = self.ivars().down.take()
                && self.over(event) == Some(what)
            {
                act(what);
            }
        }
    }
);

impl Pad {
    fn over(&self, event: &NSEvent) -> Option<Do> {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let within = |hit: &&Hit| {
            let (from, size) = (hit.at.origin, hit.at.size);
            at.x >= from.x && at.y >= from.y && at.x <= from.x + size.width && at.y <= from.y + size.height
        };
        self.ivars().all.borrow().iter().find(within).map(|hit| hit.what)
    }

    fn warm(&self, over: Option<Do>) {
        for hit in self.ivars().all.borrow().iter() {
            hit.layer.setBackgroundColor(Some(if over == Some(hit.what) { &hit.warm } else { &hit.calm }));
        }
    }
}

struct Board {
    panel: Retained<NSPanel>,
    pad: Retained<Pad>,
    root: Retained<CALayer>,
    size: Cell<CGSize>,
}

impl Board {
    fn new(main: MainThreadMarker, takes_clicks: bool) -> Board {
        let empty = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0));
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(main),
            empty,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setIgnoresMouseEvents(!takes_clicks);
        panel.setLevel(0);
        panel.setAlphaValue(0.0);
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        let pad: Retained<Pad> =
            unsafe { msg_send![super(Pad::alloc(main).set_ivars(Hits::default())), initWithFrame: empty] };
        let root = CALayer::new();
        root.setGeometryFlipped(true);
        root.setContentsScale(2.0);
        pad.setLayer(Some(&root));
        pad.setWantsLayer(true);
        if takes_clicks {
            let options = NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    empty,
                    options,
                    Some(&pad),
                    None,
                )
            };
            pad.addTrackingArea(&area);
        }
        panel.setContentView(Some(&pad));
        Board { panel, pad, root, size: Cell::new(CGSize::new(10.0, 10.0)) }
    }

    fn place(&self, x: f64, y: f64, size: CGSize, screen: f64) {
        self.size.set(size);
        let frame = NSRect::new(NSPoint::new(x, screen - y - size.height), NSSize::new(size.width, size.height));
        self.panel.setFrame_display(frame, false);
    }

    fn above(&self, window: u32) {
        self.panel.orderWindow_relativeTo(NSWindowOrderingMode::Above, isize::try_from(window).unwrap_or(0));
    }

    fn fade(&self, to: f64) {
        if (self.panel.alphaValue() - to).abs() > 0.001 {
            self.panel.setAlphaValue(to);
        }
    }

    fn clear(&self) {
        if let Some(all) = unsafe { self.root.sublayers() } {
            for layer in all.to_vec() {
                layer.removeFromSuperlayer();
            }
        }
        self.pad.ivars().all.borrow_mut().clear();
        self.pad.ivars().down.set(None);
    }

    fn slab(&self, size: CGSize, radius: f64) -> Retained<CALayer> {
        let slab = CALayer::new();
        slab.setFrame(rect(EDGE, EDGE, size.width, size.height));
        slab.setCornerRadius(radius);
        slab.setCornerCurve(unsafe { kCACornerCurveContinuous });
        slab.setBackgroundColor(Some(&ink(0.95)));
        slab.setBorderColor(Some(&white(0.14)));
        slab.setBorderWidth(0.5);
        slab.setShadowColor(Some(&color([0.0; 3], 1.0)));
        slab.setShadowOpacity(0.34);
        slab.setShadowRadius(13.0);
        slab.setShadowOffset(CGSize::new(0.0, 5.0));
        self.root.addSublayer(&slab);
        slab
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        on: &CALayer,
        words: &str,
        x: f64,
        y: f64,
        height: f64,
        strong: bool,
        icon: bool,
        what: Do,
    ) -> f64 {
        let (text, took) = letters(words, 12.0, Weight::Semibold, &white(1.0), 200.0, false);
        let mark = if icon { 13.0 } else { 0.0 };
        let width = took.width + mark + 24.0;
        let calm = if strong { color(CORAL, 1.0) } else { white(0.13) };
        let warm = if strong { color([0.925, 0.45, 0.32], 1.0) } else { white(0.22) };
        let layer = CALayer::new();
        layer.setFrame(rect(x, y, width, height));
        layer.setCornerRadius(height / 2.0);
        layer.setBackgroundColor(Some(&calm));
        if icon {
            let square = CALayer::new();
            square.setFrame(rect(12.0, (height - 8.0) / 2.0, 8.0, 8.0));
            square.setCornerRadius(2.0);
            square.setBackgroundColor(Some(&white(1.0)));
            layer.addSublayer(&square);
        }
        text.setPosition(CGPoint::new(12.0 + mark, ((height - took.height) / 2.0).round()));
        layer.addSublayer(&text);
        on.addSublayer(&layer);
        let own = on.frame().origin;
        self.pad.ivars().all.borrow_mut().push(Hit {
            at: rect(own.x + x, own.y + y, width, height),
            layer,
            calm,
            warm,
            what,
        });
        width
    }
}

struct Pointer {
    layer: Retained<CALayer>,
    body: Retained<CALayer>,
    tag: Retained<CALayer>,
    at: Option<CGPoint>,
    until: Instant,
}

impl Pointer {
    fn new() -> Pointer {
        let layer = CALayer::new();
        layer.setOpacity(0.0);
        let body = CALayer::new();
        body.setBounds(rect(0.0, 0.0, 22.0, 22.0));
        body.setAnchorPoint(CGPoint::new(0.1, 0.1));
        let shape = CAShapeLayer::new();
        shape.setPath(Some(&arrow()));
        shape.setFillColor(Some(&color(CORAL, 1.0)));
        shape.setStrokeColor(Some(&white(1.0)));
        shape.setLineWidth(1.7);
        shape.setLineJoin(unsafe { kCALineJoinRound });
        shape.setShadowColor(Some(&color([0.0; 3], 1.0)));
        shape.setShadowOpacity(0.32);
        shape.setShadowRadius(3.0);
        shape.setShadowOffset(CGSize::new(0.0, 1.5));
        shape.setContentsScale(2.0);
        body.addSublayer(&shape);
        layer.addSublayer(&body);
        let tag = CALayer::new();
        layer.addSublayer(&tag);
        Pointer { layer, body, tag, at: None, until: Instant::now() }
    }

    fn name(&self, name: &str) {
        if let Some(all) = unsafe { self.tag.sublayers() } {
            for layer in all.to_vec() {
                layer.removeFromSuperlayer();
            }
        }
        let (text, took) = letters(name, 11.0, Weight::Semibold, &white(1.0), 180.0, false);
        self.tag.setFrame(rect(15.0, 19.0, took.width + 15.0, 20.0));
        self.tag.setCornerRadius(10.0);
        self.tag.setBackgroundColor(Some(&color(CORAL, 1.0)));
        self.tag.setShadowColor(Some(&color([0.0; 3], 1.0)));
        self.tag.setShadowOpacity(0.2);
        self.tag.setShadowRadius(3.0);
        self.tag.setShadowOffset(CGSize::new(0.0, 1.0));
        text.setPosition(CGPoint::new(7.5, ((20.0 - took.height) / 2.0).round()));
        self.tag.addSublayer(&text);
    }

    fn glide(&mut self, to: CGPoint, waiting: usize, calm: bool) {
        let from = self.at.unwrap_or(CGPoint::new(to.x + 90.0, to.y + 70.0));
        let far = (to.x - from.x).hypot(to.y - from.y);
        let usual = (far / 1900.0).clamp(0.12, 0.42);
        let seconds = match waiting {
            0 => usual,
            1 | 2 => usual.min(0.2),
            _ => 0.07,
        };
        self.at = Some(to);
        self.until = Instant::now() + Duration::from_secs_f64(seconds);
        still(|| {
            self.layer.setPosition(to);
            self.layer.setOpacity(1.0);
        });
        if far < 1.0 || calm {
            return;
        }
        let path = CGMutablePath::new();
        let bend = (far * 0.14).min(60.0);
        let middle = CGPoint::new(
            f64::midpoint(from.x, to.x) + (to.y - from.y) / far * bend,
            f64::midpoint(from.y, to.y) - (to.x - from.x) / far * bend,
        );
        unsafe {
            CGMutablePath::move_to_point(Some(&path), std::ptr::null(), from.x, from.y);
            CGMutablePath::add_quad_curve_to_point(Some(&path), std::ptr::null(), middle.x, middle.y, to.x, to.y);
        }
        let glide = CAKeyframeAnimation::animationWithKeyPath(Some(ns_string!("position")));
        glide.setPath(Some(&path));
        glide.setDuration(seconds);
        glide.setTimingFunction(Some(&eased()));
        add(&self.layer, &glide, ns_string!("glide"));
    }

    fn press(&self, on: &CALayer, after: f64) {
        let Some(at) = self.at else { return };
        let dip = CAKeyframeAnimation::animationWithKeyPath(Some(ns_string!("transform.scale")));
        let sizes = NSArray::from_retained_slice(&[1.0, 0.78, 1.0].map(NSNumber::new_f64));
        let () = unsafe { msg_send![&*dip, setValues: &*sizes] };
        dip.setDuration(0.24);
        dip.setBeginTime(now() + after);
        add(&self.body, &dip, ns_string!("press"));
        let ring = CAShapeLayer::new();
        ring.setPath(Some(&rounded(rect(-15.0, -15.0, 30.0, 30.0), 15.0)));
        ring.setPosition(at);
        ring.setFillColor(Some(&color(CORAL, 0.22)));
        ring.setStrokeColor(Some(&color(CORAL, 0.95)));
        ring.setLineWidth(1.8);
        ring.setOpacity(0.0);
        for animation in
            [from_to(ns_string!("transform.scale"), 0.25, 1.25, 0.42), from_to(ns_string!("opacity"), 1.0, 0.0, 0.42)]
        {
            animation.setBeginTime(now() + after);
            animation.setFillMode(unsafe { kCAFillModeBackwards });
            let key = animation.keyPath().unwrap_or_default();
            add(&ring, &animation, &key);
        }
        if let Some(old) = unsafe { on.sublayers() } {
            for layer in old.to_vec().iter().rev().skip(6) {
                layer.removeFromSuperlayer();
            }
        }
        still(|| on.addSublayer(&ring));
    }
}

fn now() -> f64 {
    objc2_quartz_core::CACurrentMediaTime()
}

struct Shade {
    all: Retained<CALayer>,
    soft: [Retained<CAShapeLayer>; 2],
    clip: Retained<CAShapeLayer>,
    line: Retained<CAShapeLayer>,
    inner: Retained<CALayer>,
}

impl Shade {
    fn new() -> Shade {
        let all = CALayer::new();
        let inner = CALayer::new();
        let clip = CAShapeLayer::new();
        unsafe { inner.setMask(Some(&clip)) };
        let soft = [(24.0, 0.52), (6.0, 0.4)].map(|(radius, alpha)| {
            let layer = CAShapeLayer::new();
            layer.setFillColor(Some(&color(CORAL, 1.0)));
            layer.setFillRule(unsafe { kCAFillRuleEvenOdd });
            layer.setShadowColor(Some(&color(CORAL, 1.0)));
            layer.setShadowOpacity(alpha);
            layer.setShadowRadius(radius);
            layer.setShadowOffset(CGSize::new(0.0, 0.0));
            inner.addSublayer(&layer);
            layer
        });
        let line = CAShapeLayer::new();
        line.setFillColor(None);
        line.setStrokeColor(Some(&color(CORAL, 0.96)));
        line.setLineWidth(2.0);
        line.setShadowColor(Some(&color(CORAL, 1.0)));
        line.setShadowOpacity(0.75);
        line.setShadowRadius(9.0);
        line.setShadowOffset(CGSize::new(0.0, 0.0));
        all.addSublayer(&inner);
        all.addSublayer(&line);
        Shade { all, soft, clip, line, inner }
    }

    fn fit(&self, size: CGSize, radius: f64) {
        let own = rect(EDGE, EDGE, size.width, size.height);
        let whole = rounded(own, radius);
        self.clip.setPath(Some(&whole));
        let hole = CGMutablePath::new();
        let reach = rect(0.0, 0.0, size.width + EDGE * 2.0, size.height + EDGE * 2.0);
        unsafe {
            CGMutablePath::add_rect(Some(&hole), std::ptr::null(), reach);
            CGMutablePath::add_path(Some(&hole), std::ptr::null(), Some(&whole));
        }
        for layer in &self.soft {
            layer.setPath(Some(&hole));
        }
        let around = rect(own.origin.x - 1.0, own.origin.y - 1.0, own.size.width + 2.0, own.size.height + 2.0);
        self.line.setPath(Some(&rounded(around, radius + 1.0)));
    }

    fn breathe(&self, on: bool) {
        for layer in [&*self.inner, self.line.as_ref()] {
            if on {
                let breath = from_to(ns_string!("opacity"), 1.0, 0.5, 1.5);
                breath.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(0.45, 0.0, 0.55, 1.0)));
                breath.setAutoreverses(true);
                breath.setRepeatCount(f32::INFINITY);
                add(layer, &breath, ns_string!("breath"));
            } else {
                layer.removeAnimationForKey(ns_string!("breath"));
            }
        }
    }
}

struct Follow {
    window: u32,
    app: String,
    radius: f64,
    bounds: Option<(f64, f64, f64, f64)>,
    looked: Instant,
}

#[allow(clippy::struct_excessive_bools)]
struct Stage {
    main: MainThreadMarker,
    glass: Board,
    pill: Board,
    card: Option<(u64, Board)>,
    shade: Shade,
    rings: Retained<CALayer>,
    pointer: Pointer,
    name: String,
    follow: Option<Follow>,
    waiting: VecDeque<(f64, f64, bool)>,
    running: bool,
    paused: bool,
    since: Instant,
    shown: bool,
    fading: Option<Instant>,
    calm: bool,
}

impl Stage {
    fn new(main: MainThreadMarker) -> Stage {
        let glass = Board::new(main, false);
        let shade = Shade::new();
        let rings = CALayer::new();
        let pointer = Pointer::new();
        for layer in [&shade.all, &rings, &pointer.layer] {
            glass.root.addSublayer(layer);
        }
        let calm: bool = unsafe { msg_send![&*NSWorkspace::sharedWorkspace(), accessibilityDisplayShouldReduceMotion] };
        let stage = Stage {
            main,
            glass,
            pill: Board::new(main, true),
            card: None,
            shade,
            rings,
            pointer,
            name: "Agent".to_owned(),
            follow: None,
            waiting: VecDeque::new(),
            running: false,
            paused: false,
            since: Instant::now(),
            shown: false,
            fading: None,
            calm,
        };
        stage.pointer.name(&stage.name);
        stage
    }

    fn awake(&self) -> bool {
        self.shown || self.fading.is_some() || !self.waiting.is_empty()
    }

    fn take(&mut self, cue: Cue) {
        match cue {
            Cue::Name(name) => {
                let short: String = name.chars().take(NAME_AT_MOST).collect();
                let short = if short.len() < name.len() { format!("{}…", short.trim_end()) } else { short };
                if short != self.name {
                    self.name = short;
                    still(|| self.pointer.name(&self.name));
                    self.draw_pill();
                }
            }
            Cue::Window { id, app } => {
                self.waiting.clear();
                self.pointer.at = None;
                still(|| self.pointer.layer.setOpacity(0.0));
                let looked = Instant::now().checked_sub(LOOKS).unwrap_or_else(Instant::now);
                self.follow = Some(Follow { window: id, app, radius: ROUND, bounds: None, looked });
                self.draw_pill();
                self.begin();
            }
            Cue::Round(window, radius) => {
                if let Some(follow) = self.follow.as_mut().filter(|follow| follow.window == window) {
                    follow.radius = radius;
                    follow.bounds = None;
                }
            }
            Cue::Point { x, y, press } => {
                self.waiting.push_back((x, y, press));
                while self.waiting.len() > 12 {
                    self.waiting.pop_front();
                }
                self.begin();
            }
            Cue::Run(on) => {
                self.running = on;
                self.since = Instant::now();
                self.shade.breathe(on && !self.calm && !self.paused);
                if on && self.follow.is_some() {
                    self.begin();
                }
            }
            Cue::Rest => {
                if !self.running {
                    self.end();
                }
            }
            Cue::Paused(on) => {
                if self.paused != on {
                    self.paused = on;
                    self.shade.breathe(self.running && !on && !self.calm);
                    self.draw_pill();
                }
            }
            Cue::Ask { id, app, bundle } => self.ask(id, &app, &bundle),
            Cue::Asked(id) => {
                if self.card.as_ref().is_some_and(|(own, _)| *own == id)
                    && let Some((_, card)) = self.card.take()
                {
                    card.panel.orderOut(None);
                }
            }
        }
    }

    fn begin(&mut self) {
        self.since = Instant::now();
        self.fading = None;
        if !self.shown {
            self.shown = true;
            if let Some(follow) = &mut self.follow {
                follow.bounds = None;
            }
        }
    }

    fn end(&mut self) {
        if self.shown {
            self.shown = false;
            self.fading = Some(Instant::now());
            self.waiting.clear();
        }
    }

    fn screen(&self) -> f64 {
        NSScreen::screens(self.main).firstObject().map_or(0.0, |first| first.frame().size.height)
    }

    #[allow(clippy::many_single_char_names)]
    fn tick(&mut self) {
        if let Some(started) = self.fading {
            let gone = started.elapsed().as_secs_f64() / FADES.as_secs_f64();
            self.glass.fade((1.0 - gone).max(0.0));
            self.pill.fade((1.0 - gone).max(0.0));
            if gone >= 1.0 {
                self.fading = None;
                self.pointer.at = None;
                still(|| self.pointer.layer.setOpacity(0.0));
                self.glass.panel.orderOut(None);
                self.pill.panel.orderOut(None);
            }
            return;
        }
        if !self.shown {
            return;
        }
        if !self.running && !self.paused && self.waiting.is_empty() && self.since.elapsed() > LINGERS {
            self.end();
            return;
        }
        let screen = self.screen();
        let Some(follow) = &mut self.follow else { return };
        let due = follow.looked.elapsed() >= LOOKS;
        let bounds = window_bounds_by_id(follow.window).map(|at| (at.x, at.y, at.width, at.height));
        let seen = bounds.is_some()
            && (!due || platform_macos::windows::window_on_current_space_by_id(follow.window) != Some(false));
        let Some((x, y, w, h)) = bounds.filter(|_| seen) else {
            if due {
                follow.looked = Instant::now();
                self.glass.panel.orderOut(None);
                self.pill.panel.orderOut(None);
            }
            return;
        };
        let fresh = follow.bounds.is_none();
        if follow.bounds != Some((x, y, w, h)) {
            let resized = follow.bounds.is_none_or(|(_, _, was_w, was_h)| (was_w, was_h) != (w, h));
            follow.bounds = Some((x, y, w, h));
            let size = CGSize::new(w, h);
            still(|| {
                self.glass.place(x - EDGE, y - EDGE, CGSize::new(w + 2.0 * EDGE, h + 2.0 * EDGE), screen);
                if resized {
                    self.shade.fit(size, follow.radius);
                }
                let own = self.pill.size.get();
                let top = if y > PILL + 34.0 { y - PILL - 7.0 } else { y + 8.0 };
                self.pill.place(x + (w - own.width) / 2.0, top - EDGE, own, screen);
            });
        }
        if fresh || due {
            follow.looked = Instant::now();
            self.glass.above(follow.window);
            self.pill.above(follow.window);
        }
        let shown = (self.glass.panel.alphaValue() + if self.calm { 1.0 } else { 0.09 }).min(1.0);
        self.glass.fade(if self.paused { shown.min(0.55) } else { shown });
        self.pill.fade(shown);
        if Instant::now() >= self.pointer.until
            && let Some((x, y, press)) = self.waiting.pop_front()
        {
            let left = self.waiting.len();
            self.pointer.glide(CGPoint::new(x + EDGE, y + EDGE), left, self.calm);
            if press {
                let after = self.pointer.until.saturating_duration_since(Instant::now()).as_secs_f64();
                self.pointer.press(&self.rings, after * 0.85);
                if left == 0 {
                    self.pointer.until += Duration::from_millis(90);
                }
            }
        }
    }

    fn draw_pill(&mut self) {
        let app = self.follow.as_ref().map(|follow| follow.app.clone()).unwrap_or_default();
        still(|| {
            self.pill.clear();
            let first = if self.paused { "Paused".to_owned() } else { self.name.clone() };
            let rest = if self.paused { format!("{app} is yours") } else { format!("in {app}") };
            let (name, name_size) = letters(&first, 12.0, Weight::Semibold, &white(1.0), 190.0, false);
            let (place, place_size) = letters(&rest, 12.0, Weight::Regular, &white(0.62), 150.0, false);
            let slab = self.pill.slab(CGSize::new(10.0, PILL), PILL / 2.0);
            let mut x = 13.0;
            let mark = CAShapeLayer::new();
            mark.setPath(Some(&arrow()));
            let tone = if self.paused { white(0.5) } else { color(CORAL, 1.0) };
            mark.setFillColor(Some(&tone));
            mark.setPosition(CGPoint::new(x, 10.0));
            mark.setTransform(objc2_quartz_core::CATransform3D::new_scale(0.58, 0.58, 1.0));
            slab.addSublayer(&mark);
            x += 19.0;
            let middle = |height: f64| ((PILL - height) / 2.0).round();
            name.setPosition(CGPoint::new(x, middle(name_size.height)));
            slab.addSublayer(&name);
            x += name_size.width + 4.0;
            place.setPosition(CGPoint::new(x, middle(place_size.height)));
            slab.addSublayer(&place);
            x += place_size.width + 12.0;
            if self.paused {
                x += self.pill.button(&slab, "Give back", x, 4.0, PILL - 8.0, false, false, Do::Resume) + 5.0;
            }
            x += self.pill.button(&slab, "Stop", x, 4.0, PILL - 8.0, true, true, Do::Stop) + 4.0;
            slab.setFrame(rect(EDGE, EDGE, x, PILL));
            self.pill.size.set(CGSize::new(x + 2.0 * EDGE, PILL + 2.0 * EDGE));
        });
        if let Some(follow) = &mut self.follow {
            follow.bounds = None;
        }
    }

    fn ask(&mut self, id: u64, app: &str, bundle: &str) {
        if let Some((_, old)) = self.card.take() {
            old.panel.orderOut(None);
        }
        let card = Board::new(self.main, true);
        let inside = CARD - 44.0 - 18.0 * 2.0 - 14.0;
        let mut height = 0.0;
        still(|| {
            let slab = card.slab(CGSize::new(CARD, 100.0), 20.0);
            let space = NSWorkspace::sharedWorkspace();
            if let Some(at) = space
                .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
                .and_then(|address| address.path())
            {
                let icon = space.iconForFile(&at);
                icon.setSize(NSSize::new(88.0, 88.0));
                let picture = CALayer::new();
                picture.setFrame(rect(18.0, 18.0, 44.0, 44.0));
                picture.setContentsScale(2.0);
                unsafe { picture.setContents(Some(&icon)) };
                slab.addSublayer(&picture);
            }
            let title = format!("Let {} use {app}?", self.name);
            let about = format!(
                "It reads {app}’s windows and works them behind what you’re doing. Your pointer and keyboard stay yours, and you can stop it any time."
            );
            let (title, title_size) = letters(&title, 14.0, Weight::Semibold, &white(1.0), inside, true);
            let (about, about_size) = letters(&about, 12.0, Weight::Regular, &white(0.66), inside, true);
            title.setPosition(CGPoint::new(76.0, 18.0));
            about.setPosition(CGPoint::new(76.0, 18.0 + title_size.height + 5.0));
            slab.addSublayer(&title);
            slab.addSublayer(&about);
            let row = 18.0 + title_size.height + 5.0 + about_size.height + 16.0;
            let mut x = 76.0;
            for (words, strong, answer) in
                [("Always", true, "always"), ("For an hour", false, "hour"), ("Don’t allow", false, "no")]
            {
                x += card.button(&slab, words, x, row, 28.0, strong, false, Do::Answer(id, answer)) + 7.0;
            }
            height = row + 28.0 + 18.0;
            slab.setFrame(rect(EDGE, EDGE, CARD, height));
        });
        let size = CGSize::new(CARD + 2.0 * EDGE, height + 2.0 * EDGE);
        let Some(screen) = NSScreen::mainScreen(self.main).or_else(|| NSScreen::screens(self.main).firstObject())
        else {
            return;
        };
        let (whole, usable): (NSRect, NSRect) = (screen.frame(), screen.visibleFrame());
        let top = self.screen() - (usable.origin.y + usable.size.height) + 14.0 - EDGE;
        card.place(whole.origin.x + (whole.size.width - size.width) / 2.0, top, size, self.screen());
        card.panel.setLevel(NSStatusWindowLevel);
        card.panel.setAlphaValue(1.0);
        card.panel.orderFrontRegardless();
        if !self.calm {
            let drop = from_to(ns_string!("transform.translation.y"), -18.0, 0.0, 0.34);
            add(&card.root, &drop, ns_string!("drop"));
            add(&card.root, &from_to(ns_string!("opacity"), 0.0, 1.0, 0.2), ns_string!("come"));
        }
        self.card = Some((id, card));
    }
}
