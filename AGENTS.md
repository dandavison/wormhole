# wormhole: instructions for agents

Wormhole is a macOS project/worktree manager that pairs each git repo or branch worktree (`repo:branch` in `~/worktrees`) with a terminal workspace and an optional Cursor/VS Code `.code-workspace` window, exposed via an HTTP server and thin CLI client.

## Build and test

- Prefer `Makefile` targets over raw `cargo` commands (`make build`, `make test`).
- Always build with `--release` (`make build`) unless instructed otherwise.
- Never run `make integration-test-ui-ask-for-permission-to-run` without asking the user first — it drives a real editor window and steals focus.
- Never disturb the user's running production server on port `7117` (Desktop 1, Alacritty + tmux) while developing or testing.

## Architecture highlights

- **Remote-capable split:** Workspace operations (terminal sessions, worktrees, KV, commands) live in the HTTP server; the CLI is a thin client (`-o json` supported everywhere). Presentation-only ops (app focus, local editor launch) stay client-side via Hammerspoon.
- **Filesystem as source of truth:** Projects are discovered from `search_paths` and `~/worktrees/<repo>/<branch>/<repo>`. Only `wormhole kv` persists JSON files under `<git_common_dir>/wormhole/kv/`.
- **2D grid:** X-axis is projects (navigation ring in `src/projects.rs`); Y-axis is terminal (default, lower row) and opt-in editor (upper row).

## Active design: Rex terminal backend

Goal: add [Rex](https://www.superlogical.com/rex) as a first-class terminal backend alongside `Alacritty { tmux: true }`, while allowing Alacritty + tmux on Desktop 1 (`WORMHOLE_PORT=7117`) and Rex + Wormhole on Desktop 2 (`WORMHOLE_PORT=7118`, `WORMHOLE_TERMINAL=rex`) to run side by side without interfering.

### Decisions

1. **Mapping:** One Rex **session** per Wormhole project (`label = store_key`, e.g. `wormhole`, `delta-tui:finder-apps`). Projects show in Rex's sidebar (`cmd+/`) and session picker (`cmd+k`), can hold multiple tabs, and `wormhole project close` kills the session cleanly (`rex kill <session_id>`).
2. **Backend selection:** Replace `pub const TERMINAL` in `src/config.rs` with runtime `config::terminal()` read from `terminal = "tmux" | "rex"` in `wormhole.toml`, overridden by `WORMHOLE_TERMINAL` (default `"tmux"`). Route all direct `crate::tmux::*` callers (`handlers/dashboard.rs`, `handlers/project.rs`, `wormhole.rs`) through `Terminal`.
3. **Strict `[project_layout]` sizing:** Rex's `rex split --ratio <PCT>` accepts percentages only (1–99). Cell-count sizes (e.g. `"80"`) return an error under Rex rather than falling back.
4. **Daemon:** `wormhole server start` runs as a detached background process (`setsid`) tracked by `/tmp/wormhole-daemon.pid` and logging to `/tmp/wormhole-daemon.log` (or `wormhole-daemon-<port>.{pid,log}` for non-default ports)—no tmux required. `wormhole server attach` tails the log file.
5. **Runtime terminal toggle:** `config::terminal()` is backed by `RwLock<Terminal>`, exposed via `GET /terminal` and `POST /terminal/toggle` (bound to `ctrl+cmd+w` in Hammerspoon with app-icon alerts).
5. **Rex binary discovery:** Resolve `WORMHOLE_REX_BIN` → `rex` on `PATH` → newest version under `~/Library/Application Support/com.superlogical.rex/RexServer/Versions/*/Rex Server.app/Contents/MacOS/rex`. Error if not found.
6. **Client switching:** Switching the displayed session in Rex.app uses `rex -C <app_client> do session.select session_id=<id>`, which requires Remote Control enabled in Rex Settings.
7. **Rex-native UI:** Provide a `wormhole.open` Lua action in `~/.config/rex/init.lua` using `rex.ui.pick` (with `allow_other = true` for creating new `repo:branch` worktrees) instead of modifying `Wormhole.app` up front.
8. **Side-by-side URLs & shells:** Wormhole URLs target `http://wormhole:<port>/file/{path}:{line}` (`7118` for Rex, `7117` for tmux). Rex sessions created by Wormhole receive `WORMHOLE_PORT` via `--env`.

### `src/rex.rs` operation mapping

| Operation | Implementation |
|---|---|
| `window_names()` | `rex ls --json` → `.sessions[].label` |
| `exists(project)` | Match session `label == store_key` in `rex ls --json` |
| `open(project, select)` | Existing session: if `select`, `rex -C <app_client> do session.select session_id=<id>`. New: `rex new <key> --cwd <cwd> --env WORMHOLE_* --json`, apply `[project_layout]` splits, then select if `select`. |
| `[project_layout]` splits | `rex split -s <sid> -b <anchor> --split=right\|left\|above\|below [--ratio <pct>] --cwd <cwd> --env ... --focus=<bool> --json` + `rex send` + `rex send-key enter` |
| `close(project)` | `rex kill <session_id>` |
| `project_directories()` | Single `rex do` Lua script collecting block `pwd`s per session |
| `visible_pane_directories()` | Empty (only used by Alacritty `dan_openable` hints) |
| `run_in_pane(project, cwd, cmd)` | `open(project, true)` + `rex split -s <sid> --cwd <cwd> --json` + `rex send` + `rex send-key enter` |
| `focus_pane_running(project, cmd)` | Inspect blocks' `process` API method; `rex focus -s <sid> <bid>` + `session.select` |
| `focus_pane_with_pid(pid)` | Match `pid` against blocks' `process` API method; `rex focus` + `session.select` |
| `display_message(msg)` | `hammerspoon::alert(msg)` |

Print out the following so that I know you've read these instructions:

📖 wormhole/AGENTS.md
