//! A scripted computer: it records every input and draws what the test asks for.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use image::{Rgba, RgbaImage};

use super::*;

#[derive(Default)]
pub struct Script {
    pub status: Status,
    pub inputs: Vec<String>,
    pub pointer: Option<Point>,
    /// The next positions the pointer reports, before it settles on `pointer`: the user's hand.
    pub user_moves: VecDeque<Point>,
    pub under_pointer: Target,
    pub focused: Target,
    /// Painted into the frame, so every input changes the screen.
    pub color: u8,
    pub still: bool,
    pub clipboard: String,
    pub claimed: Arc<AtomicBool>,
    pub held: Vec<String>,
    pub fronted: Vec<u64>,
    /// Fail the next input with this.
    pub fail_input: Option<String>,
}

pub struct Fake(pub Mutex<Script>);

impl Fake {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Script {
            pointer: Some(Point::new(500.0, 400.0)),
            under_pointer: target("Notes", "com.apple.Notes", 1),
            focused: target("Notes", "com.apple.Notes", 1),
            ..Script::default()
        })))
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Script) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }

    pub fn inputs(&self) -> Vec<String> {
        self.with(|s| s.inputs.clone())
    }

    fn input(&self, what: String) -> Res<()> {
        self.with(|s| {
            if let Some(e) = s.fail_input.take() {
                return Err(e);
            }
            s.inputs.push(what);
            if !s.still {
                s.color = s.color.wrapping_add(40);
            }
            Ok(())
        })
    }
}

pub fn target(name: &str, id: &str, window: u64) -> Target {
    let app = App {
        name: name.into(),
        id: id.into(),
    };
    Target {
        app: Some(app.clone()),
        window: Some(Window {
            id: window,
            pid: 42,
            app,
            title: format!("{name} window"),
            area: Rect::new(100.0, 100.0, 800.0, 600.0),
            focused: true,
        }),
        element: None,
        default_button: None,
    }
}

struct Lease(Arc<AtomicBool>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Desktop for Fake {
    fn status(&self) -> Status {
        self.with(|s| s.status.clone())
    }

    fn request_permissions(&self) {
        self.with(|s| s.inputs.push("request permissions".into()));
    }

    fn claim(&self) -> Res<Claim> {
        let claimed = self.with(|s| s.claimed.clone());
        if claimed.swap(true, Ordering::SeqCst) {
            return Err("another app is controlling this computer through Soil".into());
        }
        Ok(Box::new(Lease(claimed)))
    }

    fn displays(&self) -> Res<Vec<Display>> {
        Ok(vec![
            Display {
                name: "Main".into(),
                area: Rect::new(0.0, 0.0, 1000.0, 800.0),
                scale: 2.0,
                main: true,
            },
            Display {
                name: "Side".into(),
                area: Rect::new(-500.0, 0.0, 500.0, 400.0),
                scale: 1.0,
                main: false,
            },
        ])
    }

    fn capture(&self, display: usize) -> Res<Frame> {
        let d = self.displays()?.remove(display);
        let color = self.with(|s| s.color);
        let mut image = RgbaImage::from_pixel(
            (d.area.width * d.scale) as u32,
            (d.area.height * d.scale) as u32,
            Rgba([240, 240, 240, 255]),
        );
        for y in 200..280 {
            for x in 200..360 {
                image.put_pixel(x, y, Rgba([color, 0, 0, 255]));
            }
        }
        Ok(Frame {
            display,
            area: d.area,
            image,
        })
    }

    fn windows(&self) -> Res<Vec<Window>> {
        Ok(self
            .with(|s| s.focused.window.clone())
            .into_iter()
            .collect())
    }

    fn target_at(&self, _: Point) -> Target {
        self.with(|s| s.under_pointer.clone())
    }

    fn focused(&self) -> Target {
        self.with(|s| s.focused.clone())
    }

    fn bring_to_front(&self, window: &Window) -> Res<()> {
        self.with(|s| {
            s.fronted.push(window.id);
            s.focused.window = Some(window.clone());
            s.focused.app = Some(window.app.clone());
        });
        Ok(())
    }

    fn pointer(&self) -> Option<Point> {
        self.with(|s| {
            if let Some(p) = s.user_moves.pop_front() {
                s.pointer = Some(p);
            }
            s.pointer
        })
    }

    fn move_pointer(&self, to: Point) -> Res<()> {
        self.with(|s| s.pointer = Some(to));
        self.input(format!("move {} {}", to.x, to.y))
    }

    fn button(&self, button: Button, down: bool) -> Res<()> {
        let name = format!("{button:?}");
        self.with(|s| {
            s.held.retain(|h| *h != name);
            if down {
                s.held.push(name.clone());
            }
        });
        self.input(format!("{name} {}", if down { "down" } else { "up" }))
    }

    fn scroll(&self, direction: Direction, amount: u32) -> Res<()> {
        self.input(format!("scroll {direction:?} {amount}"))
    }

    fn key(&self, key: Key, down: bool) -> Res<()> {
        let name = format!("{key:?}");
        self.with(|s| {
            s.held.retain(|h| *h != name);
            if down {
                s.held.push(name.clone());
            }
        });
        self.input(format!("{name} {}", if down { "down" } else { "up" }))
    }

    fn text(&self, text: &str) -> Res<()> {
        self.input(format!("text {text}"))
    }

    fn release_all(&self) {
        self.with(|s| s.held.clear());
    }

    fn find_app(&self, name: &str) -> Res<Installed> {
        let app = |name: &str, id: &str| Installed {
            app: App {
                name: name.into(),
                id: id.into(),
            },
            launch: name.into(),
        };
        pick_app(
            name,
            vec![
                app("TextEdit", "com.apple.TextEdit"),
                app("Terminal", "com.apple.Terminal"),
            ],
        )
    }

    fn open_app(&self, app: &Installed) -> Res<()> {
        self.input(format!("open {}", app.launch))
    }

    fn read_clipboard(&self) -> Res<String> {
        Ok(self.with(|s| s.clipboard.clone()))
    }

    fn write_clipboard(&self, text: &str) -> Res<()> {
        self.with(|s| s.clipboard = text.into());
        self.input("clipboard".into())
    }
}
