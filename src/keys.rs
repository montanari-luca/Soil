//! Key names as agents write them: `cmd+s`, `ctrl+shift+t`, `enter`, `f5`, `ctrl++`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Modifier {
    /// Command on macOS, the Windows key, Super on Linux.
    Meta,
    Control,
    /// Option on macOS.
    Alt,
    Shift,
}

impl Modifier {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "win" | "windows" => Modifier::Meta,
            "ctrl" | "control" => Modifier::Control,
            "alt" | "option" | "opt" => Modifier::Alt,
            "shift" => Modifier::Shift,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Modifier::Meta if cfg!(target_os = "macos") => "cmd",
            Modifier::Meta if cfg!(windows) => "win",
            Modifier::Meta => "super",
            Modifier::Control => "ctrl",
            Modifier::Alt if cfg!(target_os = "macos") => "option",
            Modifier::Alt => "alt",
            Modifier::Shift => "shift",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A key that types this character.
    Char(char),
    Enter,
    Tab,
    Space,
    Backspace,
    /// Forward delete.
    Delete,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1 to F20.
    F(u8),
    /// A modifier pressed on its own.
    Modifier(Modifier),
}

impl Key {
    fn parse(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return (!c.is_control() && c != ' ')
                .then(|| Key::Char(c.to_lowercase().next().unwrap_or(c)));
        }
        let lower = name.to_ascii_lowercase().replace(['_', '-', ' '], "");
        if let Some(n) = lower
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .filter(|n| (1..=20).contains(n))
        {
            return Some(Key::F(n));
        }
        Some(match lower.as_str() {
            "enter" | "return" => Key::Enter,
            "tab" => Key::Tab,
            "space" | "spacebar" => Key::Space,
            "backspace" => Key::Backspace,
            // On a Mac keyboard the key named "delete" is backspace, but agents mean forward delete by it.
            "delete" | "del" | "forwarddelete" => Key::Delete,
            "escape" | "esc" => Key::Escape,
            "up" | "arrowup" | "uparrow" => Key::Up,
            "down" | "arrowdown" | "downarrow" => Key::Down,
            "left" | "arrowleft" | "leftarrow" => Key::Left,
            "right" | "arrowright" | "rightarrow" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "pgup" => Key::PageUp,
            "pagedown" | "pgdn" | "pgdown" => Key::PageDown,
            "plus" => Key::Char('+'),
            "minus" => Key::Char('-'),
            "comma" => Key::Char(','),
            "period" | "dot" => Key::Char('.'),
            "slash" => Key::Char('/'),
            _ => return Modifier::parse(name).map(Key::Modifier),
        })
    }

    fn name(self) -> String {
        match self {
            Key::Char(c) => c.to_string(),
            Key::F(n) => format!("f{n}"),
            Key::Modifier(m) => m.name().into(),
            other => format!("{other:?}").to_ascii_lowercase(),
        }
    }
}

/// One key with the modifiers held while it is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Vec<Modifier>,
    pub key: Key,
}

impl Chord {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let bad = |part: &str| {
            format!(
                "\"{part}\" isn't a key. Write one shortcut such as cmd+s, ctrl+shift+t, enter, escape, pagedown or \
                 f5. Use type_text for text."
            )
        };
        if text.is_empty() {
            return Err(bad(text));
        }
        // `ctrl++` and `+`: the last plus is the key itself.
        let (before, last) = match text.strip_suffix('+') {
            Some(rest) => (rest.strip_suffix('+').unwrap_or(rest), "+"),
            None => text.rsplit_once('+').unwrap_or(("", text)),
        };
        if last == "+" && !before.is_empty() && !text.ends_with("++") {
            return Err(bad(text));
        }
        let mut modifiers = Vec::new();
        for part in before.split('+').filter(|_| !before.is_empty()) {
            let modifier = Modifier::parse(part).ok_or_else(|| bad(part))?;
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        }
        let key = Key::parse(last.trim()).ok_or_else(|| bad(last))?;
        Ok(Self { modifiers, key })
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for m in &self.modifiers {
            write!(f, "{}+", m.name())?;
        }
        write!(f, "{}", self.key.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> (Vec<Modifier>, Key) {
        let c = Chord::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        (c.modifiers, c.key)
    }

    #[test]
    fn parses_shortcuts() {
        use Modifier::*;
        assert_eq!(chord("cmd+s"), (vec![Meta], Key::Char('s')));
        assert_eq!(
            chord("Ctrl+Shift+T"),
            (vec![Control, Shift], Key::Char('t'))
        );
        assert_eq!(chord("option+left"), (vec![Alt], Key::Left));
        assert_eq!(chord("win+r"), (vec![Meta], Key::Char('r')));
        assert_eq!(chord("Return"), (vec![], Key::Enter));
        assert_eq!(chord("page_down"), (vec![], Key::PageDown));
        assert_eq!(chord("F12"), (vec![], Key::F(12)));
        assert_eq!(chord("f"), (vec![], Key::Char('f')));
        assert_eq!(chord("shift"), (vec![], Key::Modifier(Shift)));
        assert_eq!(chord("ctrl+è"), (vec![Control], Key::Char('è')));
    }

    #[test]
    fn plus_can_be_the_key() {
        assert_eq!(chord("+"), (vec![], Key::Char('+')));
        assert_eq!(chord("ctrl++"), (vec![Modifier::Control], Key::Char('+')));
        assert_eq!(
            chord("cmd+shift+plus"),
            (vec![Modifier::Meta, Modifier::Shift], Key::Char('+'))
        );
    }

    #[test]
    fn refuses_text_and_unknown_keys() {
        for text in [
            "",
            "hello",
            "cmd+",
            "foo+s",
            "f21",
            "a+b",
            "cmd s",
            "cmd+s cmd+w",
        ] {
            assert!(Chord::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn repeated_modifiers_count_once() {
        assert_eq!(
            chord("ctrl+control+a"),
            (vec![Modifier::Control], Key::Char('a'))
        );
    }
}
