use std::ffi::c_void;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::attributed_string::{CFAttributedStringGetString, CFAttributedStringGetTypeID};
use core_foundation::base::{CFGetTypeID, CFRelease, CFRetain, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use platform_macos::ax::bindings as raw;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCopyMultipleAttributeValues(
        element: raw::AXUIElementRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> raw::AXError;
    fn AXValueGetTypeID() -> usize;
}

const GONE: [raw::AXError; 2] = [raw::kAXErrorInvalidUIElement, raw::kAXErrorCannotComplete];

pub struct Element(raw::AXUIElementRef);

unsafe impl Send for Element {}
unsafe impl Sync for Element {}

impl Drop for Element {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0 as CFTypeRef) }
    }
}

impl Clone for Element {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.0 as CFTypeRef) };
        Element(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Default)]
pub struct Read {
    pub role: String,
    pub subrole: String,
    pub title: String,
    pub about: String,
    pub value: Option<String>,
    pub hint: String,
    pub enabled: bool,
    pub selected: bool,
    pub expanded: Option<bool>,
    pub frame: Option<Frame>,
    pub children: Vec<Element>,
}

const ATTRIBUTES: [&str; 12] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXPlaceholderValue",
    "AXEnabled",
    "AXSelected",
    "AXExpanded",
    "AXPosition",
    "AXSize",
    "AXChildren",
];

thread_local! {
    static NAMES: CFArray<CFString> = CFArray::from_CFTypes(&ATTRIBUTES.map(CFString::new));
}

fn words(value: &CFType) -> Option<String> {
    if let Some(text) = value.downcast::<CFString>() {
        return Some(text.to_string());
    }
    if let Some(flag) = value.downcast::<CFBoolean>() {
        return Some(if bool::from(flag) { "1" } else { "0" }.to_owned());
    }
    if let Some(number) = value.downcast::<CFNumber>() {
        return number.to_i64().map(|whole| whole.to_string()).or_else(|| number.to_f64().map(|part| part.to_string()));
    }
    if let Some(url) = value.downcast::<CFURL>() {
        return Some(url.get_string().to_string());
    }
    if value.type_of() == unsafe { CFAttributedStringGetTypeID() } {
        let text = unsafe { CFAttributedStringGetString(value.as_CFTypeRef().cast()) };
        return (!text.is_null()).then(|| unsafe { CFString::wrap_under_get_rule(text) }.to_string());
    }
    None
}

fn pair(value: &CFType, kind: raw::AXValueType) -> Option<(f64, f64)> {
    if value.type_of() != unsafe { AXValueGetTypeID() } {
        return None;
    }
    let mut out = [0.0_f64; 2];
    let read = unsafe {
        raw::AXValueGetValue(value.as_CFTypeRef() as raw::AXValueRef, kind, out.as_mut_ptr().cast::<c_void>())
    };
    (read && out.iter().all(|each| each.is_finite())).then_some((out[0], out[1]))
}

fn elements(value: &CFType) -> Vec<Element> {
    let Some(list) = value.downcast::<CFArray>() else { return Vec::new() };
    list.iter().filter_map(|each| Element::from_ref(*each)).collect()
}

impl Element {
    fn from_ref(value: CFTypeRef) -> Option<Element> {
        if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { raw::AXUIElementGetTypeID() } {
            return None;
        }
        unsafe { CFRetain(value) };
        Some(Element(value as raw::AXUIElementRef))
    }

    pub fn app(pid: i32) -> Element {
        let element = Element(unsafe { raw::AXUIElementCreateApplication(pid) });
        unsafe { raw::AXUIElementSetMessagingTimeout(element.0, 3.0) };
        element
    }

    pub fn pointer(&self) -> usize {
        self.0 as usize
    }

    pub fn read(&self) -> Result<Read, bool> {
        let mut values: CFArrayRef = std::ptr::null();
        let error = NAMES.with(|names| unsafe {
            AXUIElementCopyMultipleAttributeValues(self.0, names.as_concrete_TypeRef(), 0, &raw mut values)
        });
        if error != raw::kAXErrorSuccess || values.is_null() {
            return Err(GONE.contains(&error));
        }
        let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(values) };
        let at = |index: usize| values.get(isize::try_from(index).unwrap_or(0)).map(|value| (*value).clone());
        let text = |index: usize| at(index).as_ref().and_then(words);
        let flag = |index: usize| text(index).map(|value| value == "1");
        let place = at(9).as_ref().and_then(|value| pair(value, raw::kAXValueCGPointType));
        let size = at(10).as_ref().and_then(|value| pair(value, raw::kAXValueCGSizeType));
        let role = text(0).unwrap_or_default();
        if role.is_empty() {
            return Err(true);
        }
        Ok(Read {
            role,
            subrole: text(1).unwrap_or_default(),
            title: text(2).unwrap_or_default(),
            about: text(3).unwrap_or_default(),
            value: text(4),
            hint: text(5).unwrap_or_default(),
            enabled: flag(6).unwrap_or(true),
            selected: flag(7).unwrap_or(false),
            expanded: flag(8),
            frame: place.zip(size).map(|((x, y), (w, h))| Frame { x, y, w, h }),
            children: at(11).as_ref().map(elements).unwrap_or_default(),
        })
    }

    fn copy(&self, name: &str) -> Option<CFType> {
        let mut value: CFTypeRef = std::ptr::null();
        let name = CFString::new(name);
        let error = unsafe { raw::AXUIElementCopyAttributeValue(self.0, name.as_concrete_TypeRef(), &raw mut value) };
        (error == raw::kAXErrorSuccess && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.copy(name).as_ref().and_then(words)
    }

    pub fn one(&self, name: &str) -> Option<Element> {
        self.copy(name).and_then(|value| Element::from_ref(value.as_CFTypeRef()))
    }

    pub fn many(&self, name: &str) -> Vec<Element> {
        self.copy(name).as_ref().map(elements).unwrap_or_default()
    }

    pub fn window(&self) -> Option<u32> {
        unsafe { raw::ax_get_window_id(self.0) }
    }

    pub fn actions(&self) -> Vec<String> {
        let mut names: CFArrayRef = std::ptr::null();
        let error = unsafe { raw::AXUIElementCopyActionNames(self.0, &raw mut names) };
        if error != raw::kAXErrorSuccess || names.is_null() {
            return Vec::new();
        }
        let names: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(names) };
        names.iter().filter_map(|name| words(&name)).collect()
    }

    pub fn act(&self, action: &str) -> Result<(), raw::AXError> {
        let action = CFString::new(action);
        match unsafe { raw::AXUIElementPerformAction(self.0, action.as_concrete_TypeRef()) } {
            raw::kAXErrorSuccess | raw::kAXErrorCannotComplete => Ok(()),
            error => Err(error),
        }
    }

    pub fn can_set(&self, name: &str) -> bool {
        let name = CFString::new(name);
        let mut can = 0_u8;
        let error =
            unsafe { raw::AXUIElementIsAttributeSettable(self.0, name.as_concrete_TypeRef(), (&raw mut can).cast()) };
        error == raw::kAXErrorSuccess && can != 0
    }

    fn set(&self, name: &str, value: CFTypeRef) -> bool {
        let name: CFString = CFString::new(name);
        let name: CFStringRef = name.as_concrete_TypeRef();
        unsafe { raw::AXUIElementSetAttributeValue(self.0, name, value) == raw::kAXErrorSuccess }
    }

    pub fn select(&self, start: usize, length: usize) -> bool {
        let range = [start, length];
        let value = unsafe { raw::AXValueCreate(raw::kAXValueCFRangeType, range.as_ptr().cast::<c_void>()) };
        if value.is_null() {
            return false;
        }
        let set = self.set("AXSelectedTextRange", value as CFTypeRef);
        unsafe { CFRelease(value as CFTypeRef) };
        set
    }

    pub fn set_text(&self, name: &str, value: &str) -> bool {
        self.set(name, CFString::new(value).as_CFTypeRef())
    }

    pub fn set_flag(&self, name: &str, value: bool) -> bool {
        self.set(name, CFBoolean::from(value).as_CFTypeRef())
    }

    pub fn set_number(&self, name: &str, value: f64) -> bool {
        self.set(name, CFNumber::from(value).as_CFTypeRef())
    }
}
