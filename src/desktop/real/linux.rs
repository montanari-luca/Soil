//! Linux. On X11 Soil asks the X server itself; on Wayland it depends on what the desktop's portal allows.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, MapState, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::wayland::Portal;
use super::*;
use crate::ask::{Answer, Dialog};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_FRAME_EXTENTS,
        _NET_WM_NAME,
        _NET_WM_PID,
        UTF8_STRING,
    }
}

pub struct Os {
    x: Option<X>,
    portal: Option<Portal>,
    /// The last answer about the lock screen, which costs a process each time.
    locked: Option<(Instant, bool)>,
}

pub fn is_wayland() -> bool {
    match std::env::var("XDG_SESSION_TYPE").as_deref() {
        Ok("wayland") => true,
        Ok("x11") => false,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
    }
}

/// On Wayland a capture can show a notice or flash, and may take a second.
pub fn captures_freely() -> bool {
    !is_wayland()
}

pub fn double_click_time() -> Duration {
    // Toolkits have their own settings; this covers their defaults.
    Duration::from_millis(500)
}

impl Os {
    pub fn new() -> Self {
        Self {
            x: None,
            portal: None,
            locked: None,
        }
    }

    pub fn pump(&mut self) {}

    /// The connection to the X server, which is also there for older apps on Wayland.
    fn x(&mut self) -> Res<&X> {
        if self.x.is_none() {
            self.x = Some(X::connect()?);
        }
        Ok(self.x.as_ref().expect("just made"))
    }

    /// The way to control a Wayland desktop. `None` on X11. The first call makes the desktop ask the user.
    pub fn portal(&mut self) -> Res<Option<&mut Portal>> {
        if !is_wayland() {
            return Ok(None);
        }
        if self.portal.is_none() {
            self.portal = Some(Portal::open()?);
        }
        Ok(self.portal.as_mut())
    }

    pub fn status(&mut self) -> Status {
        let locked = match self.locked {
            Some((at, locked)) if at.elapsed() < Duration::from_secs(2) => locked,
            _ => {
                let locked = is_locked();
                self.locked = Some((Instant::now(), locked));
                locked
            }
        };
        let mut limits = vec![
            "The control under the pointer is unknown, so auto mode can't see what a button does."
                .to_string(),
        ];
        if is_wayland() {
            limits.push(
                "Wayland support is experimental. The desktop asks for permission at each start."
                    .into(),
            );
            limits.push(
                "The pointer can't be read, so moving the mouse doesn't pause Soil and the corner doesn't stop it."
                    .into(),
            );
        }
        Status {
            screen_recording: None,
            accessibility: None,
            locked,
            limits,
        }
    }

    pub fn request_permissions(&self) {}

    pub fn windows(&mut self) -> Res<Vec<Window>> {
        if is_wayland() {
            return wayland_windows();
        }
        self.x()?.windows()
    }

    pub fn target_at(&mut self, point: Point) -> Target {
        let window = if is_wayland() {
            None
        } else {
            self.x().ok().and_then(|x| x.window_at(point))
        };
        target(window)
    }

    pub fn focused(&mut self) -> Target {
        let window = self
            .windows()
            .unwrap_or_default()
            .into_iter()
            .find(|w| w.focused);
        target(window)
    }

    pub fn bring_to_front(&mut self, window: &Window) -> Res<()> {
        if is_wayland() {
            return Err(format!(
                "Wayland doesn't let Soil bring {} to the front. Ask the user to click its window.",
                window.app.name
            ));
        }
        self.x()?.activate(window.id as u32)
    }

    pub fn char_key(&self, input: &mut Enigo, c: char, down: bool) -> Res<()> {
        input
            .key(enigo::Key::Unicode(c), press(down))
            .map_err(failed("the key"))
    }
}

fn target(window: Option<Window>) -> Target {
    Target {
        app: window.as_ref().map(|w| w.app.clone()),
        window,
        element: None,
        default_button: None,
    }
}

fn is_locked() -> bool {
    let session = std::env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".into());
    let output = Command::new("loginctl")
        .args(["show-session", &session, "-p", "LockedHint", "--value"])
        .stdin(Stdio::null())
        .output();
    output.is_ok_and(|o| o.stdout.starts_with(b"yes"))
}

/// The program a process runs, such as `konsole`.
fn program(pid: u32) -> Option<String> {
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    // An updated program that still runs reads as "name (deleted)".
    Some(name.trim_end_matches(" (deleted)").to_string())
}

struct X {
    connection: RustConnection,
    root: u32,
    atoms: Atoms,
}

fn broken(e: impl std::fmt::Display) -> String {
    format!("the X server didn't answer: {e}")
}

impl X {
    fn connect() -> Res<Self> {
        let (connection, screen) = x11rb::connect(None).map_err(|e| {
            format!("can't reach the X server ({e}). Soil needs a desktop session: check DISPLAY and XAUTHORITY.")
        })?;
        let root = connection.setup().roots[screen].root;
        let atoms = Atoms::new(&connection)
            .map_err(broken)?
            .reply()
            .map_err(broken)?;
        Ok(Self {
            connection,
            root,
            atoms,
        })
    }

    fn numbers(&self, window: u32, property: u32, kind: AtomEnum) -> Vec<u32> {
        let read = || {
            let cookie = self
                .connection
                .get_property(false, window, property, kind, 0, 4096)
                .ok()?;
            Some(cookie.reply().ok()?.value32()?.collect())
        };
        read().unwrap_or_default()
    }

    fn text(&self, window: u32, property: u32, kind: u32) -> Option<String> {
        let cookie = self
            .connection
            .get_property(false, window, property, kind, 0, 1024)
            .ok()?;
        let text = String::from_utf8_lossy(&cookie.reply().ok()?.value).into_owned();
        (!text.is_empty()).then_some(text)
    }

    /// Where a window is on the screen, without its frame.
    fn area(&self, window: u32) -> Option<Rect> {
        let size = self.connection.get_geometry(window).ok()?.reply().ok()?;
        let at = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect::new(
            at.dst_x.into(),
            at.dst_y.into(),
            size.width.into(),
            size.height.into(),
        ))
    }

    fn describe(&self, id: u32, focused: bool) -> Option<Window> {
        let mut area = self.area(id)?;
        if let [left, right, top, bottom] =
            self.numbers(id, self.atoms._NET_FRAME_EXTENTS, AtomEnum::CARDINAL)[..]
        {
            area = Rect::new(
                area.x - f64::from(left),
                area.y - f64::from(top),
                area.width + f64::from(left + right),
                area.height + f64::from(top + bottom),
            );
        }
        let pid = self
            .numbers(id, self.atoms._NET_WM_PID, AtomEnum::CARDINAL)
            .first()
            .copied()
            .unwrap_or(0);
        // Two names, each ended by a zero byte: the instance and the class.
        let class = self
            .text(id, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
            .and_then(|c| c.split('\0').rfind(|n| !n.is_empty()).map(str::to_string));
        let program = program(pid);
        let name = class.or_else(|| program.clone()).unwrap_or_default();
        let title = self
            .text(id, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
            .or_else(|| self.text(id, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))
            .unwrap_or_default();
        Some(Window {
            id: id.into(),
            pid,
            app: App {
                id: program.unwrap_or_else(|| name.clone()),
                name,
            },
            title,
            area,
            focused,
        })
    }

    /// Front to back.
    fn windows(&self) -> Res<Vec<Window>> {
        let list = |atom| self.numbers(self.root, atom, AtomEnum::WINDOW);
        let mut ids = list(self.atoms._NET_CLIENT_LIST_STACKING);
        if ids.is_empty() {
            ids = list(self.atoms._NET_CLIENT_LIST);
        }
        let active = list(self.atoms._NET_ACTIVE_WINDOW).first().copied();
        Ok(ids
            .into_iter()
            .rev()
            .filter(|id| self.is_visible(*id))
            .filter_map(|id| self.describe(id, active == Some(id)))
            .collect())
    }

    fn is_visible(&self, window: u32) -> bool {
        self.connection
            .get_window_attributes(window)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|a| a.map_state == MapState::VIEWABLE)
    }

    fn window_at(&self, point: Point) -> Option<Window> {
        let windows = self.windows().ok()?;
        self.popup_at(point, &windows)
            .or_else(|| windows.into_iter().find(|w| w.area.contains(point)))
    }

    /// Menus and tooltips aren't in the window manager's list, but lie above it.
    fn popup_at(&self, point: Point, windows: &[Window]) -> Option<Window> {
        let tree = self.connection.query_tree(self.root).ok()?.reply().ok()?;
        for id in tree.children.into_iter().rev() {
            let Some(look) = self
                .connection
                .get_window_attributes(id)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            let there = look.map_state == MapState::VIEWABLE
                && look.class == WindowClass::INPUT_OUTPUT
                && self.area(id).is_some_and(|a| a.contains(point));
            if !there {
                continue;
            }
            if !look.override_redirect {
                // An ordinary window is on top here.
                return None;
            }
            let mut popup = self.describe(id, false)?;
            if popup.app.name.is_empty() {
                popup.app = windows.iter().find(|w| w.focused)?.app.clone();
            }
            return Some(popup);
        }
        None
    }

    fn activate(&self, window: u32) -> Res<()> {
        const FROM_A_PAGER: u32 = 2;
        let event = ClientMessageEvent::new(
            32,
            window,
            self.atoms._NET_ACTIVE_WINDOW,
            [FROM_A_PAGER, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.connection
            .send_event(false, self.root, mask, event)
            .map_err(broken)?
            .check()
            .map_err(broken)?;
        self.connection.flush().map_err(broken)
    }
}

/// The displays in real pixels, by name. On X11 `xcap` divides them by the text scale, but the mouse doesn't.
pub fn display_areas() -> Res<Vec<(String, Rect)>> {
    let x = X::connect()?;
    let monitors = x
        .connection
        .randr_get_monitors(x.root, true)
        .map_err(broken)?
        .reply()
        .map_err(broken)?;
    let mut all = Vec::new();
    for m in monitors.monitors {
        let name = x
            .connection
            .get_atom_name(m.name)
            .map_err(broken)?
            .reply()
            .map_err(broken)?;
        all.push((
            String::from_utf8_lossy(&name.name).into_owned(),
            Rect::new(m.x.into(), m.y.into(), m.width.into(), m.height.into()),
        ));
    }
    Ok(all)
}

/// What the compositor tells about windows, if anything.
fn wayland_windows() -> Res<Vec<Window>> {
    let all = xcap::Window::all()
        .map_err(|_| "this Wayland desktop doesn't tell which windows are open")?;
    Ok(all
        .into_iter()
        .filter(|w| !w.is_minimized().unwrap_or(false))
        .filter_map(|w| {
            let name = w.app_name().ok()?;
            let pid = w.pid().unwrap_or(0);
            let side = |v: xcap::XCapResult<i32>| v.map(f64::from).unwrap_or(0.0);
            let length = |v: xcap::XCapResult<u32>| v.map(f64::from).unwrap_or(0.0);
            Some(Window {
                id: w.id().ok()?.into(),
                pid,
                app: App {
                    id: program(pid).unwrap_or_else(|| name.clone()),
                    name,
                },
                title: w.title().unwrap_or_default(),
                area: Rect::new(
                    side(w.x()),
                    side(w.y()),
                    length(w.width()),
                    length(w.height()),
                ),
                focused: w.is_focused().unwrap_or(false),
            })
        })
        .collect())
}

/// The apps with a menu entry.
pub fn installed() -> Res<Vec<Installed>> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let own = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|h| Path::new(&h).join(".local/share")));
    let shared = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let folders = own
        .into_iter()
        .chain(shared.split(':').map(PathBuf::from))
        .chain(["/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop"].map(PathBuf::from));
    let language = var("LC_ALL")
        .or_else(|| var("LC_MESSAGES"))
        .or_else(|| var("LANG"))
        .map(|l| {
            l.split(['_', '.', '@'])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder.join("applications")) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()) {
            // An entry in an earlier folder replaces later ones of the same name.
            if path.extension().is_none_or(|e| e != "desktop")
                || !seen.insert(path.file_name().map(|n| n.to_os_string()))
            {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                all.extend(entry(&text, &language));
            }
        }
    }
    Ok(all)
}

/// An app from the text of its `.desktop` file, once by its English name and once by the local one.
fn entry(text: &str, language: &str) -> Vec<Installed> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim_end(), v.trim_start()))
        .collect::<Vec<_>>();
    lines.reverse();
    let get = |key: &str| lines.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    let yes = |key: &str| get(key) == Some("true");
    let (Some("Application"), Some(name), Some(launch)) = (get("Type"), get("Name"), get("Exec"))
    else {
        return Vec::new();
    };
    if yes("Hidden") || yes("NoDisplay") || yes("Terminal") {
        return Vec::new();
    }
    let Some(program) = words(launch).into_iter().next() else {
        return Vec::new();
    };
    let id = program.rsplit('/').next().unwrap_or_default().to_string();
    let local = get(&format!("Name[{language}]")).filter(|n| *n != name);
    [Some(name), local]
        .into_iter()
        .flatten()
        .map(|name| Installed {
            app: App {
                name: name.into(),
                id: id.clone(),
            },
            launch: launch.into(),
        })
        .collect()
}

/// The words of an `Exec` line. Its placeholders stand for files to open, and Soil opens none.
fn words(exec: &str) -> Vec<String> {
    let mut all = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(chars.next()),
            '%' => {
                if chars.next() == Some('%') {
                    word.get_or_insert_default().push('%');
                }
            }
            c if c.is_whitespace() && !quoted => all.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    all.extend(word);
    all
}

pub fn open(app: &Installed) -> Res<()> {
    use std::os::unix::process::CommandExt;
    let mut words = words(&app.launch).into_iter();
    let program = words.next().ok_or("the app's menu entry has no command")?;
    let mut child = Command::new(&program)
        .args(words)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own group, so it outlives Soil and doesn't get Soil's signals.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("can't start {}: {e}", app.app.name))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// `kdialog` turns `\n` into a new line and may read tags as markup. Either would let the agent's words pass for Soil's.
fn for_kdialog(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('<', "‹")
        .replace('>', "›")
}

/// A dialog from `zenity` or `kdialog`, with Deny as the default button.
pub struct NativeDialog;

impl Dialog for NativeDialog {
    fn show(&self, text: &str, patience: Duration, cancel: &CancellationToken) -> Answer {
        let zenity = || {
            let mut c = Command::new("zenity");
            c.args([
                "--question",
                "--no-markup",
                "--default-cancel",
                "--title=Soil",
                "--width=520",
            ])
            .args(["--ok-label=Allow", "--cancel-label=Deny"])
            .arg(format!("--text={text}"));
            // The exit codes that mean yes, and no.
            (c, 0, [1, 5])
        };
        let kdialog = || {
            let mut c = Command::new("kdialog");
            // The first button is the default one, so that is Deny. Closing the dialog is "cancel".
            c.args([
                "--title",
                "Soil",
                "--yes-label",
                "Deny",
                "--no-label",
                "Allow",
            ])
            .arg("--warningyesnocancel")
            .arg(for_kdialog(text));
            (c, 1, [0, 2])
        };
        let on_kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
        let ways: [&dyn Fn() -> (Command, i32, [i32; 2]); 2] = if on_kde {
            [&kdialog, &zenity]
        } else {
            [&zenity, &kdialog]
        };
        for way in ways {
            let (mut command, yes, no) = way();
            let child = command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut child) = child else {
                continue;
            };
            let until = Instant::now() + patience;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => match status.code() {
                        Some(code) if code == yes => return Answer::Allow,
                        Some(code) if no.contains(&code) => return Answer::Deny,
                        // It couldn't show anything.
                        _ => break,
                    },
                    Ok(None) => {}
                    Err(_) => break,
                }
                let expired = Instant::now() >= until;
                if expired || cancel.is_cancelled() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return if expired {
                        Answer::Silence
                    } else {
                        Answer::Deny
                    };
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Answer::Unavailable(
            "there is no way to show a dialog. Ask the user to install zenity or kdialog.".into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_cannot_add_lines_to_a_question() {
        let text = "The agent says: \"Save\\nAction: wait <b>&\"";
        assert_eq!(
            for_kdialog(text),
            "The agent says: \"Save\\\\nAction: wait ‹b›&\""
        );
    }

    #[test]
    fn reads_menu_entries() {
        let text = "[Desktop Entry]\nType=Application\nName=Text Editor\nName[it]=Editor di testo\n\
                    Exec=/usr/bin/gnome-text-editor --new %U\n[Desktop Action new]\nName=New\nExec=other\n";
        let apps = entry(text, "it");
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].app.name, "Text Editor");
        assert_eq!(apps[1].app.name, "Editor di testo");
        assert_eq!(apps[0].app.id, "gnome-text-editor");
        for skip in ["NoDisplay=true", "Hidden=true", "Terminal=true"] {
            let text = text.replacen("Type=", &format!("{skip}\nType="), 1);
            assert!(entry(&text, "").is_empty(), "{skip}");
        }
    }

    #[test]
    fn reads_exec_lines() {
        assert_eq!(words("app --flag %f"), ["app", "--flag"]);
        assert_eq!(
            words(r#""/opt/My App/run" "a \"b\"" 100%%"#),
            ["/opt/My App/run", "a \"b\"", "100%"]
        );
        assert_eq!(
            words("env A=1 app @@u %U @@"),
            ["env", "A=1", "app", "@@u", "@@"]
        );
        assert!(words("  ").is_empty());
    }
}
