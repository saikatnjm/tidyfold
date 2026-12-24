# Contributing to Tidyfold

Thanks for helping. Tidyfold is meant for everyone, including people who will never read this file,
so two things matter most: it must stay **simple to use**, and it must stay **small and fast**.
And one rule above all: **it never deletes anything for good.**

## Reporting a problem

Open an issue and pick **Bug report**. A screenshot and which system you use make most problems
easy to fix.

## Working on the code

Tidyfold is plain Rust (stable) with [egui](https://github.com/emilk/egui) for the window, and no
other dependencies.

```bash
cargo run
```

On Linux you may need `libxkbcommon-dev libwayland-dev libgl1-mesa-dev`. Builds use 2 jobs
(`.cargo/config.toml`) so your computer stays usable while Rust compiles.

To try it on a scratch folder instead of your real home, point `HOME` at it (on Linux and
macOS):

```bash
HOME=/tmp/tidyfold-demo XDG_CONFIG_HOME=/tmp/tidyfold-demo/.config cargo run
```

For screenshots, `TIDYFOLD_SHOT=shot.png` saves one once the window has settled and quits.
`TIDYFOLD_VIEW` picks the first screen (`clean`, `cat:images`, `folder:/some/path`),
`TIDYFOLD_LIST=1` starts in list view, `TIDYFOLD_THEME=light|dark` overrides the system theme,
`TIDYFOLD_OPEN=1` opens the duplicates list on the Clean screen, `TIDYFOLD_SELECT=<name>`
selects a file (add `TIDYFOLD_QUICK=1` to open it in Quick Look), and `TIDYFOLD_NO_INFO=1`
hides the details panel. `TIDYFOLD_VIEW=watch` with `TIDYFOLD_WATCH=<address>` adds a media server,
and `TIDYFOLD_FILM=<words>` opens a film (`TIDYFOLD_WATCH_PLAY=1` plays it).
`TIDYFOLD_MOVIES=<0 to 6>` picks the page; `TIDYFOLD_PLAY_AT`, `TIDYFOLD_PLAY_FOR` (seconds),
`TIDYFOLD_PLAY_MENU` and `TIDYFOLD_PLAY_HOVER` (0 to 1) set the player up.

### Where things are

See the table in [PLAN.md](PLAN.md#how-its-built).

### Before opening a pull request

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

The same checks run on Windows, macOS and Linux for every pull request.

- **Never delete for good.** Removing goes through `trash.rs`, always with Undo.
- **Keep it light.** No new dependency without a good reason, nothing that blocks the window,
  heavy work on background threads, no polling.
- **Plain words in the UI.** "Move to Trash", not "Unlink".
- Keep changes small and focused, and say how you tested them.
