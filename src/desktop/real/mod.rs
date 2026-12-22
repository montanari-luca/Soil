//! The actual computer: `xcap` for pictures, `enigo` for input, `arboard` for the clipboard, and one module per
//! system for the rest.
//!
//! Nearly everything runs on the main thread, because macOS allows some of these calls nowhere else. [`run`] keeps that
//! thread busy with jobs while the rest of Soil works on other threads.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod os;
#[cfg(target_os = "linux")]
mod wayland;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel, sync_channel};
use std::time::Duration;

#[cfg(not(windows))]
use enigo::Coordinate;
use enigo::{Axis, Direction as Press, Enigo, Keyboard, Mouse, Settings};

pub use os::NativeDialog;
use os::Os;
#[cfg(target_os = "macos")]
pub use os::send_picture;

use super::*;

type Job = Box<dyn FnOnce(&mut Local) + Send>;

const CLOSING: &str = "Soil is closing";

/// Sends jobs to the main thread.
pub struct Real {
    jobs: Sender<Job>,
}

/// Run `work` on another thread with the desktop. Must be called on the main thread, which serves the desktop until
/// `work` returns.
pub fn run<T: Send>(work: impl FnOnce(Arc<Real>) -> T + Send) -> T {
    let (jobs, inbox) = channel();
    let real = Arc::new(Real { jobs });
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || work(real));
        serve(&inbox, || worker.is_finished());
        worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn serve(inbox: &Receiver<Job>, finished: impl Fn() -> bool) {
    let mut local = Local {
        os: Os::new(),
        input: None,
        clipboard: None,
        buttons: Vec::new(),
        keys: Vec::new(),
    };
    while !finished() {
        match inbox.recv_timeout(Duration::from_millis(100)) {
            Ok(job) => {
                local.os.pump();
                job(&mut local);
            }
            Err(RecvTimeoutError::Timeout) => local.os.pump(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    local.release_all();
}

impl Real {
    fn on_main<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Local) -> T + Send + 'static,
    ) -> Option<T> {
        let (send, receive) = sync_channel(1);
        self.jobs
            .send(Box::new(move |local| {
                let _ = send.send(job(local));
            }))
            .ok()?;
        receive.recv().ok()
    }

    fn try_on_main<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Local) -> Res<T> + Send + 'static,
    ) -> Res<T> {
        self.on_main(job).unwrap_or_else(|| Err(CLOSING.into()))
    }
}

/// What only the main thread touches.
struct Local {
    os: Os,
    input: Option<Enigo>,
    clipboard: Option<arboard::Clipboard>,
    /// Held right now.
    buttons: Vec<Button>,
    keys: Vec<Key>,
}

/// The displays, the main one first, in an order that stays the same between calls.
fn monitors() -> Res<Vec<(xcap::Monitor, Display)>> {
    let mut all = Vec::new();
    #[cfg(target_os = "linux")]
    let areas = if os::is_wayland() {
        Vec::new()
    } else {
        os::display_areas()?
    };
    for m in xcap::Monitor::all().map_err(|e| format!("can't list the displays: {e}"))? {
        let read = || -> xcap::XCapResult<Display> {
            Ok(Display {
                name: m.friendly_name().or_else(|_| m.name())?,
                area: Rect::new(
                    m.x()?.into(),
                    m.y()?.into(),
                    m.width()?.into(),
                    m.height()?.into(),
                ),
                scale: m.scale_factor()?.into(),
                main: m.is_primary().unwrap_or(false),
            })
        };
        #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
        let mut display = read().map_err(|e| format!("can't read a display's size: {e}"))?;
        #[cfg(target_os = "linux")]
        if let Some((_, area)) = areas.iter().find(|(name, _)| *name == display.name) {
            display.area = *area;
        }
        all.push((m, display));
    }
    if all.is_empty() {
        return Err("no display is connected or awake".into());
    }
    if !all.iter().any(|(_, d)| d.main) {
        all[0].1.main = true;
    }
    all.sort_by(|(_, a), (_, b)| {
        b.main
            .cmp(&a.main)
            .then(a.area.x.total_cmp(&b.area.x))
            .then(a.area.y.total_cmp(&b.area.y))
    });
    Ok(all)
}

fn unseen(e: xcap::XCapError) -> String {
    format!("can't take a screenshot: {e}")
}

fn failed(what: &'static str) -> impl Fn(enigo::InputError) -> String {
    move |e| format!("{what} didn't work: {e}")
}

impl Local {
    fn input(&mut self) -> Res<&mut Enigo> {
        if self.input.is_none() {
            let settings = Settings {
                open_prompt_to_get_permissions: false,
                ..Settings::default()
            };
            let new = Enigo::new(&settings)
                .map_err(|e| format!("can't control the mouse and keyboard: {e}"))?;
            self.input = Some(new);
        }
        Ok(self.input.as_mut().expect("just made"))
    }

    fn clipboard(&mut self) -> Res<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            let new =
                arboard::Clipboard::new().map_err(|e| format!("can't use the clipboard: {e}"))?;
            self.clipboard = Some(new);
        }
        Ok(self.clipboard.as_mut().expect("just made"))
    }

    fn move_pointer(&mut self, to: Point) -> Res<()> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.os.portal()? {
            return portal.move_pointer(to);
        }
        #[cfg(windows)]
        return os::move_pointer(to);
        #[cfg(not(windows))]
        self.input()?
            .move_mouse(to.x.round() as i32, to.y.round() as i32, Coordinate::Abs)
            .map_err(failed("moving the pointer"))
    }

    fn button(&mut self, button: Button, down: bool) -> Res<()> {
        // Noted first, so a failure half way still lets go of it.
        if down {
            self.buttons.push(button);
        }
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.os.portal()? {
            portal.button(button, down)?;
            self.buttons.retain(|b| down || *b != button);
            return Ok(());
        }
        let which = match button {
            Button::Left => enigo::Button::Left,
            Button::Right => enigo::Button::Right,
            Button::Middle => enigo::Button::Middle,
        };
        self.input()?
            .button(which, press(down))
            .map_err(failed("the mouse button"))?;
        self.buttons.retain(|b| down || *b != button);
        Ok(())
    }

    fn scroll(&mut self, direction: Direction, amount: u32) -> Res<()> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.os.portal()? {
            return portal.scroll(direction, amount);
        }
        let (axis, step) = match direction {
            Direction::Up => (Axis::Vertical, -1),
            Direction::Down => (Axis::Vertical, 1),
            Direction::Left => (Axis::Horizontal, -1),
            Direction::Right => (Axis::Horizontal, 1),
        };
        let input = self.input()?;
        // One step at a time, like a wheel: some apps ignore or cap a single big one.
        for _ in 0..amount {
            input.scroll(step, axis).map_err(failed("scrolling"))?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn key(&mut self, key: Key, down: bool) -> Res<()> {
        if down {
            self.keys.push(key);
        }
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.os.portal()? {
            portal.key(key, down)?;
            self.keys.retain(|k| down || *k != key);
            return Ok(());
        }
        let result = match key {
            Key::Char(c) => {
                self.input()?;
                let input = self.input.as_mut().expect("just made");
                self.os.char_key(input, c, down)
            }
            _ => self
                .input()?
                .key(named(key)?, press(down))
                .map_err(failed("the key")),
        };
        if result.is_err() && matches!(key, Key::Char(_)) {
            // It was never pressed.
            self.keys.retain(|k| *k != key);
        }
        result?;
        self.keys.retain(|k| down || *k != key);
        Ok(())
    }

    fn text(&mut self, text: &str) -> Res<()> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.os.portal()? {
            return portal.text(text);
        }
        self.input()?.text(text).map_err(failed("typing"))
    }

    fn release_all(&mut self) {
        for button in std::mem::take(&mut self.buttons) {
            let _ = self.button(button, false);
        }
        // Modifiers were pressed first, so they go last.
        for key in std::mem::take(&mut self.keys).into_iter().rev() {
            let _ = self.key(key, false);
        }
    }
}

fn press(down: bool) -> Press {
    if down { Press::Press } else { Press::Release }
}

/// The key by its name, for every key that isn't a character.
fn named(key: Key) -> Res<enigo::Key> {
    use enigo::Key as E;
    Ok(match key {
        Key::Char(c) => E::Unicode(c),
        Key::Enter => E::Return,
        Key::Tab => E::Tab,
        Key::Space => E::Space,
        Key::Backspace => E::Backspace,
        Key::Delete => E::Delete,
        Key::Escape => E::Escape,
        Key::Up => E::UpArrow,
        Key::Down => E::DownArrow,
        Key::Left => E::LeftArrow,
        Key::Right => E::RightArrow,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::Modifier(Modifier::Meta) => E::Meta,
        Key::Modifier(Modifier::Control) => E::Control,
        Key::Modifier(Modifier::Alt) => E::Alt,
        Key::Modifier(Modifier::Shift) => E::Shift,
        Key::F(n) => [
            E::F1,
            E::F2,
            E::F3,
            E::F4,
            E::F5,
            E::F6,
            E::F7,
            E::F8,
            E::F9,
            E::F10,
            E::F11,
            E::F12,
            E::F13,
            E::F14,
            E::F15,
            E::F16,
            E::F17,
            E::F18,
            E::F19,
            E::F20,
        ]
        .get(usize::from(n).wrapping_sub(1))
        .copied()
        .ok_or("there is no such function key")?,
    })
}

/// The file whose lock means "this Soil controls the computer". One per user.
fn lock_file() -> Res<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches/soil"))
    } else if cfg!(windows) {
        var("LOCALAPPDATA").map(|d| d.join("soil"))
    } else {
        var("XDG_RUNTIME_DIR")
            .map(|d| d.join("soil"))
            .or_else(|| var("HOME").map(|h| h.join(".cache/soil")))
    };
    dir.map(|d| d.join("control.lock"))
        .ok_or_else(|| "can't tell where the user's cache folder is".into())
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

fn take_lock(path: PathBuf) -> Res<Claim> {
    let problem = |e: std::io::Error| format!("can't use Soil's lock file {}: {e}", path.display());
    let file = open_lock(&path).map_err(problem)?;
    match file.try_lock() {
        Ok(()) => Ok(Box::new(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(
            "another app is controlling this computer through Soil. It lets go a minute after its last action.".into(),
        ),
        Err(std::fs::TryLockError::Error(e)) => Err(problem(e)),
    }
}

impl Desktop for Real {
    fn status(&self) -> Status {
        self.on_main(|l| l.os.status()).unwrap_or_default()
    }

    fn request_permissions(&self) {
        self.on_main(|l| l.os.request_permissions());
    }

    fn claim(&self) -> Res<Claim> {
        take_lock(lock_file()?)
    }

    fn displays(&self) -> Res<Vec<Display>> {
        self.try_on_main(|_| Ok(monitors()?.into_iter().map(|(_, d)| d).collect()))
    }

    fn capture(&self, display: usize) -> Res<Frame> {
        let pick = move || {
            let mut all = monitors()?;
            if display >= all.len() {
                return Err("that display was disconnected: take a new screenshot".to_string());
            }
            Ok(all.swap_remove(display))
        };
        #[cfg(target_os = "macos")]
        let (image, area) = {
            let (id, area) = self.try_on_main(move |_| {
                let (monitor, d) = pick()?;
                Ok((monitor.id().map_err(unseen)?, d.area))
            })?;
            (os::picture(id)?, area)
        };
        #[cfg(not(target_os = "macos"))]
        let (image, area) = self.try_on_main(move |_| {
            let (monitor, d) = pick()?;
            Ok((monitor.capture_image().map_err(unseen)?, d.area))
        })?;
        if image.width() == 0 || image.height() == 0 {
            return Err("the screenshot came out empty".into());
        }
        Ok(Frame {
            display,
            area,
            image,
        })
    }

    fn captures_freely(&self) -> bool {
        os::captures_freely()
    }

    fn windows(&self) -> Res<Vec<Window>> {
        self.try_on_main(|l| l.os.windows())
    }

    fn target_at(&self, point: Point) -> Target {
        self.on_main(move |l| l.os.target_at(point))
            .unwrap_or_default()
    }

    fn focused(&self) -> Target {
        self.on_main(|l| l.os.focused()).unwrap_or_default()
    }

    fn bring_to_front(&self, window: &Window) -> Res<()> {
        let window = window.clone();
        self.try_on_main(move |l| l.os.bring_to_front(&window))
    }

    #[cfg(not(target_os = "linux"))]
    fn pointer(&self) -> Option<Point> {
        // Not through the main thread: the corner must work even while that one is busy.
        os::pointer()
    }

    #[cfg(target_os = "linux")]
    fn pointer(&self) -> Option<Point> {
        self.on_main(|l| {
            if os::is_wayland() {
                return None;
            }
            let (x, y) = l.input().ok()?.location().ok()?;
            Some(Point::new(x.into(), y.into()))
        })
        .flatten()
    }

    fn double_click_time(&self) -> Duration {
        os::double_click_time()
    }

    fn move_pointer(&self, to: Point) -> Res<()> {
        self.try_on_main(move |l| l.move_pointer(to))
    }

    fn button(&self, button: Button, down: bool) -> Res<()> {
        self.try_on_main(move |l| l.button(button, down))
    }

    fn scroll(&self, direction: Direction, amount: u32) -> Res<()> {
        self.try_on_main(move |l| l.scroll(direction, amount))
    }

    fn key(&self, key: Key, down: bool) -> Res<()> {
        self.try_on_main(move |l| l.key(key, down))
    }

    fn text(&self, text: &str) -> Res<()> {
        let text = text.to_string();
        self.try_on_main(move |l| l.text(&text))
    }

    fn release_all(&self) {
        self.on_main(Local::release_all);
    }

    fn find_app(&self, name: &str) -> Res<Installed> {
        let name = name.to_string();
        self.try_on_main(move |_| pick_app(&name, os::installed()?))
    }

    fn open_app(&self, app: &Installed) -> Res<()> {
        os::open(app)
    }

    fn read_clipboard(&self) -> Res<String> {
        self.try_on_main(|l| match l.clipboard()?.get_text() {
            Ok(text) => Ok(text),
            Err(arboard::Error::ContentNotAvailable) => {
                Err("the clipboard is empty or holds something other than text".into())
            }
            Err(e) => Err(format!("can't read the clipboard: {e}")),
        })
    }

    fn write_clipboard(&self, text: &str) -> Res<()> {
        let text = text.to_string();
        self.try_on_main(move |l| {
            l.clipboard()?
                .set_text(text)
                .map_err(|e| format!("can't write the clipboard: {e}"))
        })
    }
}

/// Run a program that ends by itself, and pass its complaint on. Its output never reaches Soil's own stdout, which
/// belongs to MCP.
#[cfg(not(target_os = "linux"))]
fn finish(command: &mut std::process::Command) -> Res<String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("can't run {name}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let why = String::from_utf8_lossy(&output.stderr);
        Err(format!("{name} failed: {}", crate::policy::clip(&why, 300)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_has_one_owner_at_a_time() {
        let path =
            std::env::temp_dir().join(format!("soil-test-{}/control.lock", uuid::Uuid::new_v4()));
        let first = take_lock(path.clone()).unwrap();
        assert!(take_lock(path.clone()).is_err_and(|e| e.contains("another app")));
        drop(first);
        assert!(take_lock(path.clone()).is_ok());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn every_function_key_has_a_name() {
        for n in 1..=20 {
            assert!(named(Key::F(n)).is_ok());
        }
        assert!(named(Key::F(0)).is_err() && named(Key::F(21)).is_err());
    }
}
