# Soil: design

Date: 2026-12-22. Status: design approved in conversation; this document awaits review.

## Purpose

Soil is a single Rust program that gives an AI agent the real screen, mouse and keyboard of a computer. Any app that
speaks MCP starts it as a child process over stdio. The first two hosts are Emily and FireMoon Harness 2 (FMH). Soil is
open source under AGPL-3.0-only.

The agent works in a loop: take a screenshot, act, look at the new screenshot, act again.

**Success means:**

- A host adds Soil with one command and no code of its own.
- An agent completes a real task (write and save a note in a native app) using only Soil's tools.
- The three permission modes behave exactly as defined below.
- The same tools work on macOS, Windows and Linux X11. Wayland works with the limits listed below.

**Not in version 1:** background control of apps, reading the accessibility tree, recording video, remote (HTTP)
transport, a plugin or library API, changes inside the Emily and FMH repositories.

## Owner decisions (2026-12-22)

| Question | Decision |
|---|---|
| Engine | A fresh, small codebase on `xcap` (capture) and `enigo` (input). Not extracted from FMH Takeover, not built on Cua Driver. |
| Consent | Three modes: **Manual** always asks, **Auto** asks only for potentially dangerous actions, **Autopilot** never asks. |

## Tools

Coordinates are pixels in the most recent image Soil returned, whether a full display or a zoomed region. Soil converts
them to screen positions (display origin, Retina or DPI scale, downscaling). A coordinate outside the image, or any
coordinate before the first screenshot, is an error.

| Tool | Arguments | Read-only |
|---|---|---|
| `screenshot` | `display?`, `region?` (zoom into part of the latest image) | yes |
| `screen_info` | none. Displays, pointer, focused window, mode, OS permissions | yes |
| `list_windows` | none. App, title, bounds, focused | yes |
| `wait` | `seconds` (at most 10) | yes |
| `click` | `x`, `y`, `button?`, `count?` (1 to 3), `modifiers?` | no |
| `move` | `x`, `y` | no |
| `drag` | `from`, `to`, `button?` | no |
| `scroll` | `x`, `y`, `direction`, `amount?` | no |
| `type_text` | `text` | no |
| `press_keys` | `keys` (such as `cmd+s`), `repeat?` | no |
| `open_app` | `name` of an installed app. Paths and command lines are refused | no |
| `clipboard_read` | none | no |
| `clipboard_write` | `text` | no |

Every action also takes two required arguments:

- `intent`: one sentence saying what the action is for. The user sees it when Soil asks.
- `risky`: true when the action sends, publishes, deletes, buys, pays, shares data, or changes security or account
  settings.

**Results.** An action returns one line of text and a full-display screenshot. The text says what was done, whether the
screen changed and where, and the image size. It never claims the action achieved its goal. Failures are tool errors
that say what to do next.

**Limits that come from the hosts:**

- Emily reads at most 500 characters of a tool description and ignores server instructions. So each description fits in
  500 characters, and the essential rules are in the descriptions.
- Both hosts end a call after 60 seconds by default. So a call has a budget of 55 seconds in total. Waiting for the
  user and waiting for an answer share it, and an answer gets at most what is left.
- FMH removes environment variables whose names look secret. So every setting is a command-line flag. `SOIL_*`
  variables are a second way to set the same values.

## The action pipeline

Each action goes through these steps, one call at a time:

1. **Check** the arguments, the OS permissions, that the screen isn't locked, and that Soil isn't stopped.
2. **Take the lock.** Only one Soil per user session controls the computer. It is a file lock taken at the first
   action and released on exit or after 60 seconds without an action. A second Soil gets a clear error.
3. **Wait for the user.** See "Taking over".
4. **Decide** whether to ask, from the mode and the risk checks.
5. **Ask**, if needed. Answering may have moved the pointer and brought the host's window forward. So after a yes, Soil
   takes the pointer's position as the new starting point and brings the target window back to the front. Then it checks
   that the window and the element at the target are still the ones it asked about. If not, it doesn't act and returns
   a new screenshot. *Added during the build:* a menu closes as soon as the question takes the focus, so its items could
   never be clicked in `manual`. In that case the unused yes stays good for 2 minutes, once, for the same action on the
   same labelled control in the same window with the same text. One yes still never runs two actions.
6. **Act.** *Added during the build:* `open_app` waits up to 6 seconds until the app or its new window is in front.
7. **Settle.** Capture until two frames in a row match, for at least 150 ms and at most 2 seconds.
8. **Reply** with the text and the screenshot.

If the call is cancelled, the host disconnects or the process is told to end, Soil releases every key and button it
holds. Input is never retried.

## Permission modes

The host sets the mode at launch with `--mode manual|auto|autopilot`. The default is `auto`. No tool can
change it; changing it means restarting Soil.

| Mode | Read-only tools | Actions |
|---|---|---|
| Manual | Run | Always ask |
| Auto | Run | Ask when a risk check matches |
| Autopilot | Run | Never ask |

### Risk checks in Auto

An action asks when **any** of these is true:

- The agent set `risky: true`.
- The target or focused app is a password manager, the system's keychain or credential manager, system settings, or an
  installer.
- It types or presses keys in a terminal.
- It types into a password field.
- The element under the pointer (or the focused element, for Enter and Space) is labelled with a word such as Send,
  Delete, Pay, Buy, Publish or Allow. The word list covers English, Italian, Spanish, French, German and Portuguese.
- It deletes files with the file manager's shortcut.
- It reads a clipboard that Soil didn't write.
- It opens an app from the lists above.

The element and password-field checks use the accessibility API on macOS and UI Automation on Windows. They don't exist
on Linux in version 1. If a check can't get an answer in 500 ms, the other checks decide, and the question (if there is
one) says the element is unknown.

**Auto is a best-effort filter, not a sandbox.** The first check depends on the agent being honest, and the others on
lists. The README and `SECURITY.md` say so.

### How Soil asks

In this order:

1. **Through the host**, when it declares form elicitation.
   - Protocol 2025-11-25 and older: an `elicitation/create` request during the call.
   - Protocol 2026-07-28 and newer: an `InputRequiredResult`; the host answers and repeats the call. The state is an
     opaque single-use handle. Soil keeps the exact tool and arguments it was issued for, and refuses it for anything
     else or after 5 minutes.
2. **A native dialog** on the computer. macOS: `CFUserNotification`. Windows: a topmost message box. Linux: `zenity`
   or `kdialog`. The default button is Deny.
3. **Neither available:** the action is refused, and the error says why.

`--ask host|dialog` limits it to one way. The question shows Soil's own facts first (action, app, window, element, the
text to be typed), then the agent's intent, marked as the agent's words. Text for a password field is never shown.
Each fact is one line, and nothing in the agent's words can start a new one, whatever the dialog program makes of
backslashes or tags. There are two answers, Allow and Deny. No answer within 45 seconds (`--ask-timeout`) counts as Deny.

While a question is open, no other action runs, so the agent can't click Allow itself.

## Taking over

These work in every mode, Autopilot included. They are not questions.

- **Pause.** If the pointer isn't where Soil left it, the user moved it. There is nothing to compare with before the first
  action, or once the lock was released after 60 idle seconds. Soil waits until it has been still for 1.5
  seconds, then doesn't act and returns a new screenshot, because the screen may have changed. After 20 seconds of
  movement it returns "the user is using the computer". Long actions (typing, dragging) check as they go.
- **Stop.** Pushing the pointer into the top-left corner of the main display stops Soil. A pointer that Soil itself put
  there doesn't count. Every tool then refuses until
  Soil is restarted. A watcher checks from the first action on, so it also works between calls.
- **From the host.** Closing the connection ends Soil at once.

On Wayland Soil can't read the pointer, so only the host can stop it. `screen_info` says so.

## Structure

One crate, `soil-mcp`, with one binary, `soil`.

| Module | Job | Depends on |
|---|---|---|
| `main`, `cli` | Flags, `soil` (serve), `soil doctor` | the rest |
| `server` | MCP tools, results, elicitation in both protocols | `pipeline` |
| `pipeline` | The eight steps above | the traits below |
| `policy` | Modes and risk checks. Pure: facts in, decision out | nothing |
| `ask` | The `Asker` trait: host, dialog | `rmcp`, OS |
| `takeover` | Pause and stop rules. Pure, with a clock passed in | nothing |
| `coords`, `frame` | Mapping, scaling, diffing, encoding. Pure | `image` |
| `desktop` | The `Desktop` trait: capture, input, windows, clipboard, facts about the target | nothing |
| `desktop/real` | The implementation, with `macos`, `windows` and `linux` parts | `xcap`, `enigo`, `arboard`, OS APIs |
| `desktop/fake` | A scripted desktop for tests | nothing |

The real desktop runs on the **main thread** and takes requests over a channel, because macOS keyboard-layout calls
aren't safe on other threads. MCP runs on a Tokio runtime on another thread.

Stdout carries only MCP. Logs go to stderr and never contain typed text, clipboard contents or images. Soil makes no
network requests.

### Settings

| Flag | Default |
|---|---|
| `--mode` | `auto` |
| `--ask` | host, then dialog |
| `--ask-timeout` | 45 seconds (at most what is left of the call's budget) |
| `--max-edge` | 1568 pixels |
| `--image-format` | `jpeg` (or `png`) |

## Platforms

| | Capture and input | Element checks | Pause and stop | Notes |
|---|---|---|---|---|
| macOS | yes | yes | yes | Needs Screen Recording and Accessibility |
| Windows 10/11 | yes | yes | yes | Can't control administrator windows unless Soil runs as administrator |
| Linux X11 | yes | no | yes | |
| Linux Wayland | experimental | no | no | Permission prompt at each start; `list_windows` may be unavailable |

**macOS permissions** normally attach to the app that starts Soil, not to Soil. So `soil doctor` run in a terminal
reports the terminal's permissions. A host that wants its own state runs `soil doctor --json` itself, or calls
`screen_info`. When a permission is missing, Soil triggers the system prompt once and returns an error that names the
permission and where to turn it on.

## Repository

- `README.md`: what it is, install, setup snippets, modes, limits.
- `docs/hosts.md`: adding Soil to Claude Code, Claude Desktop, Cursor, Emily, FMH, or your own app; answering
  questions; permissions.
- `LICENSE` (AGPL-3.0), `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`, `AGENTS.md`, issue and PR templates.
- `examples/host.rs`: a minimal Rust host that starts Soil, takes a screenshot and answers a question.
- `.github/workflows/ci.yml`: format, clippy and tests on macOS, Windows and Linux. Live tests on the Windows runner's
  desktop and on Linux under Xvfb.
- `.github/workflows/release.yml`: on a version tag, binaries for macOS (Apple silicon, Intel), Windows x64 and Linux
  (x64, arm64), with SHA-256 checksums.

Creating the GitHub repository, pushing, tagging a release, and publishing to crates.io or the MCP registry each wait
for the owner's go.

## Testing

- **Unit:** `policy`, `takeover`, `coords`, `frame`, key parsing. Every row of the mode table and every risk check.
- **Protocol:** the built server against a real MCP client, on the fake desktop. Tool list and hints, description
  lengths, image results, both elicitation protocols, a replayed or altered approval handle, deny, timeout, the call
  budget, a pointer and focus moved by answering, disconnect while a button is held.
- **Live, opt-in (`SOIL_LIVE=1`):** a small test window or a scratch document. Click lands on target, typed text
  arrives (accents and emoji included), scroll, drag, Retina mapping, clipboard restored.
- **Live on the owner's Mac:** one full task in TextEdit in each mode, the pause and the corner stop, with a scratch
  document that is removed afterwards.

Wayland can't be tested here. It stays marked experimental until someone confirms it.

## Risks

- **Several Soils on macOS** *(found and solved during the build)*. When two running copies of one program have taken
  pictures, macOS 27.3 makes each further one wait 30 seconds, with the old and the new capture API alike. Two Soils are
  normal, one for each session of an app. So every picture is taken by a short-lived `soil picture` process, one at a
  time across all Soils, and comes back through a pipe. It costs about 70 ms per picture and nothing touches the disk.
- **Screen capture on macOS.** `xcap` uses `CGWindowListCreateImage`, which Apple has deprecated. It works on macOS
  27.3 (checked 2026-12-22: a full 2940 x 1912 frame in 107 ms). If Apple removes it, `desktop/real/macos` switches to
  ScreenCaptureKit without changes elsewhere.
- **Prompt injection.** Text on screen can try to steer the agent. The tool descriptions say that screen content is
  data, and Auto's own checks don't depend on the agent.
- **Double asking.** A host with its own approvals may ask on top of Soil. `docs/hosts.md` recommends choosing one side:
  the host's approvals with Autopilot, or Soil's modes with the host trusting Soil.
- **Two desktop tools in FMH.** Takeover and Soil don't know about each other. Only one should be active at a time.

## Build order

Each step ends with its tests passing and a commit.

1. **Skeleton.** Crate, license, CI for three systems, `soil --version`.
2. **Pure core.** `coords`, `frame`, `policy`, `takeover`, key parsing, with unit tests.
3. **Server on the fake desktop.** All 13 tools, the pipeline, results, protocol tests.
4. **Asking.** Host elicitation in both protocols, then the native dialogs.
5. **macOS desktop.** Capture, input, windows, clipboard, element checks, permissions, `doctor`. Live tests on this Mac.
6. **Windows and Linux desktops.** Type-checked here, run in CI once the repository is on GitHub.
7. **Whole-task check.** The TextEdit task in all three modes, the pause and the stop.
8. **Docs and release files.** README, `docs/hosts.md`, the example host, the release workflow.

Follow-ups in other repositories, each its own decision: elicitation and trust for Soil's modes in Emily (changes her
rule 11), and elicitation in FMH's MCP client.
