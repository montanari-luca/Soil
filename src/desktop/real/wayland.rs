//! Control of a Wayland desktop through its portal. Experimental: it needs a desktop with the RemoteDesktop portal
//! (GNOME and KDE have it), and the user allows it in the desktop's own dialog at each start.

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{Screencast, SelectSourcesOptions, SourceType, Stream};
use ashpd::desktop::{PersistMode, Session};
use pollster::block_on;

use super::*;

pub struct Portal {
    remote: RemoteDesktop,
    session: Session<RemoteDesktop>,
    /// The displays the user shares, which positions are relative to.
    streams: Vec<Stream>,
}

fn refused(e: ashpd::Error) -> String {
    format!("the Wayland desktop doesn't let Soil control it: {e}")
}

fn state(down: bool) -> KeyState {
    if down {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

impl Portal {
    pub fn open() -> Res<Self> {
        block_on(async {
            let remote = RemoteDesktop::new().await?;
            let cast = Screencast::new().await?;
            let session = remote.create_session(Default::default()).await?;
            let devices = SelectDevicesOptions::default()
                .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                .set_persist_mode(PersistMode::DoNot);
            remote.select_devices(&session, devices).await?;
            // Sharing the screens is what makes absolute positions possible.
            let sources = SelectSourcesOptions::default()
                .set_sources(SourceType::MONITOR)
                .set_multiple(true);
            cast.select_sources(&session, sources).await?;
            let shared = remote
                .start(&session, None, Default::default())
                .await?
                .response()?;
            let streams = shared.streams().to_vec();
            Ok(Self {
                remote,
                session,
                streams,
            })
        })
        .map_err(refused)
    }

    pub fn move_pointer(&self, to: Point) -> Res<()> {
        let place = |s: &Stream| {
            let (x, y) = s.position().unwrap_or((0, 0));
            let (width, height) = s.size()?;
            let area = Rect::new(x.into(), y.into(), width.into(), height.into());
            area.contains(to)
                .then(|| (s.pipe_wire_node_id(), to.x - area.x, to.y - area.y))
        };
        let (stream, x, y) = self
            .streams
            .iter()
            .find_map(place)
            .ok_or("the user didn't share that display when the desktop asked")?;
        block_on(self.remote.notify_pointer_motion_absolute(
            &self.session,
            stream,
            x,
            y,
            Default::default(),
        ))
        .map_err(refused)
    }

    pub fn button(&self, button: Button, down: bool) -> Res<()> {
        // Linux input codes.
        let code = match button {
            Button::Left => 0x110,
            Button::Right => 0x111,
            Button::Middle => 0x112,
        };
        block_on(self.remote.notify_pointer_button(
            &self.session,
            code,
            state(down),
            Default::default(),
        ))
        .map_err(refused)
    }

    pub fn scroll(&self, direction: Direction, amount: u32) -> Res<()> {
        let (axis, step) = match direction {
            Direction::Up => (Axis::Vertical, -1),
            Direction::Down => (Axis::Vertical, 1),
            Direction::Left => (Axis::Horizontal, -1),
            Direction::Right => (Axis::Horizontal, 1),
        };
        for _ in 0..amount {
            block_on(self.remote.notify_pointer_axis_discrete(
                &self.session,
                axis,
                step,
                Default::default(),
            ))
            .map_err(refused)?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn keysym(&self, keysym: i32, down: bool) -> Res<()> {
        block_on(self.remote.notify_keyboard_keysym(
            &self.session,
            keysym,
            state(down),
            Default::default(),
        ))
        .map_err(refused)
    }

    pub fn key(&self, key: Key, down: bool) -> Res<()> {
        self.keysym(keysym(key), down)
    }

    pub fn text(&self, text: &str) -> Res<()> {
        for c in text.chars() {
            self.keysym(keysym(Key::Char(c)), true)?;
            self.keysym(keysym(Key::Char(c)), false)?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

/// The X11 name of a key, which the portal uses too.
fn keysym(key: Key) -> i32 {
    match key {
        // Latin-1 characters are their own names; the rest of Unicode has a range.
        Key::Char(c) if matches!(u32::from(c), 0x20..=0x7E | 0xA0..=0xFF) => c as i32,
        Key::Char(c) => 0x0100_0000 | c as i32,
        Key::Enter => 0xFF0D,
        Key::Tab => 0xFF09,
        Key::Space => 0x20,
        Key::Backspace => 0xFF08,
        Key::Delete => 0xFFFF,
        Key::Escape => 0xFF1B,
        Key::Home => 0xFF50,
        Key::Left => 0xFF51,
        Key::Up => 0xFF52,
        Key::Right => 0xFF53,
        Key::Down => 0xFF54,
        Key::PageUp => 0xFF55,
        Key::PageDown => 0xFF56,
        Key::End => 0xFF57,
        Key::F(n) => 0xFFBD + i32::from(n),
        Key::Modifier(Modifier::Shift) => 0xFFE1,
        Key::Modifier(Modifier::Control) => 0xFFE3,
        Key::Modifier(Modifier::Alt) => 0xFFE9,
        Key::Modifier(Modifier::Meta) => 0xFFEB,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_their_x11_names() {
        assert_eq!(keysym(Key::Char('a')), 0x61);
        assert_eq!(keysym(Key::Char('è')), 0xE8);
        assert_eq!(keysym(Key::Char('€')), 0x0100_20AC);
        assert_eq!(keysym(Key::F(1)), 0xFFBE);
        assert_eq!(keysym(Key::F(12)), 0xFFC9);
    }
}
