# Contributing

Thank you for helping. Bug reports from real desktops are as valuable as code, most of all from Wayland, from several
displays with different scales, and from keyboards that aren't Latin.

## Build and test

You need Rust 1.89 or newer. On Linux, also the packages in `scripts/linux-packages.txt`.

```sh
cargo test                              # everything that needs no screen
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The live test takes over your mouse and keyboard for about half a minute. It uses a window of its own:

```sh
SOIL_LIVE=1 cargo test --test live      # on your own screen
scripts/live-linux.sh                   # on a virtual one, Linux only
```

## How it fits together

| Module | Job |
|---|---|
| `server`, `tools` | MCP: the tools, their arguments, results, questions through the host |
| `pipeline` | One action from call to screenshot: checks, waiting, asking, acting |
| `policy` | When to ask. Pure functions and word lists |
| `takeover` | When the user takes over. Pure rules |
| `ask` | The question and the ways to ask it |
| `frame`, `geometry`, `keys` | Pictures, positions, key names |
| `desktop` | The `Desktop` trait, a scripted one for tests, and the real one for each system |

Behavior belongs in `pipeline`, `policy` and `takeover`, where the scripted desktop can test it. The system modules only
do what the trait asks.

## Changes

- Keep a pull request to one thing, with a test that fails without it.
- Anything that lets an action run with less asking needs a clear reason in the description.
- New words and apps for `auto` go into the lists in `src/policy.rs`.
- Nothing may be printed to stdout except MCP, and nothing typed, copied or captured may be logged.

By contributing you agree that your work is licensed under AGPL-3.0-only.
