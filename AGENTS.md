# Working on Soil

Soil is an MCP server (stdio) that gives agents the real screen, mouse and keyboard. Read `CONTRIBUTING.md` for the
module map and the commands, and `docs/superpowers/specs/2026-12-22-soil-design.md` for the reasons.

Rules that aren't obvious from the code:

- Stdout belongs to MCP. Use `eprintln!`, and never log typed text, clipboard contents or images.
- Tool descriptions stay under 500 characters, because some hosts cut them there. The server's instructions may be
  ignored, so the rules an agent needs are in the descriptions.
- A reply that carries a screenshot is never marked as an error, because some hosts drop the image of a failed call.
- A call ends within 55 seconds, waiting included. Hosts give up after 60.
- Input is never retried.
- `Soil.state.pointer` is set before the pointer moves, or the watcher takes Soil's own move for the user's.
- On macOS, `enigo` types "a" for a character the keyboard layout doesn't have. `real/macos.rs` looks keys up itself.
- On macOS, two running copies of one program that have both taken pictures block each other for 30 seconds per picture.
  So a Soil that serves never takes one itself: `soil picture` does, one at a time, and ends. See `real/macos.rs`.
- The live test (`SOIL_LIVE=1`) takes over the computer. Don't run it while someone is using it.
