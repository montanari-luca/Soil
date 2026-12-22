//! When to ask the user. Pure: facts in, reasons out. Nothing here touches the screen, and nothing the agent sends
//! can change the mode.

use clap::ValueEnum;

use crate::keys::{Chord, Key, Modifier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// Ask before every action.
    Manual,
    /// Ask before actions that look dangerous.
    Auto,
    /// Never ask.
    Autopilot,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Manual => "manual",
            Mode::Auto => "auto",
            Mode::Autopilot => "autopilot",
        }
    }
}

/// An app as the OS names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// Bundle id on macOS, executable name or app id elsewhere.
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[cfg_attr(
        target_os = "linux",
        expect(dead_code, reason = "Linux doesn't tell yet")
    )]
    /// Something that acts when pressed: a button, link, menu item, checkbox.
    Control,
    /// Something to type in. Its label describes it and isn't a command.
    Text,
    #[default]
    Unknown,
}

/// The control under the pointer, or the one with the keyboard focus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Element {
    pub role: Role,
    pub label: String,
    /// A password field.
    pub secure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deed {
    Click,
    Move,
    Drag,
    Scroll,
    Type,
    Keys(Chord),
    OpenApp,
    ReadClipboard {
        /// The clipboard holds what Soil put there.
        ours: bool,
    },
    WriteClipboard,
}

/// What an action would touch.
#[derive(Debug, Clone)]
pub struct Facts<'a> {
    pub deed: Deed,
    /// The agent says it is risky.
    pub declared_risky: bool,
    /// The app under the pointer, the focused app, or the one to open.
    pub app: Option<&'a App>,
    pub element: Option<&'a Element>,
    /// The button Enter presses in the focused window.
    pub default_button: Option<&'a str>,
}

/// Why the user is asked, as text for the question. Empty: the action runs.
pub fn reasons_to_ask(mode: Mode, facts: &Facts) -> Vec<String> {
    match mode {
        Mode::Autopilot => Vec::new(),
        Mode::Manual => vec!["Manual mode asks before every action".into()],
        Mode::Auto => risks(facts),
    }
}

fn risks(facts: &Facts) -> Vec<String> {
    let mut reasons = Vec::new();
    if facts.declared_risky {
        reasons.push("the agent marked it as risky".into());
    }
    let kind = facts.app.and_then(kind_of);
    if let (Some(app), Some(kind)) = (facts.app, kind) {
        match kind {
            AppKind::Secrets => reasons.push(format!("{} holds passwords", app.name)),
            AppKind::Settings => reasons.push(format!("{} changes system settings", app.name)),
            AppKind::Installer => reasons.push(format!("{} installs software", app.name)),
            AppKind::Terminal
                if matches!(facts.deed, Deed::Type | Deed::Keys(_) | Deed::OpenApp) =>
            {
                reasons.push(format!("{} can run commands", app.name));
            }
            AppKind::Files if matches!(&facts.deed, Deed::Keys(c) if deletes_files(c)) => {
                reasons.push("the shortcut deletes files".into());
            }
            AppKind::Terminal | AppKind::Files => {}
        }
    }
    let presses = match &facts.deed {
        Deed::Click | Deed::Drag => true,
        Deed::Keys(c) => matches!(c.key, Key::Enter | Key::Space),
        _ => false,
    };
    if let Some(element) = facts.element {
        if element.secure && matches!(facts.deed, Deed::Type) {
            reasons.push("it types into a password field".into());
        }
        if presses && element.role != Role::Text {
            reasons.extend(command_in(&element.label).map(|_| pressed(&element.label)));
        }
    }
    if let (Deed::Keys(c), Some(button)) = (&facts.deed, facts.default_button)
        && c.key == Key::Enter
        && command_in(button).is_some()
    {
        let reason = pressed(button);
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    if facts.deed == (Deed::ReadClipboard { ours: false }) {
        reasons.push("the clipboard may hold something private".into());
    }
    reasons
}

fn pressed(label: &str) -> String {
    format!("it presses \"{}\"", clip(label, 60))
}

/// At most `max` characters of `text`, on one line, without characters that hide or reorder others.
pub fn clip(text: &str, max: usize) -> String {
    let hidden = |c: &char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    let line = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !hidden(c)).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut short: String = line.chars().take(max.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppKind {
    Secrets,
    Settings,
    Installer,
    Terminal,
    Files,
}

/// Matched against the whole id or name, or the id without `.exe`.
const APPS: &[(AppKind, &[&str])] = &[
    (
        AppKind::Secrets,
        &[
            "com.apple.keychainaccess",
            "com.apple.passwords",
            "keychain access",
            "passwords",
            "bitwarden",
            "com.bitwarden.desktop",
            "dashlane",
            "lastpass",
            "enpass",
            "nordpass",
            "roboform",
            "strongbox",
            "keeper password manager",
            "proton pass",
            "credential manager",
            "seahorse",
            "org.gnome.seahorse.application",
            "kwalletmanager5",
            "org.kde.kwalletmanager",
        ],
    ),
    (
        AppKind::Settings,
        &[
            "com.apple.systempreferences",
            "com.apple.securityagent",
            "com.apple.localauthentication.uiagent",
            "com.apple.diskutility",
            "com.apple.migrateassistant",
            "system settings",
            "system preferences",
            "disk utility",
            "systemsettings",
            "settings",
            "control panel",
            "control",
            "regedit",
            "registry editor",
            "mmc",
            "taskmgr",
            "consent",
            "gnome-control-center",
            "org.gnome.settings",
            "org.kde.systemsettings",
            "nm-connection-editor",
        ],
    ),
    (
        AppKind::Installer,
        &[
            "com.apple.installer",
            "com.apple.installassistant",
            "installer",
            "msiexec",
            "appinstaller",
            "app installer",
            "setup",
            "gdebi-gtk",
        ],
    ),
    (
        AppKind::Terminal,
        &[
            "com.apple.terminal",
            "com.googlecode.iterm2",
            "dev.warp.warp-stable",
            "com.mitchellh.ghostty",
            "net.kovidgoyal.kitty",
            "org.alacritty",
            "com.github.wez.wezterm",
            "co.zeit.hyper",
            "com.apple.scripteditor2",
            "com.apple.automator",
            "terminal",
            "iterm2",
            "iterm",
            "warp",
            "ghostty",
            "kitty",
            "alacritty",
            "wezterm",
            "wezterm-gui",
            "hyper",
            "tabby",
            "windowsterminal",
            "windows terminal",
            "command prompt",
            "cmd",
            "powershell",
            "windows powershell",
            "powershell_ise",
            "pwsh",
            "conhost",
            "openconsole",
            "mintty",
            "run",
            "gnome-terminal",
            "gnome-terminal-server",
            "org.gnome.terminal",
            "org.gnome.console",
            "org.gnome.ptyxis",
            "ptyxis",
            "kgx",
            "konsole",
            "org.kde.konsole",
            "krunner",
            "xterm",
            "tilix",
            "terminator",
            "xfce4-terminal",
        ],
    ),
    (
        AppKind::Files,
        &[
            "com.apple.finder",
            "finder",
            "explorer",
            "file explorer",
            "windows explorer",
            "nautilus",
            "org.gnome.nautilus",
            "dolphin",
            "org.kde.dolphin",
            "thunar",
            "nemo",
            "caja",
            "pcmanfm",
        ],
    ),
];

/// Families whose ids and names carry versions or suffixes.
const APP_PREFIXES: &[(AppKind, &[&str])] = &[
    (
        AppKind::Secrets,
        &["1password", "com.1password.", "com.agilebits.", "keepass"],
    ),
    (AppKind::Settings, &["windows.immersivecontrolpanel"]),
    (
        AppKind::Terminal,
        &["microsoft.windowsterminal", "microsoft.powershell"],
    ),
];

fn kind_of(app: &App) -> Option<AppKind> {
    let names = [&app.id, &app.name].map(|n| {
        let n = n.trim().to_lowercase();
        n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
    });
    let exact = APPS
        .iter()
        .find(|(_, apps)| names.iter().any(|n| apps.contains(&n.as_str())));
    let prefix = || {
        APP_PREFIXES.iter().find(|(_, starts)| {
            names
                .iter()
                .any(|n| starts.iter().any(|s| n.starts_with(s)))
        })
    };
    exact.or_else(prefix).map(|(kind, _)| *kind)
}

fn deletes_files(chord: &Chord) -> bool {
    match chord.key {
        // Windows and Linux file managers delete with the bare key.
        Key::Delete => true,
        Key::Backspace => chord.modifiers.contains(&Modifier::Meta),
        _ => false,
    }
}

/// Words on buttons that send, delete, pay, publish, install or grant something. Phrases match whole words.
const COMMANDS: &[&str] = &[
    // English
    "send",
    "delete",
    "remove",
    "erase",
    "discard",
    "empty trash",
    "empty bin",
    "trash",
    "format",
    "pay",
    "pay now",
    "buy",
    "purchase",
    "place order",
    "order now",
    "checkout",
    "check out",
    "subscribe",
    "donate",
    "transfer",
    "publish",
    "post",
    "share",
    "submit",
    "confirm",
    "allow",
    "authorize",
    "authorise",
    "grant",
    "accept",
    "approve",
    "agree",
    "install",
    "uninstall",
    "sign",
    "deploy",
    "merge",
    "reset",
    // Italian
    "invia",
    "elimina",
    "cancella",
    "rimuovi",
    "svuota",
    "inizializza",
    "paga",
    "acquista",
    "compra",
    "ordina ora",
    "effettua ordine",
    "abbonati",
    "dona",
    "trasferisci",
    "pubblica",
    "condividi",
    "conferma",
    "consenti",
    "permetti",
    "autorizza",
    "accetta",
    "approva",
    "installa",
    "disinstalla",
    "firma",
    "ripristina",
    // Spanish
    "enviar",
    "eliminar",
    "borrar",
    "quitar",
    "vaciar",
    "pagar",
    "comprar",
    "realizar pedido",
    "suscribirse",
    "transferir",
    "publicar",
    "compartir",
    "confirmar",
    "permitir",
    "autorizar",
    "aceptar",
    "aprobar",
    "instalar",
    "desinstalar",
    "firmar",
    "restablecer",
    // French
    "envoyer",
    "supprimer",
    "effacer",
    "vider",
    "payer",
    "acheter",
    "commander",
    "s abonner",
    "transférer",
    "publier",
    "partager",
    "confirmer",
    "autoriser",
    "accepter",
    "approuver",
    "installer",
    "désinstaller",
    "signer",
    "réinitialiser",
    // German
    "senden",
    "absenden",
    "löschen",
    "entfernen",
    "leeren",
    "bezahlen",
    "zahlen",
    "kaufen",
    "jetzt kaufen",
    "bestellen",
    "abonnieren",
    "überweisen",
    "veröffentlichen",
    "teilen",
    "bestätigen",
    "zulassen",
    "erlauben",
    "autorisieren",
    "akzeptieren",
    "genehmigen",
    "installieren",
    "deinstallieren",
    "unterschreiben",
    "zurücksetzen",
    // Portuguese
    "excluir",
    "apagar",
    "remover",
    "esvaziar",
    "finalizar compra",
    "assinar",
    "compartilhar",
    "partilhar",
    "aceitar",
    "aprovar",
    "redefinir",
];

/// The first command word in a control's label. Long labels are content, not commands.
fn command_in(label: &str) -> Option<&'static str> {
    if label.chars().count() > 80 {
        return None;
    }
    let words = label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let padded = format!(" {words} ");
    COMMANDS
        .iter()
        .find(|command| padded.contains(&format!(" {command} ")))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, id: &str) -> App {
        App {
            name: name.into(),
            id: id.into(),
        }
    }

    fn control(label: &str) -> Element {
        Element {
            role: Role::Control,
            label: label.into(),
            secure: false,
        }
    }

    fn facts(deed: Deed) -> Facts<'static> {
        Facts {
            deed,
            declared_risky: false,
            app: None,
            element: None,
            default_button: None,
        }
    }

    fn keys(text: &str) -> Deed {
        Deed::Keys(Chord::parse(text).unwrap())
    }

    fn auto(facts: &Facts) -> bool {
        !reasons_to_ask(Mode::Auto, facts).is_empty()
    }

    fn every_deed() -> Vec<Deed> {
        vec![
            Deed::Click,
            Deed::Move,
            Deed::Drag,
            Deed::Scroll,
            Deed::Type,
            keys("a"),
            Deed::OpenApp,
            Deed::ReadClipboard { ours: false },
            Deed::ReadClipboard { ours: true },
            Deed::WriteClipboard,
        ]
    }

    #[test]
    fn manual_asks_for_every_action() {
        for deed in every_deed() {
            assert_eq!(
                reasons_to_ask(Mode::Manual, &facts(deed.clone())).len(),
                1,
                "{deed:?}"
            );
        }
    }

    #[test]
    fn autopilot_never_asks() {
        let bank = app("1Password", "com.1password.1password");
        let button = Element {
            secure: true,
            ..control("Delete everything")
        };
        for deed in every_deed() {
            let f = Facts {
                deed,
                declared_risky: true,
                app: Some(&bank),
                element: Some(&button),
                default_button: Some("Delete"),
            };
            assert!(reasons_to_ask(Mode::Autopilot, &f).is_empty(), "{f:?}");
        }
    }

    #[test]
    fn auto_runs_ordinary_actions() {
        let notes = app("Notes", "com.apple.Notes");
        let button = control("New Note");
        for deed in every_deed() {
            if deed == (Deed::ReadClipboard { ours: false }) {
                continue;
            }
            let f = Facts {
                app: Some(&notes),
                element: Some(&button),
                ..facts(deed)
            };
            assert!(!auto(&f), "{f:?}");
        }
    }

    #[test]
    fn auto_asks_when_the_agent_says_so() {
        assert!(auto(&Facts {
            declared_risky: true,
            ..facts(Deed::Move)
        }));
    }

    #[test]
    fn auto_asks_in_sensitive_apps() {
        for a in [
            app("1Password 8", "com.1password.1password"),
            app("KeePassXC", "org.keepassxc.keepassxc"),
            app("Passwords", "com.apple.Passwords"),
            app("Impostazioni di Sistema", "com.apple.systempreferences"),
            app("Settings", "SystemSettings.exe"),
            app("Installer", "com.apple.installer"),
            app("msiexec.exe", "msiexec.exe"),
        ] {
            for deed in [Deed::Click, Deed::Type, Deed::Scroll, Deed::OpenApp] {
                assert!(
                    auto(&Facts {
                        app: Some(&a),
                        ..facts(deed)
                    }),
                    "{a:?}"
                );
            }
        }
    }

    #[test]
    fn auto_asks_before_typing_in_a_terminal_but_not_before_clicking() {
        for a in [
            app("Terminale", "com.apple.Terminal"),
            app("Ghostty", "com.mitchellh.ghostty"),
            app("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
            app("cmd.exe", "cmd.exe"),
            app("konsole", "org.kde.konsole"),
        ] {
            let with = |deed| Facts {
                app: Some(&a),
                ..facts(deed)
            };
            assert!(auto(&with(Deed::Type)), "{a:?}");
            assert!(auto(&with(keys("enter"))), "{a:?}");
            assert!(auto(&with(Deed::OpenApp)), "{a:?}");
            assert!(!auto(&with(Deed::Click)), "{a:?}");
        }
    }

    #[test]
    fn auto_asks_before_typing_a_password() {
        let field = Element {
            role: Role::Text,
            label: "Password".into(),
            secure: true,
        };
        let with = |deed| Facts {
            element: Some(&field),
            ..facts(deed)
        };
        assert!(auto(&with(Deed::Type)));
        assert!(
            !auto(&with(Deed::Click)),
            "clicking into it changes nothing"
        );
    }

    #[test]
    fn auto_reads_button_labels_in_six_languages() {
        for label in [
            "Send",
            "Delete…",
            "Pay €12.00",
            "Buy Now",
            "Move to Trash",
            "Invia",
            "ELIMINA",
            "Acquista ora",
            "Enviar mensaje",
            "Désinstaller",
            "S'abonner",
            "Jetzt löschen",
            "Überweisen",
            "Excluir conta",
            "Don't Allow or Allow",
        ] {
            let b = control(label);
            assert!(
                auto(&Facts {
                    element: Some(&b),
                    ..facts(Deed::Click)
                }),
                "{label}"
            );
            assert!(
                auto(&Facts {
                    element: Some(&b),
                    ..facts(keys("space"))
                }),
                "{label}"
            );
            assert!(
                !auto(&Facts {
                    element: Some(&b),
                    ..facts(Deed::Move)
                }),
                "{label}"
            );
        }
    }

    #[test]
    fn ordinary_labels_and_text_fields_run() {
        for label in [
            "Cancel",
            "Annulla",
            "Sender",
            "Posts",
            "Undelete list",
            "OK",
            "Save",
            "",
        ] {
            let b = control(label);
            assert!(
                !auto(&Facts {
                    element: Some(&b),
                    ..facts(Deed::Click)
                }),
                "{label}"
            );
        }
        let field = Element {
            role: Role::Text,
            label: "Send a message".into(),
            secure: false,
        };
        assert!(!auto(&Facts {
            element: Some(&field),
            ..facts(Deed::Click)
        }));
        let article = control(&"please send the report before you delete it ".repeat(4));
        assert!(!auto(&Facts {
            element: Some(&article),
            ..facts(Deed::Click)
        }));
    }

    #[test]
    fn enter_presses_the_default_button() {
        let f = |deed| Facts {
            default_button: Some("Delete"),
            ..facts(deed)
        };
        assert!(auto(&f(keys("enter"))));
        assert!(!auto(&f(keys("escape"))));
        assert!(!auto(&f(Deed::Type)));
    }

    #[test]
    fn deleting_files_asks_only_in_file_managers() {
        let finder = app("Finder", "com.apple.finder");
        let explorer = app("Windows Explorer", "explorer.exe");
        let notes = app("Notes", "com.apple.Notes");
        let with = |a: &'static str, deed| {
            let app = match a {
                "finder" => finder.clone(),
                "explorer" => explorer.clone(),
                _ => notes.clone(),
            };
            !reasons_to_ask(
                Mode::Auto,
                &Facts {
                    app: Some(&app),
                    ..facts(deed)
                },
            )
            .is_empty()
        };
        assert!(with("finder", keys("cmd+backspace")));
        assert!(with("explorer", keys("delete")));
        assert!(with("explorer", keys("shift+delete")));
        assert!(!with("finder", keys("backspace")));
        assert!(!with("notes", keys("delete")));
    }

    #[test]
    fn a_foreign_clipboard_asks() {
        assert!(auto(&facts(Deed::ReadClipboard { ours: false })));
        assert!(!auto(&facts(Deed::ReadClipboard { ours: true })));
        assert!(!auto(&facts(Deed::WriteClipboard)));
    }

    #[test]
    fn clips_long_text() {
        assert_eq!(clip("a  b\nc", 10), "a b c");
        assert_eq!(clip("abcdefgh", 5), "abcd…");
        assert_eq!(clip("a\u{202E}b\u{200B}c", 10), "abc");
    }
}
