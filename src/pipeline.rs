//! What happens between a tool call and its answer: checks, the user's say, the action itself, and the screenshot
//! that shows what came of it. Everything here blocks, so it runs off the async threads.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use unicode_segmentation::UnicodeSegmentation;

use crate::ask::{Answer, Asker, Control, Question};
use crate::desktop::{Button, Claim, Desktop, Direction, Installed, Target, Window};
use crate::frame::{Change, Encoded, Frame, ImageFormat};
use crate::geometry::{Point, Rect, View};
use crate::keys::{Chord, Key, Modifier};
use crate::policy::{self, Deed, Facts, Mode, Role, clip};
use crate::takeover::{CornerWatch, Rest, RestWatch, moved_by_user};
use crate::tools::{Action, ActionCall};

#[derive(Debug, Clone)]
pub struct Settings {
    pub mode: Mode,
    pub ask_timeout: Duration,
    pub max_edge: u32,
    pub format: ImageFormat,
    /// How long a call may take in all.
    pub budget: Duration,
}

/// Hosts commonly give up on a call after 60 seconds.
pub const BUDGET: Duration = Duration::from_secs(55);
/// What acting and settling need after the last wait.
const RESERVE: Duration = Duration::from_secs(5);
const SETTLE_AT_LEAST: Duration = Duration::from_millis(150);
const SETTLE_AT_MOST: Duration = Duration::from_secs(2);
/// Without an action for this long, another Soil may take over.
const IDLE: Duration = Duration::from_secs(60);
/// How long an answer that comes with a second call may take.
const OPEN_FOR: Duration = Duration::from_secs(5 * 60);
/// How long a yes stays good for an action that couldn't run.
const YES_LASTS: Duration = Duration::from_secs(2 * 60);
const TICK: Duration = Duration::from_millis(100);
/// The most clipboard text sent back.
const MAX_CLIPBOARD: usize = 15_000;

const STOPPED: &str = "The user stopped Soil by pushing the pointer into the top-left corner of the screen. Every tool \
                       refuses until Soil is restarted. Tell the user, and don't try another way.";

/// What goes back to the agent.
#[derive(Debug, Clone)]
pub struct Reply {
    pub text: String,
    pub image: Option<Encoded>,
    pub failed: bool,
}

impl Reply {
    fn failed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image: None,
            failed: true,
        }
    }
}

#[derive(Debug)]
pub enum Outcome {
    Done(Reply),
    /// The host asks the user, then repeats the call with this handle.
    Waiting {
        handle: String,
        question: String,
    },
}

/// The second call of a question the host asked.
#[derive(Debug, Clone)]
pub struct Resume {
    pub handle: String,
    pub allowed: bool,
}

/// Why an action ends early.
enum End {
    Failed(String),
    /// Nothing was done and the agent should look at the screen as it is now.
    LookAgain(String),
}

impl From<String> for End {
    fn from(text: String) -> Self {
        End::Failed(text)
    }
}

impl From<&str> for End {
    fn from(text: &str) -> Self {
        End::Failed(text.into())
    }
}

/// An action with everything looked up: screen positions instead of pixels, an app instead of a name.
#[derive(Debug, Clone)]
enum Work {
    Click {
        at: Point,
        button: Button,
        count: u32,
        modifiers: Vec<Modifier>,
    },
    Move {
        at: Point,
    },
    Drag {
        from: Point,
        to: Point,
        button: Button,
    },
    Scroll {
        at: Point,
        direction: Direction,
        amount: u32,
    },
    Type {
        text: String,
    },
    Keys {
        chord: Chord,
        repeat: u32,
    },
    OpenApp(Installed),
    ReadClipboard,
    WriteClipboard {
        text: String,
    },
}

impl Work {
    /// Where the pointer goes first.
    fn point(&self) -> Option<Point> {
        match self {
            Work::Click { at, .. } | Work::Move { at } | Work::Scroll { at, .. } => Some(*at),
            Work::Drag { from, .. } => Some(*from),
            _ => None,
        }
    }

    /// Whether it lands on whatever has the keyboard focus.
    fn is_keyboard(&self) -> bool {
        matches!(self, Work::Type { .. } | Work::Keys { .. })
    }

    fn describe(&self) -> String {
        match self {
            Work::Click {
                button,
                count,
                modifiers,
                ..
            } => {
                let held: String = modifiers.iter().map(|m| format!("{}+", m.name())).collect();
                let times = match count {
                    2 => "double ",
                    3 => "triple ",
                    _ => "",
                };
                format!(
                    "{held}{times}click with the {} button",
                    format!("{button:?}").to_lowercase()
                )
            }
            Work::Move { .. } => "move the pointer".into(),
            Work::Drag { .. } => "drag".into(),
            Work::Scroll { direction, .. } => {
                format!("scroll {}", format!("{direction:?}").to_lowercase())
            }
            Work::Type { .. } => "type text".into(),
            Work::Keys { chord, repeat: 1 } => format!("press {chord}"),
            Work::Keys { chord, repeat } => format!("press {chord} {repeat} times"),
            Work::OpenApp(app) => format!("open {}", app.app.name),
            Work::ReadClipboard => "read the clipboard".into(),
            Work::WriteClipboard { .. } => "replace the clipboard".into(),
        }
    }
}

struct Pending {
    call: String,
    work: Work,
    before: Before,
    question: Question,
    expires: Instant,
}

/// The screen as it was when the user was asked.
struct Before {
    target: Target,
    /// The window with the keyboard focus.
    front: Option<Window>,
}

/// Menus close when the question takes the focus, so their items could never be clicked. The yes stays good for the
/// same thing once, for a short time.
struct UnusedYes {
    question: Question,
    expires: Instant,
}

#[derive(Default)]
struct State {
    /// The last image the agent got.
    view: Option<View>,
    /// The last full picture of a display, to tell what changed.
    seen: Option<Frame>,
    /// Where Soil left the pointer.
    pointer: Option<Point>,
    claim: Option<Claim>,
    last_action: Option<Instant>,
    /// What Soil put on the clipboard, as a hash.
    clipboard: Option<u64>,
    pending: HashMap<String, Pending>,
    /// A yes whose action never ran, because the screen changed while the user answered.
    unused_yes: Option<UnusedYes>,
    last_click: Option<Instant>,
    asked_permissions: bool,
    watching: bool,
    #[cfg(test)]
    between_calls: u32,
}

struct Inner {
    desktop: Arc<dyn Desktop>,
    settings: Settings,
    /// One action at a time.
    turn: Mutex<()>,
    state: Mutex<State>,
    stopped: AtomicBool,
    shutdown: CancellationToken,
}

#[derive(Clone)]
pub struct Soil(Arc<Inner>);

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Lets go of everything Soil holds, however the action ends.
struct Release<'a>(&'a dyn Desktop);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

impl Soil {
    pub fn new(desktop: Arc<dyn Desktop>, settings: Settings, shutdown: CancellationToken) -> Self {
        Self(Arc::new(Inner {
            desktop,
            settings,
            turn: Mutex::new(()),
            state: Mutex::default(),
            stopped: AtomicBool::new(false),
            shutdown,
        }))
    }

    fn desktop(&self) -> &dyn Desktop {
        &*self.0.desktop
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    // -----------------------------------------------------------------------------------------------------
    // Looking.

    pub fn screenshot(&self, display: Option<usize>, region: Option<[f64; 4]>) -> Reply {
        let look = || -> Result<Reply, String> {
            self.ready(false)?;
            if let Some(region) = region {
                let view = self
                    .state()
                    .view
                    .ok_or("take a full screenshot before zooming in")?;
                let area = view.region(region)?;
                let frame = self.desktop().capture(view.display)?;
                let part = frame
                    .crop(area)
                    .ok_or("that region isn't on the screen any more")?;
                let image = self.show(&part)?;
                let text = format!(
                    "A part of display {}, {} x {} pixels. Positions now refer to this image; take a full screenshot \
                     to go back.",
                    view.display + 1,
                    image.width,
                    image.height
                );
                return Ok(Reply {
                    text,
                    image: Some(image),
                    failed: false,
                });
            }
            let index = self.display_index(display)?;
            let frame = self.desktop().capture(index)?;
            let image = self.show(&frame)?;
            let text = format!(
                "Display {}, {} x {} pixels.",
                index + 1,
                image.width,
                image.height
            );
            self.state().seen = Some(frame);
            Ok(Reply {
                text,
                image: Some(image),
                failed: false,
            })
        };
        look().unwrap_or_else(Reply::failed)
    }

    pub fn wait(&self, seconds: f64, cancel: &CancellationToken) -> Reply {
        let until = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < until {
            if let Err(e) = self.keep_going(cancel) {
                return Reply::failed(e);
            }
            sleep(TICK.min(until.saturating_duration_since(Instant::now())));
        }
        self.screenshot(None, None)
    }

    pub fn screen_info(&self) -> Reply {
        if self.is_stopped() {
            return Reply::failed(STOPPED);
        }
        let status = self.desktop().status();
        let displays: Vec<_> = self
            .desktop()
            .displays()
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(i, d)| json!({"number": i + 1, "name": d.name, "area": d.area, "scale": d.scale, "main": d.main}))
            .collect();
        let focused = self.desktop().focused();
        let view = self.state().view;
        let pointer = self.desktop().pointer();
        let info = json!({
            "mode": self.0.settings.mode.name(),
            "displays": displays,
            "pointer_in_last_image": pointer.and_then(|p| view?.to_image(&Rect::new(p.x, p.y, 1.0, 1.0)))
                .map(|[x, y, ..]| [x, y]),
            "focused": {
                "app": focused.app.map(|a| a.name),
                "window": focused.window.map(|w| clip(&w.title, 120)),
            },
            "permissions": {
                "screen_recording": status.screen_recording,
                "accessibility": status.accessibility,
            },
            "locked": status.locked,
            "limits": status.limits,
        });
        Reply {
            text: serde_json::to_string_pretty(&info).unwrap_or_default(),
            image: None,
            failed: false,
        }
    }

    pub fn list_windows(&self) -> Reply {
        let list = || -> Result<String, String> {
            self.ready(false)?;
            let windows = self.desktop().windows()?;
            if windows.is_empty() {
                return Ok("No windows are open.".into());
            }
            let view = self.state().view;
            Ok(windows
                .iter()
                .take(60)
                .map(|w| {
                    let place = match view.map(|v| v.to_image(&w.area)) {
                        Some(Some([x, y, width, height])) => {
                            format!(" | {width} x {height} at {x}, {y} in the last image")
                        }
                        Some(None) => " | not in the last image".into(),
                        None => String::new(),
                    };
                    format!(
                        "{} | \"{}\"{place}{}",
                        clip(&w.app.name, 60),
                        clip(&w.title, 120),
                        if w.focused { " | focused" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        };
        match list() {
            Ok(text) => Reply {
                text,
                image: None,
                failed: false,
            },
            Err(e) => Reply::failed(e),
        }
    }

    /// The display to look at, from a number counted from 1: the given one, else the last one seen, else the main one.
    fn display_index(&self, number: Option<usize>) -> Result<usize, String> {
        let displays = self.desktop().displays()?;
        if let Some(number) = number {
            return if (1..=displays.len()).contains(&number) {
                Ok(number - 1)
            } else {
                Err(format!(
                    "there is no display {number}: they are numbered 1 to {}",
                    displays.len()
                ))
            };
        }
        let last = self
            .state()
            .view
            .map(|v| v.display)
            .filter(|d| *d < displays.len());
        Ok(last.unwrap_or_else(|| displays.iter().position(|d| d.main).unwrap_or(0)))
    }

    /// Encode a frame for the agent. Its positions refer to it from now on.
    fn show(&self, frame: &Frame) -> Result<Encoded, String> {
        let image = frame.encode(self.0.settings.max_edge, self.0.settings.format)?;
        self.state().view = Some(View {
            display: frame.display,
            area: frame.area,
            width: image.width,
            height: image.height,
        });
        Ok(image)
    }

    // -----------------------------------------------------------------------------------------------------
    // Acting.

    /// Run an action. `call` identifies the tool and its exact arguments.
    pub fn act(
        &self,
        action: &ActionCall,
        call: &str,
        resume: Option<Resume>,
        asker: &dyn Asker,
        cancel: &CancellationToken,
    ) -> Outcome {
        let deadline = Instant::now() + self.0.settings.budget;
        let turn = loop {
            match self.0.turn.try_lock() {
                Ok(turn) => break turn,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
            if Instant::now() + RESERVE >= deadline {
                return Outcome::Done(Reply::failed(
                    "Another action is still running. Try again in a moment.",
                ));
            }
            if let Err(e) = self.keep_going(cancel) {
                return Outcome::Done(Reply::failed(e));
            }
            sleep(Duration::from_millis(50));
        };
        let result = self.act_in_turn(action, call, resume, asker, deadline, cancel);
        self.state().last_action = Some(Instant::now());
        drop(turn);
        match result {
            Ok(outcome) => outcome,
            Err(End::Failed(text)) => Outcome::Done(Reply::failed(text)),
            Err(End::LookAgain(why)) => {
                let mut reply = self.screenshot(None, None);
                // Not marked as failed: some hosts drop the image of a failed call, and positions refer to it.
                reply.text = format!("Nothing was done: {why} {}", reply.text);
                Outcome::Done(reply)
            }
        }
    }

    fn act_in_turn(
        &self,
        call: &ActionCall,
        key: &str,
        resume: Option<Resume>,
        asker: &dyn Asker,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Outcome, End> {
        self.ready(true)?;
        let work = match resume {
            Some(resume) => {
                let pending = self.redeem(&resume.handle, key)?;
                if !resume.allowed {
                    return Err(DENIED.into());
                }
                self.claim()?;
                self.after_answer(&pending.work, &pending.before, &pending.question)?;
                pending.work
            }
            None => {
                self.nothing_open()?;
                self.claim()?;
                let work = self.look_up(&call.action)?;
                self.wait_for_user(deadline, cancel)?;
                let target = self.target(&work);
                let question = self
                    .question(call, &work, &target)
                    .filter(|q| !self.already_allowed(q));
                if let Some(question) = question {
                    let front = self.desktop().focused().window;
                    let before = Before { target, front };
                    let left = deadline.saturating_duration_since(Instant::now() + RESERVE);
                    match asker.ask(&question, self.0.settings.ask_timeout.min(left), cancel) {
                        Answer::Allow => self.after_answer(&work, &before, &question)?,
                        Answer::Deny => return Err(DENIED.into()),
                        Answer::Silence => {
                            return Err("The user didn't answer in time, so nothing was done. Ask them before trying \
                                        again."
                                .into());
                        }
                        Answer::Unavailable(why) => {
                            return Err(format!("This action needs the user's permission, and there is no way to ask: {why}").into());
                        }
                        Answer::Later => {
                            let handle = uuid::Uuid::new_v4().to_string();
                            #[cfg(test)]
                            {
                                self.state().between_calls += 1;
                            }
                            let text = question.text();
                            let pending = Pending {
                                call: key.into(),
                                work,
                                before,
                                question,
                                expires: Instant::now() + OPEN_FOR,
                            };
                            self.state().pending.insert(handle.clone(), pending);
                            return Ok(Outcome::Waiting {
                                handle,
                                question: text,
                            });
                        }
                    }
                }
                work
            }
        };
        self.keep_going(cancel)?;
        let said = self.perform(&work, deadline, cancel)?;
        Ok(Outcome::Done(self.settle(&said, work.point(), cancel)?))
    }

    /// Refuse early when nothing can work.
    fn ready(&self, acting: bool) -> Result<(), String> {
        if self.is_stopped() {
            return Err(STOPPED.into());
        }
        let status = self.desktop().status();
        let mut missing = Vec::new();
        if status.screen_recording == Some(false) {
            missing.push("Screen Recording");
        }
        if acting && status.accessibility == Some(false) {
            missing.push("Accessibility");
        }
        if !missing.is_empty() {
            let first = !std::mem::replace(&mut self.state().asked_permissions, true);
            if first {
                self.desktop().request_permissions();
            }
            return Err(format!(
                "macOS hasn't given this app {} permission. Ask the user to turn it on in System Settings, Privacy & \
                 Security, for the app that started Soil, then to restart that app.",
                missing.join(" and ")
            ));
        }
        if status.locked {
            return Err("The screen is locked. Ask the user to unlock it.".into());
        }
        Ok(())
    }

    /// Whether to go on: not stopped, cancelled or shutting down.
    fn keep_going(&self, cancel: &CancellationToken) -> Result<(), String> {
        if self.is_stopped() {
            Err(STOPPED.into())
        } else if cancel.is_cancelled() || self.0.shutdown.is_cancelled() {
            Err("cancelled".into())
        } else {
            Ok(())
        }
    }

    fn claim(&self) -> Result<(), String> {
        let mut state = self.state();
        if state.claim.is_none() {
            state.claim = Some(self.desktop().claim()?);
        }
        state.last_action = Some(Instant::now());
        if !std::mem::replace(&mut state.watching, true) {
            let soil = self.clone();
            std::thread::spawn(move || soil.watch());
        }
        Ok(())
    }

    /// Runs beside everything from the first action on: spots the corner, and lets another Soil in when idle.
    fn watch(&self) {
        let mut corner = CornerWatch::default();
        let mut main: Option<Rect> = None;
        let mut checked = Instant::now();
        while !self.0.shutdown.is_cancelled() {
            if main.is_none() || checked.elapsed() > Duration::from_secs(5) {
                checked = Instant::now();
                main = self
                    .desktop()
                    .displays()
                    .ok()
                    .and_then(|all| all.iter().find(|d| d.main).map(|d| d.area))
                    .or(main);
            }
            let expected = self.state().pointer;
            if let (Some(p), Some(main)) = (self.desktop().pointer(), main)
                && corner.sample(p, &main, expected)
            {
                self.0.stopped.store(true, Ordering::SeqCst);
                self.desktop().release_all();
                self.state().claim = None;
                eprintln!("soil: stopped by the user (pointer in the top-left corner)");
                return;
            }
            let mut idle = false;
            if let Ok(_turn) = self.0.turn.try_lock() {
                let mut state = self.state();
                idle = state.last_action.is_none_or(|t| t.elapsed() > IDLE);
                if idle && state.claim.is_some() {
                    state.claim = None;
                    state.pointer = None;
                }
            }
            sleep(if idle { TICK * 5 } else { TICK });
        }
    }

    fn redeem(&self, handle: &str, key: &str) -> Result<Pending, String> {
        let pending = self.state().pending.remove(handle);
        match pending {
            Some(p) if p.call == key && p.expires > Instant::now() => Ok(p),
            Some(p) if p.call == key => {
                Err("The question expired before it was answered. Nothing was done.".into())
            }
            Some(_) => Err("The answer belongs to another action. Nothing was done.".into()),
            None => {
                Err("That question was already answered or never asked. Nothing was done.".into())
            }
        }
    }

    /// While the host asks, no other action runs: it could press the host's own Allow button.
    fn nothing_open(&self) -> Result<(), String> {
        let mut state = self.state();
        let now = Instant::now();
        state.pending.retain(|_, p| p.expires > now);
        if state.pending.is_empty() {
            Ok(())
        } else {
            Err(
                "A question is waiting for the user. No other action runs until it is answered."
                    .into(),
            )
        }
    }

    fn look_up(&self, action: &Action) -> Result<Work, String> {
        let screen = |(x, y): (f64, f64)| -> Result<Point, String> {
            self.state()
                .view
                .ok_or("take a screenshot first: positions are pixels of the last image")?
                .to_screen(x, y)
        };
        Ok(match action {
            Action::Click {
                at,
                button,
                count,
                modifiers,
            } => Work::Click {
                at: screen(*at)?,
                button: *button,
                count: *count,
                modifiers: modifiers.clone(),
            },
            Action::Move { at } => Work::Move { at: screen(*at)? },
            Action::Drag { from, to, button } => Work::Drag {
                from: screen(*from)?,
                to: screen(*to)?,
                button: *button,
            },
            Action::Scroll {
                at,
                direction,
                amount,
            } => Work::Scroll {
                at: screen(*at)?,
                direction: *direction,
                amount: *amount,
            },
            Action::Type { text } => Work::Type { text: text.clone() },
            Action::Keys { chord, repeat } => Work::Keys {
                chord: chord.clone(),
                repeat: *repeat,
            },
            Action::OpenApp { name } => Work::OpenApp(self.desktop().find_app(name)?),
            Action::ReadClipboard => Work::ReadClipboard,
            Action::WriteClipboard { text } => Work::WriteClipboard { text: text.clone() },
        })
    }

    /// If the user moved the pointer, let them finish, and have the agent look again.
    fn wait_for_user(&self, deadline: Instant, cancel: &CancellationToken) -> Result<(), End> {
        let now = self.desktop().pointer();
        if !moved_by_user(self.state().pointer, now) {
            return Ok(());
        }
        let Some(mut pointer) = now else {
            return Ok(());
        };
        let patience = deadline.saturating_duration_since(Instant::now() + RESERVE);
        let mut watch = RestWatch::new(Instant::now(), pointer, patience);
        loop {
            self.keep_going(cancel)?;
            sleep(TICK);
            pointer = self.desktop().pointer().unwrap_or(pointer);
            match watch.sample(Instant::now(), pointer) {
                Rest::Waiting => {}
                Rest::Still => {
                    self.state().pointer = Some(pointer);
                    return Err(End::LookAgain(
                        "the user moved the pointer, so the screen may have changed. Check this new image, then decide."
                            .into(),
                    ));
                }
                Rest::Busy => {
                    return Err(
                        "The user is using the computer. Wait for them, or ask whether to go on."
                            .into(),
                    );
                }
            }
        }
    }

    fn target(&self, work: &Work) -> Target {
        match work {
            Work::OpenApp(app) => Target {
                app: Some(app.app.clone()),
                ..Target::default()
            },
            Work::ReadClipboard | Work::WriteClipboard { .. } => Target::default(),
            _ => match work.point() {
                Some(p) => self.desktop().target_at(p),
                None => self.desktop().focused(),
            },
        }
    }

    /// What to ask, or `None` when the action may run.
    fn question(&self, call: &ActionCall, work: &Work, target: &Target) -> Option<Question> {
        let deed = match work {
            Work::Click { .. } => Deed::Click,
            Work::Move { .. } => Deed::Move,
            Work::Drag { .. } => Deed::Drag,
            Work::Scroll { .. } => Deed::Scroll,
            Work::Type { .. } => Deed::Type,
            Work::Keys { chord, .. } => Deed::Keys(chord.clone()),
            Work::OpenApp(_) => Deed::OpenApp,
            Work::ReadClipboard => Deed::ReadClipboard {
                ours: self.clipboard_is_ours(),
            },
            Work::WriteClipboard { .. } => Deed::WriteClipboard,
        };
        let reasons = policy::reasons_to_ask(
            self.0.settings.mode,
            &Facts {
                deed,
                declared_risky: call.risky,
                app: target.app.as_ref(),
                element: target.element.as_ref(),
                default_button: target.default_button.as_deref(),
            },
        );
        if reasons.is_empty() {
            return None;
        }
        let secure = target.element.as_ref().is_some_and(|e| e.secure);
        let content = match work {
            Work::Type { .. } if secure => None,
            Work::Type { text } | Work::WriteClipboard { text } => Some(text.clone()),
            _ => None,
        };
        let touches_screen = work.point().is_some() || work.is_keyboard();
        Some(Question {
            action: work.describe(),
            app: target.app.as_ref().map(|a| a.name.clone()),
            window: target.window.as_ref().map(|w| w.title.clone()),
            control: touches_screen.then(|| match &target.element {
                Some(e) if e.secure => Control::Password,
                Some(e) if !e.label.trim().is_empty() => Control::Named(e.label.clone()),
                Some(e) if e.role == Role::Text => Control::NamelessText,
                _ => Control::Unknown,
            }),
            content,
            reasons,
            intent: call.intent.clone(),
        })
    }

    fn clipboard_is_ours(&self) -> bool {
        // Without a write of our own there is nothing to compare, and reading alone can make macOS ask the user.
        let Some(ours) = self.state().clipboard else {
            return false;
        };
        self.desktop()
            .read_clipboard()
            .is_ok_and(|now| hash(&now) == ours)
    }

    /// Whether the user already said yes to exactly this, and it never ran.
    fn already_allowed(&self, question: &Question) -> bool {
        let Some(yes) = self.state().unused_yes.take() else {
            return false;
        };
        let same = yes.question.same_deed(question);
        if !same && yes.expires > Instant::now() {
            // Keep it for the click after the one that opens the menu again.
            self.state().unused_yes = Some(yes);
            return false;
        }
        same && yes.expires > Instant::now()
    }

    /// Answering moved the user's pointer and may have brought the host's window forward. Put things back and make
    /// sure the target is still what the user said yes to.
    fn after_answer(&self, work: &Work, before: &Before, question: &Question) -> Result<(), End> {
        self.state().pointer = self.desktop().pointer();
        if work.point().is_none() && !work.is_keyboard() {
            return Ok(());
        }
        let bring = |window: &Window| -> Result<(), String> {
            self.desktop().bring_to_front(window)?;
            sleep(Duration::from_millis(250));
            Ok(())
        };
        if let Some(front) = &before.front
            && self.desktop().focused().window.map(|w| w.id) != Some(front.id)
        {
            bring(front)?;
        }
        let target = &before.target;
        let same = |now: &Target| {
            let id = |t: &Target| t.window.as_ref().map(|w| w.id);
            let same_element = match (&target.element, &now.element) {
                (Some(b), Some(n)) => {
                    b.role == n.role && b.label == n.label && b.secure == n.secure
                }
                (None, _) => true,
                (Some(_), None) => false,
            };
            id(now) == id(target) && now.app == target.app && same_element
        };
        if same(&self.target(work)) {
            return Ok(());
        }
        // A click may be meant for a window behind the front one, and the host's window may cover it now.
        if let Some(window) = &target.window
            && work.point().is_some()
        {
            // If it is gone, the check below says so.
            let _ = bring(window);
            if same(&self.target(work)) {
                return Ok(());
            }
        }
        let known = target
            .element
            .as_ref()
            .is_some_and(|e| !e.label.trim().is_empty());
        let again = if known {
            self.state().unused_yes = Some(UnusedYes {
                question: question.clone(),
                expires: Instant::now() + YES_LASTS,
            });
            " Menus close while the user answers: open it again and repeat the action, and it runs without another \
             question."
        } else {
            ""
        };
        Err(End::LookAgain(format!(
            "the user said yes, but the screen changed before the action could run.{again} Check this new image, then \
             decide."
        )))
    }

    /// Send the pointer somewhere and wait until it is there: a click lands wherever the pointer really is.
    fn arrive(&self, to: Point) -> Result<(), End> {
        self.move_to(to)?;
        let started = Instant::now();
        while self.user_moved() {
            if started.elapsed() > Duration::from_millis(500) {
                return Err(End::LookAgain(
                    "the pointer didn't go where it was sent, so the user may be moving it. Check this new image, \
                     then decide."
                        .into(),
                ));
            }
            sleep(Duration::from_millis(5));
        }
        sleep(Duration::from_millis(30));
        Ok(())
    }

    fn move_to(&self, to: Point) -> Result<(), String> {
        // Set first, so the watcher never takes Soil's own move for the user's.
        self.state().pointer = Some(to);
        self.desktop().move_pointer(to)
    }

    fn user_moved(&self) -> bool {
        moved_by_user(self.state().pointer, self.desktop().pointer())
    }

    /// Do it, and say what was done.
    fn perform(
        &self,
        work: &Work,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<String, End> {
        let desktop = self.desktop();
        let _release = Release(desktop);
        let short = || sleep(Duration::from_millis(30));
        match work {
            Work::Click {
                at,
                button,
                count,
                modifiers,
            } => {
                // Two single clicks in a row must not count as a double click.
                let last = self.state().last_click;
                if let Some(last) = last {
                    let apart = desktop.double_click_time() + Duration::from_millis(50);
                    sleep(apart.saturating_sub(last.elapsed()));
                }
                self.arrive(*at)?;
                for m in modifiers {
                    desktop.key(Key::Modifier(*m), true)?;
                }
                for _ in 0..*count {
                    desktop.button(*button, true)?;
                    desktop.button(*button, false)?;
                }
                self.state().last_click = Some(Instant::now());
                for m in modifiers.iter().rev() {
                    desktop.key(Key::Modifier(*m), false)?;
                }
            }
            Work::Move { at } => self.arrive(*at)?,
            Work::Drag { from, to, button } => {
                self.arrive(*from)?;
                desktop.button(*button, true)?;
                short();
                let steps = (from.distance(*to) / 25.0).clamp(8.0, 60.0) as u32;
                for i in 1..=steps {
                    self.keep_going(cancel)?;
                    let t = i as f64 / steps as f64;
                    self.move_to(Point::new(
                        (from.x + (to.x - from.x) * t).round(),
                        (from.y + (to.y - from.y) * t).round(),
                    ))?;
                    sleep(Duration::from_millis(12));
                    if desktop.pointer().is_some_and(|p| {
                        self.state()
                            .pointer
                            .is_some_and(|ours| ours.distance(p) > 60.0)
                    }) {
                        return Err(End::LookAgain(
                            "the user moved the pointer during the drag, so it was let go part of the way. Check this \
                             new image."
                                .into(),
                        ));
                    }
                }
                short();
                desktop.button(*button, false)?;
            }
            Work::Scroll {
                at,
                direction,
                amount,
            } => {
                self.arrive(*at)?;
                desktop.scroll(*direction, *amount)?;
            }
            Work::Type { text } => return self.type_text(text, deadline, cancel),
            Work::Keys { chord, repeat } => {
                for m in &chord.modifiers {
                    desktop.key(Key::Modifier(*m), true)?;
                }
                for _ in 0..*repeat {
                    self.keep_going(cancel)?;
                    desktop.key(chord.key, true)?;
                    desktop.key(chord.key, false)?;
                    if *repeat > 1 {
                        sleep(Duration::from_millis(15));
                    }
                }
                for m in chord.modifiers.iter().rev() {
                    desktop.key(Key::Modifier(*m), false)?;
                }
            }
            Work::OpenApp(app) => {
                let before = desktop.focused();
                desktop.open_app(app)?;
                self.wait_for_app(app, &before, cancel)?;
            }
            Work::ReadClipboard => {
                let text = desktop.read_clipboard()?;
                let count = text.chars().count();
                let shown: String = text.chars().take(MAX_CLIPBOARD).collect();
                let cut = if count > MAX_CLIPBOARD {
                    ", shortened"
                } else {
                    ""
                };
                return Ok(format!(
                    "The clipboard ({count} characters{cut}):\n{shown}\n\n"
                ));
            }
            Work::WriteClipboard { text } => {
                desktop.write_clipboard(text)?;
                self.state().clipboard = Some(hash(text));
            }
        }
        Ok(format!("Done: {}. ", work.describe()))
    }

    fn type_text(
        &self,
        text: &str,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<String, End> {
        let desktop = self.desktop();
        let total = text.chars().count();
        let mut typed = 0;
        for piece in pieces(text) {
            let stop = if self.user_moved() {
                Some("the user moved the pointer")
            } else if Instant::now() + RESERVE >= deadline {
                Some("it was taking too long")
            } else {
                None
            };
            if let Some(why) = stop {
                return Ok(format!(
                    "Stopped after typing {typed} of {total} characters: {why}. Check where the text ends before typing \
                     the rest. "
                ));
            }
            self.keep_going(cancel)?;
            match piece {
                "\n" | "\r\n" | "\r" => {
                    desktop.key(Key::Enter, true)?;
                    desktop.key(Key::Enter, false)?;
                }
                "\t" => {
                    desktop.key(Key::Tab, true)?;
                    desktop.key(Key::Tab, false)?;
                }
                text => desktop.text(text)?,
            }
            // Some apps lose input that comes faster than they read it.
            sleep(Duration::from_millis(8));
            typed += piece.chars().count();
        }
        Ok(format!("Done: typed {total} characters. "))
    }

    /// Starting an app takes a moment: wait until it, or a new window, has the focus.
    fn wait_for_app(
        &self,
        app: &Installed,
        before: &Target,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let id = |t: &Target| t.window.as_ref().map(|w| w.id);
        let until = Instant::now() + Duration::from_secs(6);
        while Instant::now() < until {
            self.keep_going(cancel)?;
            let now = self.desktop().focused();
            let is_it = now
                .app
                .as_ref()
                .is_some_and(|f| f.id == app.app.id || f.name.eq_ignore_ascii_case(&app.app.name));
            if is_it || (id(&now).is_some() && id(&now) != id(before)) {
                break;
            }
            sleep(TICK);
        }
        Ok(())
    }

    /// Wait for the screen to come to rest, then show it.
    fn settle(
        &self,
        said: &str,
        at: Option<Point>,
        cancel: &CancellationToken,
    ) -> Result<Reply, String> {
        let displays = self.desktop().displays()?;
        let index = at
            .and_then(|p| displays.iter().position(|d| d.area.contains(p)))
            .map_or_else(|| self.display_index(None), Ok)?;
        let started = Instant::now();
        let frame = if self.desktop().captures_freely() {
            sleep(SETTLE_AT_LEAST);
            let mut last = self.desktop().capture(index)?;
            loop {
                self.keep_going(cancel)?;
                sleep(Duration::from_millis(60));
                let next = self.desktop().capture(index)?;
                let quiet = next.changed_since(&last).is_none_or(|c| c.is_minor());
                last = next;
                if quiet || started.elapsed() >= SETTLE_AT_MOST {
                    break last;
                }
            }
        } else {
            sleep(Duration::from_millis(700));
            self.desktop().capture(index)?
        };
        let before = self.state().seen.take().filter(|b| b.display == index);
        let change = before.as_ref().map(|b| frame.changed_since(b));
        let image = self.show(&frame)?;
        let view = self.state().view;
        self.state().seen = Some(frame);
        let what = describe_change(change, view);
        Ok(Reply {
            text: format!(
                "{said}{what} Display {}, {} x {} pixels.",
                index + 1,
                image.width,
                image.height
            ),
            image: Some(image),
            failed: false,
        })
    }

    /// How many questions waited for a second call.
    #[cfg(test)]
    pub fn questions_between_calls(&self) -> u32 {
        self.state().between_calls
    }

    /// Let go of everything before the process ends.
    pub fn close(&self) {
        self.0.shutdown.cancel();
        // A running action notices within a moment and lets go itself.
        let until = Instant::now() + Duration::from_secs(1);
        while self.0.turn.try_lock().is_err() && Instant::now() < until {
            sleep(Duration::from_millis(20));
        }
        self.desktop().release_all();
        self.state().claim = None;
    }
}

const DENIED: &str = "The user said no. Don't try to get the same result another way; ask them what they want instead.";

fn describe_change(change: Option<Option<Change>>, view: Option<View>) -> String {
    match change {
        // Nothing to compare with.
        None => String::new(),
        Some(None) => "Nothing on the screen changed.".into(),
        Some(Some(change)) => match view.and_then(|v| v.to_image(&change.area)) {
            Some([x, y, width, height]) if change.share < 0.9 => {
                format!("The screen changed within {width} x {height} pixels at {x}, {y}.")
            }
            _ => "The whole screen changed.".into(),
        },
    }
}

/// Text cut into what one input event can carry: at most 20 UTF-16 units, never inside a visible character. Line
/// breaks and tabs come alone, because they are keys.
fn pieces(text: &str) -> Vec<&str> {
    const UNITS: usize = 20;
    let mut out = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (at, g) in text.grapheme_indices(true) {
        let is_key = matches!(g, "\n" | "\r\n" | "\r" | "\t");
        let size = g.encode_utf16().count();
        if at > start && (is_key || units + size > UNITS) {
            out.push(&text[start..at]);
            (start, units) = (at, 0);
        }
        units += size;
        if is_key {
            out.push(g);
            (start, units) = (at + g.len(), 0);
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
