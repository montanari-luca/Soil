//! Windows: windows and input from Win32, everything about controls from UI Automation.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use enigo::Enigo;
use tokio_util::sync::CancellationToken;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTreeWalker,
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_MenuItemControlTypeId, UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_TabItemControlTypeId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput, VkKeyScanW,
};
use windows::Win32::UI::Shell::IsUserAnAdmin;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumThreadWindows, EnumWindows, FindWindowExW, GA_ROOT, GWL_EXSTYLE,
    GetAncestor, GetClassNameW, GetCursorPos, GetDlgItem, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IDNO, IDYES,
    IsIconic, IsWindow, IsWindowVisible, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SW_RESTORE, SendMessageTimeoutW, SetForegroundWindow,
    ShowWindow, WM_COMMAND, WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

use super::*;
use crate::ask::{Answer, Dialog};
use crate::policy::Role;

/// How long an app may take to answer questions about its controls.
const PATIENCE: Duration = Duration::from_millis(500);

pub struct Os {
    automation: Option<IUIAutomation2>,
}

pub fn captures_freely() -> bool {
    true
}

pub fn pointer() -> Option<Point> {
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) }.ok()?;
    Some(Point::new(at.x.into(), at.y.into()))
}

pub fn double_click_time() -> Duration {
    Duration::from_millis(unsafe { GetDoubleClickTime() }.into())
}

impl Os {
    pub fn new() -> Self {
        let automation = unsafe {
            // One unit everywhere: real pixels, whatever the scale of each display. Fails when already set.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()
        };
        if let Some(a) = &automation {
            let limit = PATIENCE.as_millis() as u32;
            unsafe {
                let _ = a.SetConnectionTimeout(limit);
                let _ = a.SetTransactionTimeout(limit);
            }
        }
        Self { automation }
    }

    pub fn pump(&mut self) {}

    pub fn status(&self) -> Status {
        let mut limits = Vec::new();
        if !unsafe { IsUserAnAdmin() }.as_bool() {
            limits.push(
                "Windows of programs that run as administrator can't be controlled unless Soil runs as administrator."
                    .into(),
            );
        }
        if self.automation.is_none() {
            limits
                .push("Controls can't be read, so auto mode can't see what a button does.".into());
        }
        Status {
            screen_recording: None,
            accessibility: None,
            locked: !on_the_users_desktop(),
            limits,
        }
    }

    pub fn request_permissions(&self) {}

    /// Front to back.
    pub fn windows(&self) -> Res<Vec<Window>> {
        let mut handles: Vec<HWND> = Vec::new();
        unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
            // SAFETY: the pointer below, alive during the call.
            unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
            true.into()
        }
        unsafe { EnumWindows(Some(add), LPARAM(&raw mut handles as isize)) }
            .map_err(|e| format!("Windows didn't list the windows: {e}"))?;
        let front = unsafe { GetForegroundWindow() };
        Ok(handles
            .into_iter()
            .filter(|w| is_ordinary(*w))
            .filter_map(|w| describe_window(w, w == front))
            .filter(|w| !w.title.is_empty())
            .collect())
    }

    pub fn target_at(&self, point: Point) -> Target {
        let at = POINT {
            x: point.x.round() as i32,
            y: point.y.round() as i32,
        };
        let window = unsafe {
            let hit = WindowFromPoint(at);
            let top = GetAncestor(hit, GA_ROOT);
            describe_window(top, top == GetForegroundWindow())
        };
        let element = self
            .automation
            .as_ref()
            .and_then(|a| self.describe(unsafe { a.ElementFromPoint(at) }.ok()?));
        Target {
            app: window.as_ref().map(|w| w.app.clone()),
            window,
            element,
            default_button: None,
        }
    }

    pub fn focused(&self) -> Target {
        let front = unsafe { GetForegroundWindow() };
        let window = describe_window(front, true);
        let element = self
            .automation
            .as_ref()
            .and_then(|a| self.describe(unsafe { a.GetFocusedElement() }.ok()?));
        Target {
            app: window.as_ref().map(|w| w.app.clone()),
            window,
            element,
            default_button: default_button(front),
        }
    }

    /// What this is to a person: the button around an icon, the link around a word.
    fn describe(&self, first: IUIAutomationElement) -> Option<Element> {
        let until = Instant::now() + PATIENCE;
        let walker: IUIAutomationTreeWalker =
            unsafe { self.automation.as_ref()?.ControlViewWalker() }.ok()?;
        let name = |e: &IUIAutomationElement| {
            unsafe { e.CurrentName() }
                .map(|n| n.to_string())
                .unwrap_or_default()
        };
        let own = name(&first);
        let mut at = Some(first);
        for _ in 0..6 {
            let Some(e) = at.take_if(|_| Instant::now() < until) else {
                break;
            };
            let kind = unsafe { e.CurrentControlType() }.ok()?;
            #[allow(non_upper_case_globals)]
            match kind {
                UIA_ButtonControlTypeId
                | UIA_HyperlinkControlTypeId
                | UIA_MenuItemControlTypeId
                | UIA_CheckBoxControlTypeId
                | UIA_RadioButtonControlTypeId
                | UIA_SplitButtonControlTypeId
                | UIA_TabItemControlTypeId => {
                    let label = Some(name(&e))
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or(own);
                    return Some(Element {
                        role: Role::Control,
                        label,
                        secure: false,
                    });
                }
                UIA_EditControlTypeId | UIA_DocumentControlTypeId | UIA_ComboBoxControlTypeId => {
                    return Some(Element {
                        role: Role::Text,
                        label: name(&e),
                        secure: unsafe { e.CurrentIsPassword() }.is_ok_and(|b| b.as_bool()),
                    });
                }
                UIA_WindowControlTypeId | UIA_PaneControlTypeId => break,
                _ => at = unsafe { walker.GetParentElement(&e) }.ok(),
            }
        }
        Some(Element {
            role: Role::Unknown,
            label: own,
            secure: false,
        })
    }

    pub fn bring_to_front(&self, window: &Window) -> Res<()> {
        let handle = HWND(window.id as usize as *mut _);
        unsafe {
            if !IsWindow(Some(handle)).as_bool() {
                return Err(format!("the window of {} was closed", window.app.name));
            }
            if IsIconic(handle).as_bool() {
                let _ = ShowWindow(handle, SW_RESTORE);
            }
            // Only the program in front may hand the focus on, so join its input queue for a moment.
            let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let own = GetCurrentThreadId();
            let joined =
                front != 0 && front != own && AttachThreadInput(own, front, true).as_bool();
            let _ = BringWindowToTop(handle);
            let _ = SetForegroundWindow(handle);
            if joined {
                let _ = AttachThreadInput(own, front, false);
            }
        }
        let until = Instant::now() + Duration::from_millis(500);
        while unsafe { GetForegroundWindow() } != handle {
            if Instant::now() > until {
                return Err(format!(
                    "Windows didn't let Soil bring {} to the front. Ask the user to click its window.",
                    window.app.name
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// Press or release the key that types `c`, with Shift when the character needs it.
    pub fn char_key(&self, input: &mut Enigo, c: char, down: bool) -> Res<()> {
        let missing = || {
            format!("no key types \"{c}\" on the current keyboard layout. Use type_text for text.")
        };
        let mut units = [0; 2];
        let [unit] = *c.encode_utf16(&mut units) else {
            return Err(missing());
        };
        // The low byte is the key, the high byte the modifiers it needs, and -1 means there is none.
        let found = unsafe { VkKeyScanW(unit) };
        let [key, needs] = found.to_le_bytes();
        if found == -1 || needs & !1 != 0 {
            return Err(missing());
        }
        let shift = needs & 1 != 0;
        let mut step = |key| input.key(key, press(down)).map_err(failed("the key"));
        let key = enigo::Key::Other(key.into());
        if shift && down {
            step(enigo::Key::Shift)?;
        }
        step(key)?;
        if shift && !down {
            step(enigo::Key::Shift)?;
        }
        Ok(())
    }
}

/// Moves the pointer on any display. `enigo` only reaches the main one reliably.
pub fn move_pointer(to: Point) -> Res<()> {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let place = |v: f64, start: i32, length: i32| on_grid(v - f64::from(start), length);
    let event = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: place(to.x, left, width),
                dy: place(to.y, top, height),
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ..Default::default()
            },
        },
    };
    match unsafe { SendInput(&[event], size_of::<INPUT>() as i32) } {
        1 => Ok(()),
        _ => Err("Windows blocked the mouse. The window in front may run as administrator.".into()),
    }
}

/// A pixel on the grid of 65536 steps that Windows puts over all displays: the middle of the pixel's own steps, so
/// rounding never lands on its neighbor.
fn on_grid(offset: f64, length: i32) -> i32 {
    let length = f64::from(length.max(1));
    (((offset.round() + 0.5) * 65536.0 / length) as i32).clamp(0, 65535)
}

/// False on the lock screen, in a security prompt, and without a session.
fn on_the_users_desktop() -> bool {
    unsafe {
        let Ok(desktop) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
        else {
            return false;
        };
        let mut name = [0u16; 64];
        let read = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        );
        let _ = CloseDesktop(desktop);
        read.is_ok() && text(&name).eq_ignore_ascii_case("default")
    }
}

/// Text up to the first zero.
fn text(units: &[u16]) -> String {
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 128];
    unsafe { GetClassNameW(window, &mut name) };
    text(&name)
}

/// Visible, not minimized, on this virtual desktop, and not a helper window.
fn is_ordinary(window: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
            && cloaked == 0
            && GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
    }
}

fn describe_window(window: HWND, focused: bool) -> Option<Window> {
    if window.is_invalid() {
        return None;
    }
    let mut area = RECT::default();
    let mut title = [0u16; 512];
    unsafe {
        // The visible frame, without the invisible border that GetWindowRect adds.
        let size = size_of::<RECT>() as u32;
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut area).cast(),
            size,
        )
        .or_else(|_| GetWindowRect(window, &mut area))
        .ok()?;
        GetWindowTextW(window, &mut title);
    }
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let mut pid = pid_of(window);
    let mut program = program(pid);
    if program.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        // Store apps live in a window inside this one.
        let inner = unsafe {
            FindWindowExW(
                Some(window),
                None,
                w!("Windows.UI.Core.CoreWindow"),
                PCWSTR::null(),
            )
        };
        if let Ok(inner) = inner {
            pid = pid_of(inner);
            program = self::program(pid);
        }
    }
    Some(Window {
        id: window.0 as usize as u64,
        pid,
        app: App {
            name: program
                .trim_end_matches(".exe")
                .trim_end_matches(".EXE")
                .into(),
            id: program,
        },
        title: text(&title),
        area: Rect::new(
            area.left.into(),
            area.top.into(),
            width.into(),
            height.into(),
        ),
        focused,
    })
}

fn pid_of(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

/// The file name of a process, such as `notepad.exe`.
fn program(pid: u32) -> String {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    let read = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).and_then(|process| {
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut length,
            );
            let _ = CloseHandle(process);
            read
        })
    };
    match read {
        Ok(()) => file_name(&text(&path[..length as usize])).to_string(),
        Err(_) => "unknown".into(),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// The button Enter presses in a classic dialog. Newer ones put the focus on it, which UI Automation tells.
fn default_button(window: HWND) -> Option<String> {
    const DM_GETDEFID: u32 = 0x0400;
    const DC_HASDEFID: usize = 0x534B;
    if class_of(window) != "#32770" {
        return None;
    }
    let mut answer = 0usize;
    let mut label = [0u16; 128];
    unsafe {
        SendMessageTimeoutW(
            window,
            DM_GETDEFID,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            200,
            Some(&mut answer),
        );
        if answer >> 16 != DC_HASDEFID {
            return None;
        }
        let button = GetDlgItem(Some(window), (answer & 0xFFFF) as i32).ok()?;
        GetWindowTextW(button, &mut label);
    }
    // "&Delete" marks the letter for the keyboard.
    Some(text(&label).replace('&', "")).filter(|l| !l.is_empty())
}

/// Run without flashing a console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What the Start menu lists.
pub fn installed() -> Res<Vec<Installed>> {
    let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
                  Get-StartApps | ForEach-Object { $_.Name + \"`t\" + $_.AppID }";
    let list = finish(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW),
    )?;
    Ok(list.lines().filter_map(start_entry).collect())
}

fn start_entry(line: &str) -> Option<Installed> {
    let (name, id) = line.trim_end().split_once('\t')?;
    // Programs are listed by path, store apps by package, and some entries are only web links.
    let is_link = id.contains("://");
    (!name.is_empty() && !id.is_empty() && !is_link).then(|| Installed {
        app: App {
            name: name.into(),
            id: file_name(id).into(),
        },
        launch: id.into(),
    })
}

pub fn open(app: &Installed) -> Res<()> {
    // Explorer reports failure even when it worked, so the screenshot has to tell.
    Command::new("explorer.exe")
        .arg(format!("shell:AppsFolder\\{}", app.launch))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("can't start {}: {e}", app.app.name))
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Not documented, but there since Windows XP.
    fn MessageBoxTimeoutW(
        owner: HWND,
        text: PCWSTR,
        title: PCWSTR,
        style: u32,
        language: u16,
        milliseconds: u32,
    ) -> i32;
}

/// A message box above every window, with No as the default button.
pub struct NativeDialog;

impl Dialog for NativeDialog {
    fn show(&self, text: &str, patience: Duration, cancel: &CancellationToken) -> Answer {
        const TIMED_OUT: i32 = 32000;
        let text = HSTRING::from(format!("{text}\n\nYes allows it, No denies it."));
        let milliseconds = patience.as_millis() as u32;
        let (send, answer) = mpsc::channel();
        let (send_thread, thread) = mpsc::channel();
        std::thread::spawn(move || unsafe {
            let _ = send_thread.send(GetCurrentThreadId());
            let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND;
            let pressed = MessageBoxTimeoutW(
                HWND::default(),
                PCWSTR(text.as_ptr()),
                w!("Soil"),
                style.0,
                0,
                milliseconds,
            );
            let _ = send.send(pressed);
        });
        let thread = thread.recv().unwrap_or(0);
        loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(pressed) if pressed == IDYES.0 => return Answer::Allow,
                Ok(TIMED_OUT) => return Answer::Silence,
                Ok(0) => return Answer::Unavailable("Windows couldn't show a dialog".into()),
                Ok(_) => return Answer::Deny,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Answer::Deny,
                Err(mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                    // Take the question back.
                    unsafe {
                        let _ = EnumThreadWindows(thread, Some(press_no), LPARAM(0));
                    }
                    return Answer::Deny;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

unsafe extern "system" fn press_no(window: HWND, _: LPARAM) -> BOOL {
    unsafe {
        let _ = PostMessageW(Some(window), WM_COMMAND, WPARAM(IDNO.0 as usize), LPARAM(0));
    }
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pixel_stays_itself_on_the_grid() {
        for length in [800, 1366, 1920, 3840, 7680] {
            for x in 0..length {
                let back = i64::from(on_grid(x.into(), length)) * i64::from(length) / 65536;
                assert_eq!(back, i64::from(x), "{x} of {length}");
            }
        }
    }

    #[test]
    fn reads_the_start_menu() {
        let app = start_entry("Notepad\tMicrosoft.WindowsNotepad_8wekyb3d8bbwe!App\r").unwrap();
        assert_eq!(app.app.name, "Notepad");
        assert_eq!(app.launch, "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App");
        let app =
            start_entry("Command Prompt\t{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\cmd.exe").unwrap();
        assert_eq!(app.app.id, "cmd.exe");
        assert!(start_entry("Website\thttps://example.com/").is_none());
        assert!(start_entry("nonsense").is_none());
    }
}
