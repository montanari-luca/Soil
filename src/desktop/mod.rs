//! The computer, as the rest of Soil sees it. [`real`] drives the actual one; tests use a scripted one.

#[cfg(test)]
pub mod fake;
pub mod real;

use std::time::Duration;

use serde::Serialize;

use crate::frame::Frame;
use crate::geometry::{Point, Rect};
use crate::keys::{Key, Modifier};
use crate::policy::{App, Element};

/// Errors are written for the agent (and the user reading along): what failed and what to do next.
pub type Res<T> = Result<T, String>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Display {
    pub name: String,
    pub area: Rect,
    pub scale: f64,
    pub main: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: u64,
    pub pid: u32,
    pub app: App,
    pub title: String,
    pub area: Rect,
    pub focused: bool,
}

/// What an action would land on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub app: Option<App>,
    pub window: Option<Window>,
    /// `None` when the OS didn't say.
    pub element: Option<Element>,
    /// The button Enter presses in the focused window.
    pub default_button: Option<String>,
}

/// An installed app.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    pub app: App,
    /// What the OS needs to start it.
    pub launch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Whether Soil can see and act. `None` where the OS has no such permission.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub screen_recording: Option<bool>,
    pub accessibility: Option<bool>,
    pub locked: bool,
    /// What doesn't work on this system, in words.
    pub limits: Vec<String>,
}

/// Held while this Soil controls the computer. Dropping it lets another one in.
pub type Claim = Box<dyn std::any::Any + Send>;

pub trait Desktop: Send + Sync {
    fn status(&self) -> Status;
    /// Show the OS's own permission prompts, where it has them.
    fn request_permissions(&self);
    fn claim(&self) -> Res<Claim>;

    fn displays(&self) -> Res<Vec<Display>>;
    fn capture(&self, display: usize) -> Res<Frame>;
    /// Whether captures are quick and silent enough to take several in a row.
    fn captures_freely(&self) -> bool {
        true
    }

    fn windows(&self) -> Res<Vec<Window>>;
    fn target_at(&self, point: Point) -> Target;
    fn focused(&self) -> Target;
    fn bring_to_front(&self, window: &Window) -> Res<()>;

    /// Where the pointer is, or `None` where the OS doesn't tell.
    fn pointer(&self) -> Option<Point>;
    /// Two clicks closer together than this are a double click.
    fn double_click_time(&self) -> Duration {
        Duration::ZERO
    }
    fn move_pointer(&self, to: Point) -> Res<()>;
    fn button(&self, button: Button, down: bool) -> Res<()>;
    fn scroll(&self, direction: Direction, amount: u32) -> Res<()>;
    fn key(&self, key: Key, down: bool) -> Res<()>;
    /// Type a short piece of text without line breaks or tabs.
    fn text(&self, text: &str) -> Res<()>;
    /// Let go of every key and button Soil holds.
    fn release_all(&self);

    fn find_app(&self, name: &str) -> Res<Installed>;
    fn open_app(&self, app: &Installed) -> Res<()>;

    fn read_clipboard(&self) -> Res<String>;
    fn write_clipboard(&self, text: &str) -> Res<()>;
}

/// The first installed app with this name, or an error that suggests close ones.
pub fn pick_app(name: &str, installed: Vec<Installed>) -> Res<Installed> {
    let wanted = name.trim().to_lowercase();
    if let Some(found) = installed
        .iter()
        .find(|i| i.app.name.to_lowercase() == wanted || i.app.id.to_lowercase() == wanted)
    {
        return Ok(found.clone());
    }
    let mut close: Vec<&str> = installed
        .iter()
        .map(|i| i.app.name.as_str())
        .filter(|n| {
            let n = n.to_lowercase();
            n.contains(&wanted) || wanted.contains(&n)
        })
        .collect();
    close.sort_unstable();
    close.dedup();
    close.truncate(8);
    Err(if close.is_empty() {
        format!("no installed app is called \"{name}\"")
    } else {
        format!(
            "no installed app is called \"{name}\". Close names: {}",
            close.join(", ")
        )
    })
}

/// App names only: no paths, no arguments, nothing that reads as a flag.
pub fn check_app_name(name: &str) -> Res<()> {
    let name = name.trim();
    let bad = name.is_empty()
        || name.chars().count() > 100
        || name.starts_with('-')
        || name.contains(['/', '\\', '\n', '\r', '\0', '"', '|', '<', '>']);
    if bad {
        return Err("open_app takes the name of an installed app, such as TextEdit. Paths and command lines don't work.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(names: &[&str]) -> Vec<Installed> {
        names
            .iter()
            .map(|n| Installed {
                app: App {
                    name: (*n).into(),
                    id: format!("id.{n}"),
                },
                launch: (*n).into(),
            })
            .collect()
    }

    #[test]
    fn finds_apps_by_name_or_id() {
        let apps = installed(&["Notes", "TextEdit"]);
        assert_eq!(
            pick_app(" textedit ", apps.clone()).unwrap().launch,
            "TextEdit"
        );
        assert_eq!(pick_app("id.notes", apps).unwrap().launch, "Notes");
    }

    #[test]
    fn suggests_close_names() {
        let e = pick_app("Code", installed(&["Visual Studio Code", "Xcode", "Notes"])).unwrap_err();
        assert!(e.contains("Visual Studio Code, Xcode"), "{e}");
        assert!(!e.contains("Notes"), "{e}");
    }

    #[test]
    fn refuses_paths_and_flags() {
        for name in [
            "",
            "/bin/sh",
            "C:\\Windows\\cmd.exe",
            "-n",
            "--args",
            "a\nb",
            "calc | x",
        ] {
            assert!(check_app_name(name).is_err(), "{name}");
        }
        assert!(check_app_name("Visual Studio Code").is_ok());
    }
}
