//! Soil against the real screen, mouse and keyboard. It takes the computer over for about half a minute, so it only
//! runs when asked:
//!
//! ```sh
//! SOIL_LIVE=1 cargo test --test live
//! ```
//!
//! A window of its own reports the input that arrives. Nothing else on the computer is clicked or typed into.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use base64::Engine;
use enigo::{Coordinate, Enigo, Mouse, Settings};
use image::RgbaImage;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId, WindowLevel};

const WIDTH: f64 = 600.0;
const HEIGHT: f64 = 360.0;

/// Something to aim at.
#[derive(Clone, Copy)]
struct Square {
    left: f64,
    top: f64,
    color: [u8; 3],
}

const SIZE: f64 = 40.0;
const RED: Square = Square {
    left: 100.0,
    top: 100.0,
    color: [255, 0, 0],
};
const BLUE: Square = Square {
    left: 440.0,
    top: 220.0,
    color: [0, 0, 255],
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    button: MouseButton,
    down: bool,
    x: f64,
    y: f64,
    modifiers: ModifiersState,
}

#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Ready,
    Button(Press),
    Dragged,
    Key {
        /// What it typed, for keys without a name of their own.
        text: String,
        key: Key,
        modifiers: ModifiersState,
    },
    /// Positive is up.
    Wheel(f64),
}

fn main() {
    if std::env::var("SOIL_LIVE").as_deref() != Ok("1") {
        println!("live: skipped. It takes over the mouse and keyboard; set SOIL_LIVE=1 to run it.");
        return;
    }
    let (send, seen) = channel();
    let mut events = EventLoop::builder();
    #[cfg(windows)]
    join_halves(&mut events, send.clone());
    let events = events.build().expect("an event loop");
    std::thread::spawn(move || {
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(check(&seen));
        }));
        std::process::exit(i32::from(run.is_err()));
    });
    let mut target = TestWindow {
        surface: None,
        send,
        at: (0.0, 0.0),
        pressed: false,
        modifiers: ModifiersState::empty(),
        dots: Vec::new(),
    };
    events.run_app(&mut target).expect("the test window runs");
}

/// Windows delivers a character like an emoji in two halves, a message each. winit drops both, so they are put
/// together here, from the messages every app gets.
#[cfg(windows)]
fn join_halves(events: &mut winit::event_loop::EventLoopBuilder<()>, send: Sender<Seen>) {
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_CHAR};
    use winit::platform::windows::EventLoopBuilderExtWindows;

    let mut first = None;
    events.with_msg_hook(move |message| {
        // SAFETY: winit passes the message it is about to deliver.
        let message = unsafe { &*message.cast::<MSG>() };
        if message.message == WM_CHAR {
            let unit = message.wParam.0 as u16;
            match first.take() {
                _ if (0xD800..0xDC00).contains(&unit) => first = Some(unit),
                Some(half) => {
                    let text = String::from_utf16_lossy(&[half, unit]);
                    let _ = send.send(Seen::Key {
                        key: Key::Character(text.as_str().into()),
                        text,
                        modifiers: ModifiersState::empty(),
                    });
                }
                None => {}
            }
        }
        false
    });
}

// ---------------------------------------------------------------------------------------------------------
// The checks.

struct Soil {
    client: RunningService<RoleClient, ClientConfig>,
}

struct Reply {
    text: String,
    image: Option<RgbaImage>,
    failed: bool,
}

impl Soil {
    async fn start() -> Self {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_soil"));
        command.args(["--mode", "autopilot", "--image-format", "png"]);
        let transport = TokioChildProcess::new(command).expect("soil starts");
        let client = ClientConfig::default()
            .serve(transport)
            .await
            .expect("soil speaks MCP");
        Self { client }
    }

    async fn call(&self, tool: &'static str, mut arguments: Value) -> Reply {
        if !["screenshot", "wait", "screen_info", "list_windows"].contains(&tool) {
            arguments["intent"] = "Test Soil".into();
            arguments["risky"] = false.into();
        }
        let started = Instant::now();
        let params =
            CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
        let result = self.client.call_tool(params).await.expect("a result");
        let text = result
            .content
            .iter()
            .find_map(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let image = result.content.iter().find_map(|c| c.as_image()).map(|i| {
            let data = base64::engine::general_purpose::STANDARD
                .decode(&i.data)
                .unwrap();
            image::load_from_memory(&data).unwrap().to_rgba8()
        });
        println!(
            "  {tool} ({} ms): {}",
            started.elapsed().as_millis(),
            text.lines().next().unwrap_or_default()
        );
        Reply {
            text,
            image,
            failed: result.is_error == Some(true),
        }
    }
}

/// The middle of a square in a picture, in pixels.
fn find(image: &RgbaImage, square: Square) -> Option<(f64, f64)> {
    // Displays shift colors a little, so "mostly red" has to do.
    let close = |x: u32, y: u32| {
        let p = image.get_pixel(x, y);
        (0..3).all(|i| {
            if square.color[i] > 128 {
                p[i] > 180
            } else {
                p[i] < 90
            }
        })
    };
    let (width, height) = image.dimensions();
    let mut visited = vec![false; (width * height) as usize];
    let mut largest = None;
    for start in 0..width * height {
        // One area of touching pixels at a time: a desktop has other red things, like the badges in a Dock.
        let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
        let mut pixels = 0_u32;
        let mut next = vec![(start % width, start / width)];
        while let Some((x, y)) = next.pop() {
            let visited = &mut visited[(y * width + x) as usize];
            if *visited || !close(x, y) {
                continue;
            }
            *visited = true;
            pixels += 1;
            (left, right) = (left.min(x), right.max(x));
            (top, bottom) = (top.min(y), bottom.max(y));
            next.extend((x > 0).then(|| (x - 1, y)));
            next.extend((y > 0).then(|| (x, y - 1)));
            next.extend((x + 1 < width).then_some((x + 1, y)));
            next.extend((y + 1 < height).then_some((x, y + 1)));
        }
        if pixels == 0 {
            continue;
        }
        let (across, down) = (right - left + 1, bottom - top + 1);
        let solid = f64::from(pixels) >= 0.95 * f64::from(across * down);
        if across >= 12 && across.abs_diff(down) <= 3 && solid {
            let middle = (
                f64::from(left) + f64::from(across) / 2.0,
                f64::from(top) + f64::from(down) / 2.0,
            );
            largest = largest.max(Some((pixels, middle.0 as u32, middle.1 as u32)));
        }
    }
    largest.map(|(_, x, y)| (f64::from(x), f64::from(y)))
}

fn drain(seen: &Receiver<Seen>) -> Vec<Seen> {
    std::thread::sleep(Duration::from_millis(200));
    seen.try_iter().collect()
}

fn presses(events: &[Seen]) -> Vec<Press> {
    events
        .iter()
        .filter_map(|e| match e {
            Seen::Button(press) => Some(*press),
            _ => None,
        })
        .collect()
}

fn typed(events: &[Seen]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            Seen::Key { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn count(events: &[Seen], named: NamedKey) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Seen::Key { key: Key::Named(n), .. } if *n == named))
        .count()
}

fn wheel(events: &[Seen]) -> f64 {
    events
        .iter()
        .filter_map(|e| match e {
            Seen::Wheel(y) => Some(*y),
            _ => None,
        })
        .sum()
}

#[track_caller]
fn lands_on(square: Square, press: Press) {
    let (x, y) = (square.left + SIZE / 2.0, square.top + SIZE / 2.0);
    assert!(
        (press.x - x).abs() <= 2.0 && (press.y - y).abs() <= 2.0,
        "landed on {}, {} instead of {x}, {y}",
        press.x,
        press.y
    );
}

async fn check(seen: &Receiver<Seen>) {
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(20)),
        Ok(Seen::Ready),
        "the test window opens"
    );
    std::thread::sleep(Duration::from_millis(800));
    let soil = Soil::start().await;

    println!("two Soils take pictures in turn");
    let other = Soil::start().await;
    for one in [&other, &soil, &other, &soil] {
        let started = Instant::now();
        assert!(one.call("screenshot", json!({})).await.image.is_some());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "one blocks the other"
        );
    }
    drop(other);

    println!("a click lands on what the image shows");
    let shot = soil.call("screenshot", json!({})).await;
    let shot = shot.image.expect("an image");
    let (rx, ry) = find(&shot, RED).expect("the red square is in the screenshot");
    let (bx, by) = find(&shot, BLUE).expect("the blue square is in the screenshot");
    drain(seen);
    let after = soil.call("click", json!({"x": rx, "y": ry})).await;
    assert!(
        !after.failed && after.text.contains("changed"),
        "{}",
        after.text
    );
    let got = presses(&drain(seen));
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].button, MouseButton::Left);
    assert!(got[0].down && !got[1].down);
    lands_on(RED, got[0]);

    println!("a click in a zoomed image lands there too");
    let region = json!({"region": [bx - 60.0, by - 40.0, 120.0, 80.0]});
    let zoomed = soil.call("screenshot", region).await;
    let zoomed = zoomed.image.expect("a zoomed image");
    let (zx, zy) = find(&zoomed, BLUE).expect("the blue square is in the zoomed image");
    let click = json!({"x": zx, "y": zy, "button": "right", "modifiers": ["shift"]});
    soil.call("click", click).await;
    let got = presses(&drain(seen));
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].button, MouseButton::Right);
    assert!(got[0].modifiers.shift_key(), "shift was held: {got:?}");
    lands_on(BLUE, got[0]);

    println!("text arrives complete");
    let text = "Perché no? \"Ünïcode\" <tag> & 100% ok, 1234567890 — fine 👋 done";
    soil.call("type_text", json!({"text": text})).await;
    assert_eq!(typed(&drain(seen)), text);
    soil.call("type_text", json!({"text": "one\ntwo\tthree"}))
        .await;
    let events = drain(seen);
    assert_eq!(count(&events, NamedKey::Enter), 1, "{events:?}");
    assert_eq!(count(&events, NamedKey::Tab), 1, "{events:?}");
    assert_eq!(typed(&events), "onetwothree");

    println!("shortcuts carry their modifiers");
    soil.call("press_keys", json!({"keys": "ctrl+shift+k"}))
        .await;
    let events = drain(seen);
    let pressed = events.iter().any(|e| match e {
        Seen::Key {
            key: Key::Character(c),
            modifiers,
            ..
        } => c.eq_ignore_ascii_case("k") && modifiers.control_key() && modifiers.shift_key(),
        _ => false,
    });
    assert!(pressed, "{events:?}");
    soil.call("press_keys", json!({"keys": "down", "repeat": 3}))
        .await;
    assert_eq!(count(&drain(seen), NamedKey::ArrowDown), 3);

    println!("scrolling down goes down");
    let scroll = |direction: &str| json!({"x": rx, "y": ry, "direction": direction, "amount": 3});
    soil.call("scroll", scroll("down")).await;
    assert!(wheel(&drain(seen)) < 0.0);
    soil.call("scroll", scroll("up")).await;
    assert!(wheel(&drain(seen)) > 0.0);

    println!("a drag presses here and lets go there");
    soil.call("drag", json!({"from": [rx, ry], "to": [bx, by]}))
        .await;
    let events = drain(seen);
    let got = presses(&events);
    assert_eq!(got.len(), 2, "{got:?}");
    lands_on(RED, got[0]);
    lands_on(BLUE, got[1]);
    let steps = events.iter().filter(|e| **e == Seen::Dragged).count();
    assert!(steps >= 5, "{steps} steps");

    println!("the window is listed");
    let windows = soil.call("list_windows", json!({})).await;
    assert!(
        windows.text.contains("Soil test window"),
        "{}",
        windows.text
    );

    // The clipboard may hold something that can't be put back as text, so only where nobody minds.
    if std::env::var_os("CI").is_some() {
        println!("the clipboard goes both ways");
        soil.call("clipboard_write", json!({"text": "è 👋\nline"}))
            .await;
        let read = soil.call("clipboard_read", json!({})).await;
        assert!(read.text.contains("è 👋\nline"), "{}", read.text);
    }

    println!("the user takes over");
    let mut hand = Enigo::new(&Settings::default()).expect("a hand to move the mouse with");
    let (px, py) = hand.location().unwrap();
    hand.move_mouse(px - 80, py - 60, Coordinate::Abs).unwrap();
    drain(seen);
    let click = json!({"x": rx, "y": ry});
    let paused = soil.call("click", click.clone()).await;
    assert!(
        paused
            .text
            .starts_with("Nothing was done: the user moved the pointer"),
        "{}",
        paused.text
    );
    assert!(presses(&drain(seen)).is_empty());
    soil.call("click", click.clone()).await;
    assert_eq!(presses(&drain(seen)).len(), 2);
    hand.move_mouse(0, 0, Coordinate::Abs).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let stopped = soil.call("click", click).await;
    hand.move_mouse(px, py, Coordinate::Abs).unwrap();
    assert!(
        stopped.failed && stopped.text.contains("top-left corner"),
        "{}",
        stopped.text
    );
    assert!(presses(&drain(seen)).is_empty());

    soil.client.cancel().await.expect("soil ends");
    println!("live: everything passed");
}

// ---------------------------------------------------------------------------------------------------------
// The window.

type Surface = softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>;

struct TestWindow {
    surface: Option<Surface>,
    send: Sender<Seen>,
    at: (f64, f64),
    pressed: bool,
    modifiers: ModifiersState,
    /// Where the mouse was pressed: painted, so a click changes the screen.
    dots: Vec<(f64, f64)>,
}

impl TestWindow {
    fn paint(&mut self) {
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let (size, scale) = (
            surface.window().inner_size(),
            surface.window().scale_factor(),
        );
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        surface.resize(width, height).unwrap();
        let mut pixels = surface.buffer_mut().unwrap();
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let x = f64::from(i as u32 % size.width) / scale;
            let y = f64::from(i as u32 / size.width) / scale;
            let square = [RED, BLUE].into_iter().find(|s| {
                (s.left..s.left + SIZE).contains(&x) && (s.top..s.top + SIZE).contains(&y)
            });
            // Below the click, so the squares keep their shape.
            let dot = self
                .dots
                .iter()
                .any(|(dx, dy)| (x - dx).abs() < 8.0 && (y - dy - 50.0).abs() < 8.0);
            let [r, g, b] = match square {
                Some(s) => s.color,
                None if dot => [0, 120, 0],
                None => [225, 225, 225],
            };
            *pixel = u32::from_be_bytes([0, r, g, b]);
        }
        pixels.present().unwrap();
    }

    fn tell(&self, seen: Seen) {
        let _ = self.send.send(seen);
    }
}

impl ApplicationHandler for TestWindow {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let look = Window::default_attributes()
            .with_title("Soil test window")
            .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        let window = Rc::new(events.create_window(look).expect("a window"));
        window.focus_window();
        let context =
            softbuffer::Context::new(events.owned_display_handle()).expect("a drawing context");
        self.surface = Some(Surface::new(&context, window.clone()).expect("something to draw on"));
        window.request_redraw();
        self.tell(Seen::Ready);
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(window) = self.surface.as_ref().map(|s| s.window().clone()) else {
            return;
        };
        match event {
            WindowEvent::RedrawRequested => self.paint(),
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f64>(window.scale_factor());
                self.at = (at.x, at.y);
                if self.pressed {
                    self.tell(Seen::Dragged);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.pressed = state == ElementState::Pressed;
                if self.pressed {
                    self.dots.push(self.at);
                    window.request_redraw();
                }
                self.tell(Seen::Button(Press {
                    button,
                    down: self.pressed,
                    x: self.at.0,
                    y: self.at.1,
                    modifiers: self.modifiers,
                }));
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let named = matches!(event.logical_key, Key::Named(n) if n != NamedKey::Space);
                self.tell(Seen::Key {
                    text: event
                        .text
                        .filter(|_| !named)
                        .map(|t| t.to_string())
                        .unwrap_or_default(),
                    key: event.logical_key,
                    modifiers: self.modifiers,
                });
            }
            WindowEvent::MouseWheel { delta, .. } => self.tell(Seen::Wheel(match delta {
                MouseScrollDelta::LineDelta(_, y) => y.into(),
                MouseScrollDelta::PixelDelta(p) => p.y,
            })),
            _ => {}
        }
    }
}
