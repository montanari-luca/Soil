# Soil

Soil gives an AI agent the real screen, mouse and keyboard of your computer. It is one small program that any app can
start as an [MCP](https://modelcontextprotocol.io) server over stdio. It runs on macOS, Windows and Linux.

The agent works the way you do: it looks at the screen, does one thing, looks again, and goes on.

```
screenshot → click → screenshot → type → screenshot → …
```

Every action answers with a new screenshot, so the agent always sees what its last step did.

## Install

Download a build from the [releases](https://github.com/montanari-luca/Soil/releases), or build it with Rust 1.89 or
newer:

```sh
cargo install --git https://github.com/montanari-luca/Soil
```

The builds aren't signed yet, so macOS blocks a downloaded one, and Windows may warn about it. Compare it with
`SHA256SUMS` on the release page, then let it run on macOS with `xattr -d com.apple.quarantine soil`.

On Linux, install the packages in [`scripts/linux-packages.txt`](scripts/linux-packages.txt) first, and `zenity` or
`kdialog` for Soil's questions. The downloads need Ubuntu 24.04, Debian 13 or newer.

Then check that Soil can see and control your computer:

```sh
soil doctor
```

## Add it to your app

Soil needs no setup of its own. Give your app the command `soil`:

```sh
claude mcp add soil -- soil --mode auto
```

```json
{
  "mcpServers": {
    "soil": { "command": "soil", "args": ["--mode", "auto"] }
  }
}
```

[docs/hosts.md](docs/hosts.md) has the steps for Claude Code, Claude Desktop, Cursor, Emily and FireMoon Harness, and
explains how to add Soil to an app of your own.

## You stay in charge

You choose how much Soil asks. The agent can't change it.

| `--mode` | Before an action |
|---|---|
| `manual` | Always asks |
| `auto` (default) | Asks when the action looks dangerous |
| `autopilot` | Never asks |

Looking at the screen never asks.

In `auto`, Soil asks when the agent says an action is risky, and also on its own when it would:

- press a button such as Send, Delete, Pay, Publish or Allow (in six languages),
- touch a password manager, the system settings or an installer,
- type into a terminal or a password field,
- delete files with a shortcut,
- read a clipboard that Soil didn't fill.

The question comes through your app when it supports MCP elicitation, else in a dialog on your screen. No answer means
no.

**Taking over works in every mode:**

- **Move the mouse** and Soil pauses. It goes on once your hand rests, after a fresh look at the screen.
- **Push the pointer into the top-left corner** of the main display and Soil stops until it is started again.

> [!WARNING]
> `auto` is a filter, not a sandbox. It depends on lists and on an honest agent, and text on the screen can try to
> mislead the agent. Don't leave Soil alone with things you can't undo. See [SECURITY.md](SECURITY.md).

## Tools

| Tool | What it does |
|---|---|
| `screenshot` | Shows a display, or zooms into part of the last image |
| `screen_info`, `list_windows` | Displays, permissions, open windows |
| `wait` | Waits up to 10 seconds, then shows the screen |
| `click`, `move`, `drag`, `scroll` | The mouse, at pixels of the last image |
| `type_text`, `press_keys` | The keyboard |
| `open_app` | Opens an installed app, or brings it to the front |
| `clipboard_read`, `clipboard_write` | The clipboard |

Each action also takes `intent`, a sentence for you to read when Soil asks, and `risky`.

## Settings

| Flag | Variable | Default | |
|---|---|---|---|
| `--mode` | `SOIL_MODE` | `auto` | `manual`, `auto` or `autopilot` |
| `--ask` | `SOIL_ASK` | `auto` | `host`: only through the app. `dialog`: only on the screen |
| `--ask-timeout` | `SOIL_ASK_TIMEOUT` | `45` | Seconds to wait for an answer |
| `--max-edge` | `SOIL_MAX_EDGE` | `1568` | Longest edge of the images, in pixels |
| `--image-format` | `SOIL_IMAGE_FORMAT` | `jpeg` | or `png` |

## What works where

| | See and control | Knows what a button does | Pause and stop with the mouse |
|---|---|---|---|
| macOS | yes | yes | yes |
| Windows 10 and 11 | yes | yes | yes |
| Linux, X11 | yes | no | yes |
| Linux, Wayland | experimental | no | no |

- **macOS** asks for the Screen Recording and Accessibility permissions. They belong to the app that starts Soil.
- **Windows** doesn't let Soil control programs that run as administrator, unless Soil does too.
- **Linux:** where Soil can't tell what a button does, `auto` relies on the agent's own judgement for clicks. Use
  `manual` when that isn't enough.
- **Wayland:** the desktop asks for permission at each start. It needs the RemoteDesktop portal, which GNOME and KDE
  have.

Soil makes no network requests. It writes no screenshots, typed text or clipboard contents to disk or to its log. Your
app sends the screenshots to the model it uses.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Soil is free software under the [AGPL-3.0](LICENSE). An app that only starts
Soil as a separate program and talks to it over MCP isn't changed by that license in our reading, but this isn't legal
advice.
