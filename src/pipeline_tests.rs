use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::desktop::fake::{Fake, target};
use crate::policy::{Element, Role};

/// Answers every question the same way, after running `during`.
struct Says {
    answer: Answer,
    asked: StdMutex<Vec<Question>>,
    patience: StdMutex<Duration>,
    during: Box<dyn Fn() + Send + Sync>,
}

impl Says {
    fn new(answer: Answer) -> Self {
        Self::after(answer, || {})
    }

    fn after(answer: Answer, during: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            answer,
            asked: StdMutex::default(),
            patience: StdMutex::default(),
            during: Box::new(during),
        }
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    fn last(&self) -> Question {
        self.asked
            .lock()
            .unwrap()
            .last()
            .expect("a question")
            .clone()
    }
}

impl Asker for Says {
    fn ask(&self, question: &Question, patience: Duration, _: &CancellationToken) -> Answer {
        *self.patience.lock().unwrap() = patience;
        self.asked.lock().unwrap().push(question.clone());
        (self.during)();
        self.answer.clone()
    }
}

fn soil(desktop: &Arc<Fake>, mode: Mode) -> Soil {
    Soil::new(desktop.clone(), settings(mode), CancellationToken::new())
}

fn settings(mode: Mode) -> Settings {
    Settings {
        mode,
        ask_timeout: Duration::from_secs(45),
        max_edge: 1000,
        format: ImageFormat::Jpeg,
        budget: BUDGET,
    }
}

fn call(action: Action) -> ActionCall {
    ActionCall {
        action,
        intent: "test".into(),
        risky: false,
    }
}

fn click(x: f64, y: f64) -> ActionCall {
    call(Action::Click {
        at: (x, y),
        button: Button::Left,
        count: 1,
        modifiers: vec![],
    })
}

fn typed(text: &str) -> ActionCall {
    call(Action::Type { text: text.into() })
}

fn keys(text: &str) -> ActionCall {
    call(Action::Keys {
        chord: Chord::parse(text).unwrap(),
        repeat: 1,
    })
}

fn run(soil: &Soil, action: &ActionCall, asker: &dyn Asker) -> Reply {
    match soil.act(action, "call", None, asker, &CancellationToken::new()) {
        Outcome::Done(reply) => reply,
        other => panic!("{other:?}"),
    }
}

/// Runs in Autopilot, which must never ask.
fn quietly(soil: &Soil, action: &ActionCall) -> Reply {
    let nobody = Says::new(Answer::Deny);
    let reply = run(soil, action, &nobody);
    assert_eq!(nobody.count(), 0);
    reply
}

#[test]
fn a_click_lands_where_the_image_says_and_shows_the_result() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    let shot = soil.screenshot(None, None);
    // 2000 x 1600 pixels for 1000 x 800 points, sent as 1000 x 800.
    let image = shot.image.unwrap();
    assert_eq!((image.width, image.height), (1000, 800));
    let reply = quietly(&soil, &click(300.0, 200.0));
    assert!(!reply.failed, "{}", reply.text);
    assert_eq!(desktop.inputs(), ["move 300 200", "Left down", "Left up"]);
    assert!(reply.image.is_some());
    assert!(
        reply
            .text
            .contains("The screen changed within 80 x 40 pixels at 100, 100"),
        "{}",
        reply.text
    );
}

#[test]
fn an_action_that_changes_nothing_says_so() {
    let desktop = Fake::new();
    desktop.with(|s| s.still = true);
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    assert!(
        quietly(&soil, &click(5.0, 5.0))
            .text
            .contains("Nothing on the screen changed")
    );
}

#[test]
fn positions_need_an_image_and_must_be_inside_it() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    let reply = quietly(&soil, &click(5.0, 5.0));
    assert!(
        reply.failed && reply.text.contains("take a screenshot first"),
        "{}",
        reply.text
    );
    soil.screenshot(None, None);
    assert!(quietly(&soil, &click(1000.0, 5.0)).failed);
    assert!(desktop.inputs().is_empty());
}

#[test]
fn zooming_moves_the_frame_of_reference_and_an_action_moves_it_back() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    assert!(
        soil.screenshot(None, Some([0.0, 0.0, 100.0, 100.0])).failed,
        "nothing to zoom into yet"
    );
    soil.screenshot(None, None);
    let zoom = soil
        .screenshot(None, Some([100.0, 100.0, 100.0, 50.0]))
        .image
        .unwrap();
    assert_eq!((zoom.width, zoom.height), (200, 100));
    quietly(&soil, &click(100.0, 50.0));
    assert_eq!(desktop.inputs()[0], "move 150 125");
    quietly(&soil, &click(100.0, 50.0));
    assert_eq!(desktop.inputs()[3], "move 100 50");
}

#[test]
fn other_displays_have_their_own_positions() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    assert!(soil.screenshot(Some(3), None).failed);
    soil.screenshot(Some(2), None);
    let reply = quietly(&soil, &click(10.0, 10.0));
    assert_eq!(desktop.inputs()[0], "move -490 10");
    assert!(reply.text.contains("Display 2"), "{}", reply.text);
}

#[test]
fn windows_and_the_pointer_are_placed_in_the_last_image() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Auto);
    assert!(
        soil.list_windows()
            .text
            .starts_with("Notes | \"Notes window\" | focused")
    );
    soil.screenshot(None, None);
    assert!(
        soil.list_windows()
            .text
            .contains("800 x 600 at 100, 100 in the last image")
    );
    assert!(
        soil.screen_info()
            .text
            .replace([' ', '\n'], "")
            .contains("\"pointer_in_last_image\":[500,400]")
    );
    soil.screenshot(Some(2), None);
    assert!(soil.list_windows().text.contains("not in the last image"));
}

#[test]
fn text_is_typed_in_pieces_with_keys_for_line_breaks() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    let reply = quietly(&soil, &typed("Ciao è\n\tfine"));
    assert_eq!(
        desktop.inputs(),
        [
            "text Ciao è",
            "Enter down",
            "Enter up",
            "Tab down",
            "Tab up",
            "text fine"
        ]
    );
    assert!(reply.text.contains("typed 12 characters"), "{}", reply.text);
    assert!(!reply.text.contains("Ciao"));
}

#[test]
fn pieces_never_split_a_visible_character() {
    let family = "👨‍👩‍👧‍👦";
    let text = format!("{}{}{}", "a".repeat(15), family, "b".repeat(25));
    let cut = pieces(&text);
    assert_eq!(cut.concat(), text);
    assert!(cut.iter().any(|p| p.contains(family)));
    assert!(
        cut.iter().all(|p| p.encode_utf16().count() <= 20),
        "{cut:?}"
    );
    assert_eq!(pieces("a\r\nb"), ["a", "\r\n", "b"]);
    assert_eq!(pieces("\n\n"), ["\n", "\n"]);
}

#[test]
fn shortcuts_hold_their_modifiers() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    quietly(&soil, &keys("cmd+s"));
    assert_eq!(
        desktop.inputs(),
        [
            "Modifier(Meta) down",
            "Char('s') down",
            "Char('s') up",
            "Modifier(Meta) up"
        ]
    );
}

#[test]
fn a_drag_goes_step_by_step() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    quietly(
        &soil,
        &call(Action::Drag {
            from: (100.0, 100.0),
            to: (300.0, 100.0),
            button: Button::Left,
        }),
    );
    let inputs = desktop.inputs();
    assert_eq!(&inputs[..2], ["move 100 100", "Left down"]);
    assert_eq!(&inputs[inputs.len() - 2..], ["move 300 100", "Left up"]);
    assert!(inputs.len() >= 11, "{inputs:?}");
}

#[test]
fn a_failure_lets_go_of_everything() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    desktop.with(|s| s.fail_input = Some("the key didn't work".into()));
    let reply = quietly(&soil, &keys("cmd+s"));
    assert!(
        reply.failed && reply.text == "the key didn't work",
        "{}",
        reply.text
    );
    assert!(desktop.with(|s| s.held.is_empty()));
}

// ---------------------------------------------------------------------------------------------------------
// The modes.

#[test]
fn manual_asks_every_time_and_auto_only_for_risks() {
    let desktop = Fake::new();
    let manual = soil(&desktop, Mode::Manual);
    manual.screenshot(None, None);
    let yes = Says::new(Answer::Allow);
    for action in [
        click(5.0, 5.0),
        typed("a"),
        keys("a"),
        call(Action::ReadClipboard),
    ] {
        assert!(!run(&manual, &action, &yes).failed);
    }
    assert_eq!(yes.count(), 4);
    drop(manual);

    let desktop = Fake::new();
    let auto = soil(&desktop, Mode::Auto);
    auto.screenshot(None, None);
    let yes = Says::new(Answer::Allow);
    for action in [click(5.0, 5.0), typed("a"), keys("a")] {
        assert!(!run(&auto, &action, &yes).failed);
    }
    assert_eq!(yes.count(), 0);
    let risky = ActionCall {
        risky: true,
        ..click(5.0, 5.0)
    };
    run(&auto, &risky, &yes);
    assert_eq!(yes.count(), 1);
}

#[test]
fn a_no_does_nothing() {
    for answer in [
        Answer::Deny,
        Answer::Silence,
        Answer::Unavailable("no dialog".into()),
    ] {
        let desktop = Fake::new();
        let soil = soil(&desktop, Mode::Manual);
        let reply = run(&soil, &typed("hello"), &Says::new(answer.clone()));
        assert!(reply.failed, "{answer:?}");
        assert!(desktop.inputs().is_empty(), "{answer:?}");
    }
}

#[test]
fn the_question_shows_the_target_but_never_a_password() {
    let desktop = Fake::new();
    desktop.with(|s| {
        s.focused.element = Some(Element {
            role: Role::Text,
            label: "Password".into(),
            secure: true,
        });
    });
    let soil = soil(&desktop, Mode::Auto);
    let no = Says::new(Answer::Deny);
    run(&soil, &typed("hunter2"), &no);
    let q = no.last();
    assert_eq!(q.content, None);
    assert!(q.text().contains("\nControl: a password field\n"));
    assert_eq!(q.app.as_deref(), Some("Notes"));
    assert!(!q.text().contains("hunter2"));
    desktop.with(|s| s.focused.element = None);
    let risky = ActionCall {
        risky: true,
        ..typed("hello")
    };
    run(&soil, &risky, &no);
    assert_eq!(no.last().content.as_deref(), Some("hello"));
    assert!(no.last().text().contains("\nControl: unknown\n"));
    desktop.with(|s| {
        s.focused.element = Some(Element {
            role: Role::Text,
            ..Element::default()
        });
    });
    run(&soil, &risky, &no);
    let text = no.last().text();
    assert!(
        text.contains("\nControl: a text field without a name\n"),
        "{text}"
    );
}

#[test]
fn opening_a_terminal_asks_and_names_it() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Auto);
    let no = Says::new(Answer::Deny);
    let open = |name: &str| call(Action::OpenApp { name: name.into() });
    run(&soil, &open("Terminal"), &no);
    assert_eq!(no.last().action, "open Terminal");
    desktop.with(|s| s.focused = target("TextEdit", "com.apple.TextEdit", 9));
    assert!(!run(&soil, &open("textedit"), &no).failed);
    assert_eq!(no.count(), 1);
    assert_eq!(desktop.inputs(), ["open TextEdit"]);
}

#[test]
fn soils_own_clipboard_text_reads_back_without_asking() {
    let desktop = Fake::new();
    desktop.with(|s| s.clipboard = "secret".into());
    let soil = soil(&desktop, Mode::Auto);
    let yes = Says::new(Answer::Allow);
    assert!(
        run(&soil, &call(Action::ReadClipboard), &yes)
            .text
            .contains("secret")
    );
    assert_eq!(yes.count(), 1);
    run(
        &soil,
        &call(Action::WriteClipboard {
            text: "mine".into(),
        }),
        &yes,
    );
    assert!(
        run(&soil, &call(Action::ReadClipboard), &yes)
            .text
            .contains("mine")
    );
    assert_eq!(yes.count(), 1);
    desktop.with(|s| s.clipboard = "new secret".into());
    run(&soil, &call(Action::ReadClipboard), &yes);
    assert_eq!(yes.count(), 2);
}

// ---------------------------------------------------------------------------------------------------------
// After an answer.

#[test]
fn answering_moves_the_pointer_and_the_focus_without_harm() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Manual);
    let hand = desktop.clone();
    let yes = Says::after(Answer::Allow, move || {
        hand.with(|s| {
            s.pointer = Some(Point::new(900.0, 700.0));
            s.focused = target("Host", "com.example.host", 77);
        });
    });
    let reply = run(&soil, &typed("hello"), &yes);
    assert!(
        !reply.failed && desktop.inputs() == ["text hello"],
        "{} {:?}",
        reply.text,
        desktop.inputs()
    );
    assert_eq!(desktop.with(|s| s.fronted.clone()), [1]);
    // The next action isn't taken for the user's hand either.
    assert!(
        !run(&soil, &typed("again"), &yes)
            .text
            .contains("Nothing was done")
    );
}

#[test]
fn a_target_that_changed_during_the_question_is_left_alone() {
    let desktop = Fake::new();
    desktop.with(|s| {
        s.under_pointer.element = Some(Element {
            role: Role::Control,
            label: "Archive".into(),
            secure: false,
        });
    });
    let soil = soil(&desktop, Mode::Manual);
    soil.screenshot(None, None);
    let page = desktop.clone();
    let yes = Says::after(Answer::Allow, move || {
        page.with(|s| s.under_pointer.element.as_mut().unwrap().label = "Delete all".into());
    });
    let reply = run(&soil, &click(300.0, 200.0), &yes);
    assert!(
        reply
            .text
            .starts_with("Nothing was done: the user said yes, but"),
        "{}",
        reply.text
    );
    assert!(reply.image.is_some() && !reply.failed);
    assert!(desktop.inputs().is_empty());
}

#[test]
fn a_menu_that_closed_during_the_question_needs_no_second_yes() {
    let desktop = Fake::new();
    let item = Element {
        role: Role::Control,
        label: "Move to Bin".into(),
        secure: false,
    };
    desktop.with(|s| s.under_pointer.element = Some(item.clone()));
    let soil = soil(&desktop, Mode::Manual);
    soil.screenshot(None, None);
    let page = desktop.clone();
    let yes = Says::after(Answer::Allow, move || {
        page.with(|s| s.under_pointer.element = None);
    });
    let reply = run(&soil, &click(300.0, 200.0), &yes);
    assert!(reply.text.contains("open it again"), "{}", reply.text);
    assert!(desktop.inputs().is_empty());
    // Opening the menu again is another action, with its own question.
    desktop.with(|s| {
        s.under_pointer.element = Some(Element {
            label: "File".into(),
            ..item.clone()
        })
    });
    let still = Says::new(Answer::Allow);
    assert!(
        run(&soil, &click(10.0, 10.0), &still)
            .text
            .starts_with("Done")
    );
    assert_eq!(still.count(), 1);
    // The item itself runs on the first yes, once.
    desktop.with(|s| s.under_pointer.element = Some(item));
    assert!(
        run(&soil, &click(300.0, 200.0), &still)
            .text
            .starts_with("Done")
    );
    assert_eq!(still.count(), 1);
    run(&soil, &click(300.0, 200.0), &still);
    assert_eq!(still.count(), 2);
}

#[test]
fn an_unused_yes_is_not_good_for_anything_else() {
    let desktop = Fake::new();
    let button = |label: &str| {
        Some(Element {
            role: Role::Control,
            label: label.into(),
            secure: false,
        })
    };
    desktop.with(|s| s.under_pointer.element = button("Archive"));
    let soil = soil(&desktop, Mode::Manual);
    soil.screenshot(None, None);
    let page = desktop.clone();
    let yes = Says::after(Answer::Allow, move || {
        page.with(|s| s.under_pointer.element = button("Delete"))
    });
    run(&soil, &click(300.0, 200.0), &yes);
    let no = Says::new(Answer::Deny);
    assert!(run(&soil, &click(300.0, 200.0), &no).failed);
    assert!(run(&soil, &typed("Archive"), &no).failed);
    assert_eq!(no.count(), 2);
    assert!(desktop.inputs().is_empty());
}

#[test]
fn a_target_nobody_could_name_needs_a_new_yes() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Manual);
    soil.screenshot(None, None);
    let page = desktop.clone();
    let yes = Says::after(Answer::Allow, move || {
        page.with(|s| s.under_pointer = target("Other", "other", 5));
    });
    assert!(
        run(&soil, &click(300.0, 200.0), &yes)
            .text
            .starts_with("Nothing was done")
    );
    desktop.with(|s| s.under_pointer = target("Notes", "com.apple.Notes", 1));
    let no = Says::new(Answer::Deny);
    run(&soil, &click(300.0, 200.0), &no);
    assert_eq!(no.count(), 1);
}

// ---------------------------------------------------------------------------------------------------------
// Questions the host asks between two calls.

fn waiting(soil: &Soil, action: &ActionCall, call: &str) -> String {
    match soil.act(
        action,
        call,
        None,
        &crate::ask::ByRetry,
        &CancellationToken::new(),
    ) {
        Outcome::Waiting { handle, .. } => handle,
        other => panic!("{other:?}"),
    }
}

fn answer(soil: &Soil, action: &ActionCall, call: &str, handle: &str, allowed: bool) -> Reply {
    let resume = Some(Resume {
        handle: handle.into(),
        allowed,
    });
    match soil.act(
        action,
        call,
        resume,
        &crate::ask::ByRetry,
        &CancellationToken::new(),
    ) {
        Outcome::Done(reply) => reply,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_works_once_and_only_for_its_call() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Manual);
    let action = typed("hello");
    let handle = waiting(&soil, &action, "type hello");
    assert!(!answer(&soil, &action, "type hello", &handle, true).failed);
    assert_eq!(desktop.inputs(), ["text hello"]);
    assert!(
        answer(&soil, &action, "type hello", &handle, true).failed,
        "used twice"
    );
    let handle = waiting(&soil, &action, "type hello");
    let other = typed("rm -rf ~");
    assert!(
        answer(&soil, &other, "type rm", &handle, true).failed,
        "another call"
    );
    assert!(
        answer(&soil, &action, "type hello", &handle, true).failed,
        "burnt by the wrong call"
    );
    assert!(answer(&soil, &action, "type hello", "made up", true).failed);
    assert_eq!(desktop.inputs(), ["text hello"]);
}

#[test]
fn a_no_between_calls_does_nothing_and_frees_the_way() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Manual);
    let action = typed("hello");
    let handle = waiting(&soil, &action, "a");
    let blocked = run(&soil, &typed("other"), &Says::new(Answer::Allow));
    assert!(
        blocked.failed && blocked.text.contains("waiting for the user"),
        "{}",
        blocked.text
    );
    assert!(
        answer(&soil, &action, "a", &handle, false)
            .text
            .contains("said no")
    );
    assert!(!run(&soil, &typed("other"), &Says::new(Answer::Allow)).failed);
    assert_eq!(desktop.inputs(), ["text other"]);
}

// ---------------------------------------------------------------------------------------------------------
// The user takes over.

#[test]
fn a_moved_pointer_pauses_and_makes_the_agent_look_again() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    quietly(&soil, &click(300.0, 200.0));
    let before = desktop.inputs().len();
    desktop.with(|s| s.pointer = Some(Point::new(700.0, 500.0)));
    let reply = quietly(&soil, &click(10.0, 10.0));
    assert!(
        reply
            .text
            .starts_with("Nothing was done: the user moved the pointer"),
        "{}",
        reply.text
    );
    assert!(!reply.failed && reply.image.is_some());
    assert_eq!(desktop.inputs().len(), before);
    assert!(quietly(&soil, &click(10.0, 10.0)).text.starts_with("Done"));
}

#[test]
fn typing_stops_when_the_user_takes_the_mouse() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    quietly(&soil, &click(300.0, 200.0));
    desktop.with(|s| {
        // The first reads belong to the check before typing.
        s.user_moves = [(300.0, 200.0), (300.0, 200.0), (600.0, 300.0)]
            .map(|(x, y)| Point::new(x, y))
            .into();
    });
    let reply = quietly(&soil, &typed(&"word ".repeat(400)));
    assert!(
        reply.text.starts_with("Stopped after typing")
            || reply.text.starts_with("Nothing was done"),
        "{}",
        reply.text
    );
}

#[test]
fn the_corner_stops_everything_for_good() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    quietly(&soil, &click(300.0, 200.0));
    sleep(TICK * 3);
    desktop.with(|s| s.pointer = Some(Point::new(0.0, 0.0)));
    sleep(TICK * 4);
    let count = desktop.inputs().len();
    for reply in [
        quietly(&soil, &click(300.0, 200.0)),
        soil.screenshot(None, None),
        soil.screen_info(),
        soil.list_windows(),
        soil.wait(0.0, &CancellationToken::new()),
    ] {
        assert!(
            reply.failed && reply.text.contains("top-left corner"),
            "{}",
            reply.text
        );
    }
    assert_eq!(desktop.inputs().len(), count);
    assert!(
        !desktop.with(|s| s.claimed.load(Ordering::SeqCst)),
        "another Soil may start"
    );
}

#[test]
fn soil_may_go_to_the_corner_itself() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    quietly(&soil, &click(300.0, 200.0));
    sleep(TICK * 3);
    quietly(&soil, &click(0.0, 0.0));
    sleep(TICK * 3);
    assert!(!quietly(&soil, &click(300.0, 200.0)).failed);
}

// ---------------------------------------------------------------------------------------------------------
// One at a time, permissions, endings.

#[test]
fn only_one_soil_controls_the_computer() {
    let desktop = Fake::new();
    let first = soil(&desktop, Mode::Autopilot);
    let second = soil(&desktop, Mode::Autopilot);
    assert!(!quietly(&first, &keys("a")).failed);
    assert!(quietly(&second, &keys("b")).text.contains("another app"));
    assert!(!second.screenshot(None, None).failed, "looking is fine");
    first.close();
    assert!(!quietly(&second, &keys("b")).failed);
}

#[test]
fn missing_permissions_are_asked_for_once_and_explained() {
    let desktop = Fake::new();
    desktop.with(|s| {
        s.status.screen_recording = Some(true);
        s.status.accessibility = Some(false);
    });
    let soil = soil(&desktop, Mode::Autopilot);
    assert!(
        !soil.screenshot(None, None).failed,
        "looking needs only screen recording"
    );
    for _ in 0..2 {
        let reply = quietly(&soil, &keys("a"));
        assert!(
            reply.failed && reply.text.contains("Accessibility permission"),
            "{}",
            reply.text
        );
    }
    assert_eq!(desktop.inputs(), ["request permissions"]);
}

#[test]
fn a_locked_screen_refuses() {
    let desktop = Fake::new();
    desktop.with(|s| s.status.locked = true);
    let soil = soil(&desktop, Mode::Autopilot);
    assert!(soil.screenshot(None, None).text.contains("locked"));
    assert!(quietly(&soil, &keys("a")).failed);
}

#[test]
fn a_cancelled_call_stops_and_lets_go() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    std::thread::spawn(move || {
        sleep(Duration::from_millis(150));
        stop.cancel();
    });
    let long = call(Action::Keys {
        chord: Chord::parse("shift+down").unwrap(),
        repeat: 50,
    });
    let Outcome::Done(reply) = soil.act(&long, "c", None, &Says::new(Answer::Deny), &cancel) else {
        panic!();
    };
    assert_eq!(reply.text, "cancelled");
    assert!(desktop.with(|s| s.held.is_empty()));
    assert!(desktop.inputs().len() < 100);
}

#[test]
fn actions_take_turns() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    let done = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                assert!(!quietly(&soil, &keys("cmd+a")).failed);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    assert_eq!(done.load(Ordering::SeqCst), 3);
    for one in desktop.inputs().chunks(4) {
        assert_eq!(one[0], "Modifier(Meta) down");
        assert_eq!(one[3], "Modifier(Meta) up");
    }
}

#[test]
fn an_answer_gets_only_what_is_left_of_the_call() {
    let desktop = Fake::new();
    let short = Settings {
        budget: RESERVE + Duration::from_secs(2),
        ..settings(Mode::Manual)
    };
    let soil = Soil::new(desktop.clone(), short, CancellationToken::new());
    let no = Says::new(Answer::Deny);
    run(&soil, &keys("a"), &no);
    let patience = *no.patience.lock().unwrap();
    assert!(
        patience <= Duration::from_secs(2) && patience > Duration::from_secs(1),
        "{patience:?}"
    );
}

#[test]
fn closing_lets_go_of_a_button_held_in_a_drag() {
    let desktop = Fake::new();
    let soil = soil(&desktop, Mode::Autopilot);
    soil.screenshot(None, None);
    let drag = call(Action::Drag {
        from: (0.0, 100.0),
        to: (999.0, 799.0),
        button: Button::Left,
    });
    std::thread::scope(|scope| {
        let running = scope.spawn(|| quietly(&soil, &drag));
        while desktop.with(|s| s.held.is_empty()) {
            sleep(Duration::from_millis(1));
        }
        soil.close();
        assert!(desktop.with(|s| s.held.is_empty()));
        assert_eq!(running.join().unwrap().text, "cancelled");
    });
    assert!(
        quietly(&soil, &keys("a")).failed,
        "nothing runs after closing"
    );
}
