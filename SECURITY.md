# Security

Soil lets a program control a computer. Please read what it protects against and what it doesn't.

## What Soil promises

- The permission mode is set when Soil starts. Nothing the agent sends can change it.
- In `manual`, each action runs only after its own yes. One yes never runs two actions. If the screen changed while you
  answered, for example because a menu closed, nothing runs, and your yes stays good for 2 minutes for that same action
  on that same control.
- No answer, a closed dialog, a lost connection or an error is a no.
- While a question is open, no action runs, so the agent can't answer it.
- A question shows the app, window, control and text as Soil read them, before the agent's own words.
- Text for a field that the system reports as a password field is never shown in a question.
- Moving the mouse pauses Soil and the top-left corner stops it, in every mode (not on Wayland).
- When a call is cancelled, or the app or Soil ends normally, every key and button is released.
- Soil makes no network requests and keeps no screenshots, typed text or clipboard contents.

## What it doesn't protect against

- **`auto` is a filter, not a sandbox.** It trusts the agent to mark risky actions, and its own checks are lists of apps
  and words. A button with an unusual name, a picture of a button, or a page that hides what it does can slip through.
  On Linux it can't read buttons at all.
- **Prompt injection.** A page, mail or document on the screen can contain text that tries to steer the agent. Soil's
  tool descriptions tell the agent that such text isn't an instruction. That helps, but models can still be fooled.
- **What the agent sees.** Screenshots contain everything visible, and your app sends them to its model.
- **The app that starts Soil.** It has the same permissions and can do all this without Soil.

For work you can't undo, use `manual`, or a separate user account or virtual machine.

## Reporting a problem

Please report vulnerabilities privately, through "Report a vulnerability" on the repository's Security tab, not in a
public issue. Useful reports: a way to run an action without a yes in `manual`, to change the mode, to answer a question
from the agent's side, to forge what a question shows, or to keep acting after a stop.
