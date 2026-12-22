# Adding Soil to an app

Soil is an MCP server on stdio. An app that can start one needs only the command `soil`. If the app doesn't find it,
use the full path, which `which soil` (or `where soil` on Windows) prints.

- [Claude Code](#claude-code)
- [Claude Desktop](#claude-desktop)
- [Cursor](#cursor)
- [FireMoon Harness](#firemoon-harness)
- [Emily](#emily)
- [Your own app](#your-own-app)

## macOS permissions

macOS gives the Screen Recording and Accessibility permissions to the app that starts Soil, not to Soil. The first time
they are missing, macOS shows its prompts, and Soil's answer says what to turn on. Turn both on for your app in System
Settings, Privacy & Security, then restart the app.

`soil doctor` in a terminal reports on the terminal. To see what your app has, ask the agent to call `screen_info`.

## Claude Code

```sh
claude mcp add soil -- soil --mode auto
```

Claude Code also has its own permission prompts. To be asked only by Soil, allow the tools of this server in Claude
Code's settings:

```json
{ "permissions": { "allow": ["mcp__soil"] } }
```

## Claude Desktop

Settings, Developer, Edit Config:

```json
{
  "mcpServers": {
    "soil": { "command": "/full/path/to/soil", "args": ["--mode", "auto"] }
  }
}
```

## Cursor

`~/.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "soil": { "command": "soil", "args": ["--mode", "auto"] }
  }
}
```

## FireMoon Harness

Add an MCP server:

```json
{ "transport": "stdio", "command": "soil", "args": ["--mode", "auto"] }
```

- FireMoon doesn't pass Soil's questions on, so they appear as a dialog on the screen.
- Turn FireMoon's own Takeover off while you use Soil. They don't know about each other.

## Emily

Add a local connector with the command `soil`. Emily makes a card for every action that isn't read-only, whatever Soil's
mode is. So start Soil with `--mode autopilot` and let the cards ask, or you are asked twice.

- Emily closes a connector after 10 idle minutes and starts it again when needed. The agent then takes a new screenshot.

## Your own app

Start `soil`, speak MCP over its stdin and stdout, and show its images to the model.
[`examples/host.rs`](../examples/host.rs) is a complete host in about 100 lines:

```sh
cargo run --example host
```

What matters:

1. **Give the model every image.** Positions are pixels of the last image Soil sent. An app that drops or resizes
   images makes the agent miss. If your model scales images down, pass its limit as `--max-edge`.
2. **Allow 60 seconds per call.** Soil answers within 55, including the time it waits for the user.
3. **Send one action at a time.** Soil queues calls that arrive together, but the second one would act on a screen the
   agent hasn't seen.
4. **Answer Soil's questions, if you can.** Declare the `elicitation` capability and show the message with two buttons.
   Soil asks for no fields: accepting the form is the yes, anything else is a no. Both protocol generations work:
   - up to 2025-11-25, Soil sends `elicitation/create` during the call;
   - from 2026-07-28, the call returns an input-required result, and you repeat it with the answer and the same
     `requestState`.

   Without that capability Soil shows a dialog of its own. `--ask host` turns the dialog off, for example when nobody
   sits at the screen: actions that need a yes are then refused.
5. **Decide who asks.** Your app's approvals with `--mode autopilot`, or Soil's modes and no approval of your own. Both
   together ask twice.
6. **Close stdin to end it.** Soil lets go of every key and button and exits. Cancelling a call does the same for that
   call.

For the state of the permissions before you start a session, run `soil doctor --json` from your app. It exits with 0
when everything works:

```json
{
  "ok": true,
  "version": "0.1.0",
  "os": "macos",
  "permissions": { "screen_recording": true, "accessibility": true },
  "locked": false,
  "displays": [
    { "name": "Built-in Retina Display", "area": { "x": 0.0, "y": 0.0, "width": 1470.0, "height": 956.0 }, "scale": 2.0, "main": true }
  ],
  "limits": []
}
```

`null` for a permission means the system has none.

Only one Soil controls a computer at a time. A second one can look, but its actions are refused until the first one has
been idle for a minute or has ended.
