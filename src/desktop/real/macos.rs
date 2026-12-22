//! macOS: windows from Core Graphics, everything about controls from the accessibility API.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use enigo::{Enigo, Keyboard};
use image::RgbaImage;
use objc2_app_kit::{NSApplicationActivationOptions, NSEvent, NSRunningApplication, NSWorkspace};
use objc2_application_services::{
    AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions, AXUIElement, AXValue, AXValueType,
    kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFNumber, CFOptionFlags, CFRetained, CFRunLoop,
    CFString, CFType, CFUserNotification, CGPoint, CGRect, CGSize, ConcreteType,
    kCFRunLoopDefaultMode, kCFUserNotificationAlertHeaderKey, kCFUserNotificationAlertMessageKey,
    kCFUserNotificationAlertTopMostKey, kCFUserNotificationAlternateButtonTitleKey,
    kCFUserNotificationAlternateResponse, kCFUserNotificationCancelResponse,
    kCFUserNotificationCautionAlertLevel, kCFUserNotificationDefaultButtonTitleKey,
};
use objc2_core_graphics::{
    CGEvent, CGPreflightScreenCaptureAccess, CGRectMakeWithDictionaryRepresentation,
    CGRequestScreenCaptureAccess, CGSessionCopyCurrentDictionary, CGWindowListCopyWindowInfo,
    CGWindowListOption, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName,
    kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
};
use objc2_foundation::{NSBundle, NSFileManager, NSString};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::ask::{Answer, Dialog};
use crate::policy::Role;

/// How long an app may take to answer one accessibility question, and all of them together.
const ONE_QUESTION: f32 = 0.2;
const ALL_QUESTIONS: Duration = Duration::from_millis(500);

pub struct Os {
    /// Apps already asked to describe their controls.
    described: RefCell<HashSet<u32>>,
}

pub fn captures_freely() -> bool {
    true
}

/// How long a picture may take, with the pictures of other Soils before it.
const PICTURE: Duration = Duration::from_secs(6);

/// A picture of a display, taken by a Soil that ends right after it.
///
/// macOS (27.3) blocks both when two running copies of one program have taken pictures: each further one takes 30
/// seconds, until one of the two ends. Two Soils are normal, one for each session of an app. So none of them may be the
/// one that takes pictures.
pub fn picture(display: u32) -> Res<RgbaImage> {
    let failed = |why: &dyn std::fmt::Display| format!("can't take a screenshot: {why}");
    let program = std::env::current_exe().map_err(|e| failed(&e))?;
    let mut child = Command::new(program)
        .args(["picture", &display.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(&e))?;
    let (send, received) = mpsc::channel();
    let (out, err) = (child.stdout.take(), child.stderr.take());
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let mut complaint = String::new();
        let read = out.map(|mut o| o.read_to_end(&mut data));
        let _ = err.map(|mut e| e.read_to_string(&mut complaint));
        let _ = send.send((read.is_some_and(|r| r.is_ok()), data, complaint));
    });
    let answer = received.recv_timeout(PICTURE);
    if answer.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    match answer {
        Ok((true, data, complaint)) => unpack(data).ok_or_else(|| failed(&complaint.trim())),
        Ok(_) => Err(failed(&"it was cut off")),
        Err(_) => Err(failed(
            &"macOS didn't deliver it in time. Try again in a moment",
        )),
    }
}

/// The other side of [`picture`]: takes it, writes it to stdout and gives the exit code.
pub fn send_picture(display: u32) -> i32 {
    let send = || -> Res<()> {
        // Held until this process has ended, so no two of them are ever connected to macOS at once.
        let line = lock_file().and_then(|path| {
            let path = path.with_file_name("picture.lock");
            open_lock(&path).map_err(|e| format!("{}: {e}", path.display()))
        })?;
        line.lock().map_err(|e| e.to_string())?;
        std::mem::forget(line);
        let monitor = xcap::Monitor::all()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|m| m.id().is_ok_and(|id| id == display))
            .ok_or("that display was disconnected")?;
        let image = monitor.capture_image().map_err(|e| e.to_string())?;
        let mut out = std::io::stdout().lock();
        out.write_all(&image.width().to_le_bytes())
            .and_then(|()| out.write_all(&image.height().to_le_bytes()))
            .and_then(|()| out.write_all(image.as_raw()))
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())
    };
    match send() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn unpack(mut data: Vec<u8>) -> Option<RgbaImage> {
    let number = |from: usize| {
        Some(u32::from_le_bytes(
            data.get(from..from + 4)?.try_into().ok()?,
        ))
    };
    let (width, height) = (number(0)?, number(4)?);
    data.drain(..8);
    // `from_raw` accepts more than enough.
    let size = u64::from(width) * u64::from(height) * 4;
    (data.len() as u64 == size).then(|| RgbaImage::from_raw(width, height, data))?
}

pub fn pointer() -> Option<Point> {
    let event = CGEvent::new(None)?;
    let at = CGEvent::location(Some(&event));
    Some(Point::new(at.x, at.y))
}

pub fn double_click_time() -> Duration {
    Duration::try_from_secs_f64(NSEvent::doubleClickInterval())
        .unwrap_or(Duration::from_millis(500))
}

type Dict = CFDictionary<CFString, CFType>;

fn read<T: ConcreteType>(dict: &Dict, key: &CFString) -> Option<CFRetained<T>> {
    dict.get(key)?.downcast().ok()
}

fn number(dict: &Dict, key: &CFString) -> Option<i64> {
    read::<CFNumber>(dict, key)?.as_i64()
}

/// A window with its layer: 0 for ordinary ones, more for menus, the Dock and the like.
struct Listed {
    window: Window,
    layer: i64,
}

impl Os {
    pub fn new() -> Self {
        unsafe {
            // On the system-wide element, this is the limit for every question of this process.
            AXUIElement::new_system_wide().set_messaging_timeout(ONE_QUESTION);
        }
        Self {
            described: RefCell::default(),
        }
    }

    /// Let macOS tell this process about new displays and app switches.
    pub fn pump(&mut self) {
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.0, true);
    }

    pub fn status(&self) -> Status {
        let session = CGSessionCopyCurrentDictionary();
        let locked = session.as_ref().is_none_or(|s| {
            // SAFETY: the session dictionary has string keys.
            let s = unsafe { s.cast_unchecked::<CFString, CFType>() };
            let flag = CFString::from_static_str("CGSSessionScreenIsLocked");
            read::<CFBoolean>(s, &flag).is_some_and(|b| b.as_bool())
        });
        Status {
            screen_recording: Some(CGPreflightScreenCaptureAccess()),
            accessibility: Some(unsafe { AXIsProcessTrusted() }),
            locked,
            limits: match session {
                Some(_) => Vec::new(),
                None => vec![
                    "There is no desktop session, so nothing can be seen or controlled.".into(),
                ],
            },
        }
    }

    pub fn request_permissions(&self) {
        if !CGPreflightScreenCaptureAccess() {
            CGRequestScreenCaptureAccess();
        }
        if !unsafe { AXIsProcessTrusted() } {
            let options = CFDictionary::<CFString, CFBoolean>::from_slices(
                &[unsafe { kAXTrustedCheckOptionPrompt }],
                &[CFBoolean::new(true)],
            );
            unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
        }
    }

    /// Everything on screen, front to back.
    fn on_screen(&self) -> Res<Vec<Listed>> {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let list = CGWindowListCopyWindowInfo(options, 0).ok_or("macOS didn't list the windows")?;
        // SAFETY: documented as an array of dictionaries with string keys.
        let list = unsafe { list.cast_unchecked::<Dict>() };
        let front = front_pid();
        let mut apps: Vec<(u32, App)> = Vec::new();
        let mut focused_seen = false;
        let mut all = Vec::new();
        for dict in list.iter() {
            let dict = &*dict;
            let (Some(id), Some(pid), Some(layer)) = (
                number(dict, unsafe { kCGWindowNumber }),
                number(dict, unsafe { kCGWindowOwnerPID }),
                number(dict, unsafe { kCGWindowLayer }),
            ) else {
                continue;
            };
            let mut bounds = CGRect::default();
            let known =
                read::<CFDictionary>(dict, unsafe { kCGWindowBounds }).is_some_and(|b| unsafe {
                    CGRectMakeWithDictionaryRepresentation(Some(&b), &mut bounds)
                });
            let alpha = read::<CFNumber>(dict, unsafe { kCGWindowAlpha }).and_then(|n| n.as_f64());
            if !known || alpha == Some(0.0) || bounds.size.width < 2.0 || bounds.size.height < 2.0 {
                continue;
            }
            let pid = pid as u32;
            let text = |key| read::<CFString>(dict, key).map(|s| s.to_string());
            let owner = text(unsafe { kCGWindowOwnerName }).unwrap_or_default();
            if owner == "Window Server" {
                continue;
            }
            let app = match apps.iter().find(|(p, _)| *p == pid) {
                Some((_, app)) => app.clone(),
                None => {
                    let app = app_of(pid, owner);
                    apps.push((pid, app.clone()));
                    app
                }
            };
            let focused = layer == 0 && front == Some(pid) && !focused_seen;
            focused_seen |= focused;
            all.push(Listed {
                window: Window {
                    id: id as u64,
                    pid,
                    app,
                    title: text(unsafe { kCGWindowName }).unwrap_or_default(),
                    area: Rect::new(
                        bounds.origin.x,
                        bounds.origin.y,
                        bounds.size.width,
                        bounds.size.height,
                    ),
                    focused,
                },
                layer,
            });
        }
        Ok(all)
    }

    pub fn windows(&self) -> Res<Vec<Window>> {
        // Above layer 19 come the Dock, the menu bar, menus and overlays.
        Ok(self
            .on_screen()?
            .into_iter()
            .filter(|l| (0..20).contains(&l.layer))
            .map(|l| l.window)
            .collect())
    }

    pub fn target_at(&self, point: Point) -> Target {
        let all = self.on_screen().unwrap_or_default();
        let until = Instant::now() + ALL_QUESTIONS;
        let system = Ax(unsafe { AXUIElement::new_system_wide() });
        let mut hit = system.at(point);
        // An app that never described its controls does so from now on.
        if let Some(pid) = hit.as_ref().and_then(Ax::pid)
            && self.ask_to_describe(pid)
        {
            hit = system.at(point);
        }
        let pid = hit.as_ref().and_then(Ax::pid);
        let window = all
            .into_iter()
            .find(|l| l.window.area.contains(point) && pid.is_none_or(|p| p == l.window.pid))
            .map(|l| l.window);
        Target {
            app: match (&window, pid) {
                (Some(w), _) => Some(w.app.clone()),
                (None, Some(pid)) => Some(app_of(pid, String::new())),
                (None, None) => None,
            },
            window,
            element: hit.and_then(|e| e.describe(until)),
            default_button: None,
        }
    }

    pub fn focused(&self) -> Target {
        let Some(pid) = front_pid() else {
            return Target::default();
        };
        self.ask_to_describe(pid);
        let mut all = self.on_screen().unwrap_or_default();
        all.retain(|l| l.window.pid == pid);
        let window = all
            .iter()
            .find(|l| l.window.focused)
            .or(all.first())
            .map(|l| l.window.clone());
        let until = Instant::now() + ALL_QUESTIONS;
        let app = Ax(unsafe { AXUIElement::new_application(pid as i32) });
        let element = app.element("AXFocusedUIElement");
        // The dialog the focus is in, else the window.
        let default_button = element
            .as_ref()
            .and_then(|e| e.element("AXTopLevelUIElement"))
            .and_then(|w| w.element("AXDefaultButton"))
            .or_else(|| app.element("AXFocusedWindow")?.element("AXDefaultButton"))
            .and_then(|b| b.label(Role::Control, until));
        let mut described = element.and_then(|e| e.describe(until));
        if described.is_none() && unsafe { IsSecureEventInputEnabled() } != 0 {
            // The app doesn't say what has the focus, but macOS says a password field is in use.
            described = Some(Element {
                secure: true,
                ..Element::default()
            });
        }
        Target {
            app: Some(match &window {
                Some(w) => w.app.clone(),
                None => app_of(pid, String::new()),
            }),
            window,
            element: described,
            default_button,
        }
    }

    /// Browsers and Electron apps describe their pages only once an assistive app asks. True when that was just now.
    fn ask_to_describe(&self, pid: u32) -> bool {
        if !self.described.borrow_mut().insert(pid) {
            return false;
        }
        let app = Ax(unsafe { AXUIElement::new_application(pid as i32) });
        if !app.set("AXManualAccessibility", CFBoolean::new(true)) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
        true
    }

    pub fn bring_to_front(&self, window: &Window) -> Res<()> {
        let app = Ax(unsafe { AXUIElement::new_application(window.pid as i32) });
        let fronted = app.set("AXFrontmost", CFBoolean::new(true));
        if !fronted {
            let running =
                NSRunningApplication::runningApplicationWithProcessIdentifier(window.pid as i32)
                    .ok_or_else(|| format!("{} isn't running any more", window.app.name))?;
            running.activateWithOptions(NSApplicationActivationOptions::empty());
        }
        let same = |w: &Ax| w.area().is_some_and(|a| a == window.area);
        if let Some(w) = app.elements("AXWindows").into_iter().find(same) {
            w.set("AXMain", CFBoolean::new(true));
            unsafe { w.0.perform_action(&CFString::from_static_str("AXRaise")) };
        }
        Ok(())
    }

    /// Press or release the key that types `c`, with Shift when the character needs it.
    pub fn char_key(&self, input: &mut Enigo, c: char, down: bool) -> Res<()> {
        let (code, shift) = layout::find(c).ok_or_else(|| {
            format!("no key types \"{c}\" on the current keyboard layout. Use type_text for text.")
        })?;
        let step =
            |input: &mut Enigo, code| input.raw(code, press(down)).map_err(failed("the key"));
        let held = input.held().1.contains(&layout::SHIFT);
        if down {
            if shift && !held {
                step(input, layout::SHIFT)?;
            }
            step(input, code)
        } else {
            step(input, code)?;
            if shift && held {
                step(input, layout::SHIFT)?;
            }
            Ok(())
        }
    }
}

/// The process whose window has the focus.
fn front_pid() -> Option<u32> {
    let system = Ax(unsafe { AXUIElement::new_system_wide() });
    system
        .element("AXFocusedApplication")
        .and_then(|a| a.pid())
        .or_else(|| {
            let front = NSWorkspace::sharedWorkspace().frontmostApplication()?;
            u32::try_from(front.processIdentifier()).ok()
        })
}

fn app_of(pid: u32, owner: String) -> App {
    let running = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32);
    let name = running.as_ref().and_then(|r| r.localizedName());
    let id = running.as_ref().and_then(|r| r.bundleIdentifier());
    let name = name.map(|n| n.to_string()).unwrap_or(owner);
    App {
        id: id.map_or_else(|| name.clone(), |i| i.to_string()),
        name,
    }
}

/// An accessibility element. Questions an app doesn't answer read as "nothing there".
struct Ax(CFRetained<AXUIElement>);

impl Ax {
    fn at(&self, point: Point) -> Option<Ax> {
        let mut found: *const AXUIElement = std::ptr::null();
        let error = unsafe {
            self.0.copy_element_at_position(
                point.x as f32,
                point.y as f32,
                NonNull::from(&mut found),
            )
        };
        let found = NonNull::new(found.cast_mut())?;
        // SAFETY: "copy" hands over a reference.
        let found = unsafe { CFRetained::from_raw(found) };
        (error == AXError::Success).then_some(Ax(found))
    }

    fn pid(&self) -> Option<u32> {
        let mut pid = 0;
        let error = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (error == AXError::Success && pid > 0).then_some(pid as u32)
    }

    fn get<T: ConcreteType>(&self, name: &str) -> Option<CFRetained<T>> {
        let mut value: *const CFType = std::ptr::null();
        let error = unsafe {
            self.0
                .copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value))
        };
        let value = NonNull::new(value.cast_mut())?;
        // SAFETY: "copy" hands over a reference.
        let value = unsafe { CFRetained::from_raw(value) };
        (error == AXError::Success).then(|| value.downcast().ok())?
    }

    fn set(&self, name: &str, value: &CFType) -> bool {
        unsafe { self.0.set_attribute_value(&CFString::from_str(name), value) == AXError::Success }
    }

    fn string(&self, name: &str) -> Option<String> {
        let text = self.get::<CFString>(name)?.to_string();
        (!text.trim().is_empty()).then_some(text)
    }

    fn element(&self, name: &str) -> Option<Ax> {
        self.get::<AXUIElement>(name).map(Ax)
    }

    fn elements(&self, name: &str) -> Vec<Ax> {
        let Some(list) = self.get::<CFArray>(name) else {
            return Vec::new();
        };
        // SAFETY: every array this is used for holds CF objects.
        let list = unsafe { list.cast_unchecked::<CFType>() };
        list.iter()
            .filter_map(|e| e.downcast::<AXUIElement>().ok())
            .map(Ax)
            .collect()
    }

    fn area(&self) -> Option<Rect> {
        let (mut at, mut size) = (CGPoint::default(), CGSize::default());
        let position = self.get::<AXValue>("AXPosition")?;
        let extent = self.get::<AXValue>("AXSize")?;
        let read = unsafe {
            position.value(AXValueType::CGPoint, NonNull::from(&mut at).cast())
                && extent.value(AXValueType::CGSize, NonNull::from(&mut size).cast())
        };
        read.then(|| Rect::new(at.x, at.y, size.width, size.height))
    }

    /// What this is to a person: the button around an icon, the link around a word.
    fn describe(self, until: Instant) -> Option<Element> {
        let own_label = self.label(Role::Unknown, until);
        let mut at = Some(self);
        for _ in 0..6 {
            let Some(e) = at.take_if(|_| Instant::now() < until) else {
                break;
            };
            let kind = e.string("AXRole")?;
            let subrole = e.string("AXSubrole").unwrap_or_default();
            match kind.as_str() {
                "AXButton"
                | "AXLink"
                | "AXMenuItem"
                | "AXMenuBarItem"
                | "AXCheckBox"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXMenuButton"
                | "AXDisclosureTriangle"
                | "AXDockItem" => {
                    return Some(Element {
                        role: Role::Control,
                        label: e
                            .label(Role::Control, until)
                            .or(own_label)
                            .unwrap_or_default(),
                        secure: false,
                    });
                }
                "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSecureTextField" => {
                    return Some(Element {
                        role: Role::Text,
                        label: e.label(Role::Text, until).unwrap_or_default(),
                        secure: kind == "AXSecureTextField" || subrole == "AXSecureTextField",
                    });
                }
                "AXWindow" | "AXSheet" | "AXApplication" | "AXWebArea" | "AXScrollArea" => break,
                _ => at = e.element("AXParent"),
            }
        }
        Some(Element {
            role: Role::Unknown,
            label: own_label.unwrap_or_default(),
            secure: false,
        })
    }

    fn label(&self, role: Role, until: Instant) -> Option<String> {
        let names: &[&str] = match role {
            // Never the value: that is what the user wrote.
            Role::Text => &["AXTitle", "AXDescription", "AXPlaceholderValue"],
            _ => &["AXTitle", "AXDescription", "AXValue", "AXHelp"],
        };
        let own = names
            .iter()
            .take_while(|_| Instant::now() < until)
            .find_map(|n| self.string(n));
        if own.is_some() || role != Role::Control {
            return own;
        }
        // A button without a name of its own usually wraps a text.
        self.elements("AXChildren")
            .iter()
            .take(4)
            .take_while(|_| Instant::now() < until)
            .find_map(|c| c.string("AXValue").or_else(|| c.string("AXTitle")))
    }
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// Which key types which character. `enigo` guesses "a" for characters the layout doesn't have, which would turn an
/// impossible shortcut into another one.
mod layout {
    use std::ffi::c_void;

    use super::*;

    pub const SHIFT: u16 = 56;
    /// The number pad types digits too, but shortcuts don't listen to it.
    const PAD: std::ops::RangeInclusive<u16> = 65..=92;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
        fn TISCopyCurrentKeyboardLayoutInputSource() -> Option<NonNull<CFType>>;
        fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> Option<NonNull<CFType>>;
        fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> Option<NonNull<CFData>>;
        fn LMGetKbdType() -> u8;
        fn UCKeyTranslate(
            layout: *const c_void,
            code: u16,
            action: u16,
            modifiers: u32,
            keyboard: u32,
            options: u32,
            dead: *mut u32,
            max: usize,
            length: *mut usize,
            text: *mut u16,
        ) -> i32;
    }

    /// The key and whether it needs Shift, on the current layout, else on the Latin one macOS uses for shortcuts.
    pub fn find(c: char) -> Option<(u16, bool)> {
        let current = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
        search(current, c).or_else(|| {
            search(
                unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() },
                c,
            )
        })
    }

    fn search(source: Option<NonNull<CFType>>, c: char) -> Option<(u16, bool)> {
        // SAFETY: both sources come from "copy" functions.
        let source = unsafe { CFRetained::from_raw(source?) };
        let data = unsafe { TISGetInputSourceProperty(&source, kTISPropertyUnicodeKeyLayoutData) }?;
        let table = unsafe { data.as_ref() }.byte_ptr();
        let mut wanted = [0; 2];
        let wanted = &*c.encode_utf16(&mut wanted);
        [false, true].into_iter().find_map(|shift| {
            (0..128)
                .filter(|code| !PAD.contains(code))
                .find(|code| types(table, *code, shift) == wanted)
                .map(|code| (code, shift))
        })
    }

    fn types(table: *const u8, code: u16, shift: bool) -> Vec<u16> {
        const DISPLAY: u16 = 3;
        const NO_DEAD_KEYS: u32 = 1;
        let (mut dead, mut length, mut text) = (0, 0, [0u16; 4]);
        // Shift is bit 1 of the modifier byte.
        let status = unsafe {
            UCKeyTranslate(
                table.cast(),
                code,
                DISPLAY,
                if shift { 2 } else { 0 },
                LMGetKbdType().into(),
                NO_DEAD_KEYS,
                &mut dead,
                text.len(),
                &mut length,
                text.as_mut_ptr(),
            )
        };
        if status == 0 {
            text[..length.min(text.len())].to_vec()
        } else {
            Vec::new()
        }
    }
}

/// The apps in the usual folders, each by its file name and by the name shown in the user's language.
pub fn installed() -> Res<Vec<Installed>> {
    let mut folders = vec![
        PathBuf::from("/Applications"),
        "/System/Applications".into(),
        "/System/Library/CoreServices/Applications".into(),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(Path::new(&home).join("Applications"));
    }
    let mut bundles = vec![PathBuf::from("/System/Library/CoreServices/Finder.app")];
    for folder in folders {
        gather(&folder, 2, &mut bundles);
    }
    let files = NSFileManager::defaultManager();
    let mut all = Vec::new();
    for path in bundles {
        let (Some(launch), Some(name)) = (path.to_str(), path.file_stem().and_then(|n| n.to_str()))
        else {
            continue;
        };
        let at = NSString::from_str(launch);
        let id = NSBundle::bundleWithPath(&at)
            .and_then(|b| b.bundleIdentifier())
            .map(|i| i.to_string())
            .unwrap_or_default();
        let shown = files.displayNameAtPath(&at).to_string();
        let shown = shown.strip_suffix(".app").unwrap_or(&shown);
        for name in [Some(name), (shown != name).then_some(shown)]
            .into_iter()
            .flatten()
        {
            all.push(Installed {
                app: App {
                    name: name.into(),
                    id: id.clone(),
                },
                launch: launch.into(),
            });
        }
    }
    Ok(all)
}

fn gather(folder: &Path, depth: u8, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path.extension().is_some_and(|e| e == "app") {
            found.push(path);
        } else if depth > 1 && path.is_dir() {
            gather(&path, depth - 1, found);
        }
    }
}

pub fn open(app: &Installed) -> Res<()> {
    finish(Command::new("/usr/bin/open").arg("-a").arg(&app.launch)).map(drop)
}

/// A system alert above every window, with Deny as the default button.
pub struct NativeDialog;

impl Dialog for NativeDialog {
    fn show(&self, text: &str, patience: Duration, cancel: &CancellationToken) -> Answer {
        let (title, details) = text
            .split_once("\n\n")
            .unwrap_or(("Allow this action?", text));
        let text = |t: &str| CFString::from_str(t);
        let (title, details, deny, allow) =
            (text(title), text(details), text("Deny"), text("Allow"));
        let keys = unsafe {
            [
                kCFUserNotificationAlertHeaderKey,
                kCFUserNotificationAlertMessageKey,
                kCFUserNotificationDefaultButtonTitleKey,
                kCFUserNotificationAlternateButtonTitleKey,
                kCFUserNotificationAlertTopMostKey,
            ]
        };
        let Some(keys) = keys.into_iter().collect::<Option<Vec<&CFString>>>() else {
            return Answer::Unavailable("macOS has no alert service".into());
        };
        let values: [&CFType; 5] = [&title, &details, &deny, &allow, CFBoolean::new(true)];
        let dictionary = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        let mut error = 0;
        let alert = unsafe {
            CFUserNotification::new(
                None,
                patience.as_secs_f64(),
                kCFUserNotificationCautionAlertLevel,
                &mut error,
                Some(dictionary.as_opaque()),
            )
        };
        let Some(alert) = alert.filter(|_| error == 0) else {
            return Answer::Unavailable(format!("macOS couldn't show a dialog (error {error})"));
        };
        let until = Instant::now() + patience;
        loop {
            let mut response: CFOptionFlags = 0;
            // Zero means answered or expired, anything else that this short wait ran out.
            let waited = unsafe { alert.receive_response(0.2, &mut response) };
            if waited == 0 {
                return match response & 0b11 {
                    r if r == kCFUserNotificationAlternateResponse => Answer::Allow,
                    r if r == kCFUserNotificationCancelResponse
                        && Instant::now() + Duration::from_secs(1) >= until =>
                    {
                        Answer::Silence
                    }
                    _ => Answer::Deny,
                };
            }
            let expired = Instant::now() >= until;
            if cancel.is_cancelled() || expired {
                alert.cancel();
                return if expired {
                    Answer::Silence
                } else {
                    Answer::Deny
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_survives_the_pipe_and_a_cut_one_does_not() {
        let mut data = [2u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
        data.extend([1, 2, 3, 255, 4, 5, 6, 255]);
        let image = unpack(data.clone()).unwrap();
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.get_pixel(1, 0).0, [4, 5, 6, 255]);
        data.pop();
        assert!(unpack(data).is_none());
        assert!(unpack(Vec::new()).is_none());
    }
}
