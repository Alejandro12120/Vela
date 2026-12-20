# Vela on Rune: go/no-go spike

A time-boxed prototype that answers one question: is it worth rebuilding Vela's desktop UI (today GPUI, `gpui-pre =0.3.11`, about 50k lines in `crates/vela-app`) on [Rune](https://github.com/anomalyco/rune), with the same UI and the same `alacritty_terminal`-based integrated terminal?

This is not a port. It is a small standalone app (Linux, Wayland, Hyprland) plus measurements against Vela `main`, built on 2026-12-20/21 on the slimbook (Arch, Hyprland 0.57.2, eDP-1 1920×1080 at 1.25 scale).

**Recommendation: GO-LATER.** See [Verdict](#verdict).

## Build and run

The spike is its own Cargo workspace with its own `Cargo.lock`. The main workspace, its lockfile and CI do not see it.

- Rune is pinned to rev `9b6e86b718f157ed6804d9178cb83da6e552cedc`, from its `dev` branch on 2026-12-21: "perf(svg): share InheritedStyle via Rc CoW…".
- Rune's own toolchain is Rust 1.99.1, newer than Vela's 1.98.1, so `rust-toolchain.toml` here pins 1.99.1. This host has no rustup and used the system Rust 1.100.0, which builds it.

```sh
cd spikes/vela-rune
export CARGO_TARGET_DIR=/var/tmp/vela-target-rune-spike/spike
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
VELA_CONFIG_DIR="$(mktemp -d)" VELA_DEV_LOG=1 VELA_TRACE_STARTUP=1 "$CARGO_TARGET_DIR/release/vela-rune"
```

Debug builds also include Rune's tooling CLI, which renders the headless scenes:

```sh
"$CARGO_TARGET_DIR/debug/vela-rune" --snap files.png --scene files-dark --size 1100x700
```

The scenes are `files-light`, `files-dark`, `terminal-light` and `terminal-dark`. A terminal scene runs a fixed sample in a real PTY and waits for its output.

**Environment variables.** The spike reads the same `VELA_*` dev variables as Vela where they apply:

- `VELA_CONFIG_DIR`, `VELA_DEV_LOG`, `VELA_TRACE_STARTUP`
- `VELA_DEV_THEME`, `VELA_DEV_VIEW=terminal`, `VELA_DEV_LOCAL_ROOT`
- `VELA_DEV_TERMINAL_INPUT`, `VELA_DEV_TERMINAL_CONF`, `VELA_DEV_KITTY_CONF`, `VELA_DEV_TERMINAL_FONT_SIZE`
- `VELA_DEV_GLASS`, `VELA_DEV_REDUCE_MOTION`, `VELA_DEV_REDUCE_TRANSPARENCY`
- `VELA_DEV_AUTOCONNECT=<saved server name>`, which opens the remote pane
- `VELA_DEV_STAGING_ROOT`

It adds one of its own. `VELA_RUNE_SHELL="<program> <args…>"` replaces `$SHELL` for the terminal; the measurements used it to run the same `ssh` to the loopback fixture that Vela's SSH-only terminal uses.

## What was built

| Item | Status |
|---|---|
| 1. Vela-like window: sidebar and content | Done. Real theme colours, light and dark, from `vela_core::appearance`: builtins plus user themes and `light_theme`/`dark_theme` from `settings.toml`. The sidebar uses `system_material(SystemMaterial::Sidebar)`, so the window is transparent with a Blur backdrop when glass is on, and Hyprland blur shows through. Reduced transparency (system or `VELA_DEV_REDUCE_TRANSPARENCY`) makes it opaque. Reduced motion follows `cx.is_reduced_motion()` or `VELA_DEV_REDUCE_MOTION`. Heyrico sizes: 232 px sidebar, 13/12 px type, weights 400/500, radii 6/8. |
| 2. Files view | Done. Local pane over `vela_core::local::list_dir` and vela-app's `file_metadata` formatting, drawn with `El::virtual_rows`. It has name, size and modified columns (65/122 px), folders first and natural sort. Selection: click, Shift+click, Ctrl+click and Ctrl+A. Keys: Up, Down, Home, End, PageUp and PageDown (Shift extends). It scrolls with the wheel or trackpad. The 10,000-file directory was created under `/var/tmp` and removed at the end. |
| 3. Ctrl+C offers the files | Done. Verified on Wayland: `wl-paste --list-types` shows `text/uri-list`, `x-special/gnome-copied-files`, `application/x-kde-cutselection`, `text/plain;charset=utf-8` and `text/plain`. `wl-paste -t text/uri-list` returns CRLF-separated `file:///…` URIs (10,000 lines for Ctrl+A). |
| 4. Drag-out, copy only | Done. Verified against real Dolphin with a `zwlr_virtual_pointer_v1` client (see [How drag-out was verified](#how-drag-out-was-verified)). The source offers `text/uri-list`, `application/vnd.portal.filetransfer` and `text/plain`, with `set_actions(1)`, which is COPY only. Dolphin's drop menu therefore has no "Move Here". "Copy Here" copied two selected files byte-identically, and the originals stayed. |
| 5. Terminal | Done. A Rune element renders the `alacritty_terminal` grid through `rune::grid`, as `TermPane` in `src/terminal/surface.rs`. Details below. |
| 6. Headless tests | Done. 43 spike tests plus 1 shim test. Four drive Rune's headless runtime: scrolling 10k rows (only a window of rows is ever built); click, Shift and keyboard selection; two panes at 1.25 scale; and keys reaching the PTY encoder (Ctrl+C → `\x03`, Up → `\x1b[A`, `é` → UTF-8, Ctrl+Shift+`*` grows the font). The rest are vela-app's own engine, PTY, keys, mouse, Kitty and imported-configuration tests, compiled unchanged, plus new adapter and files tests. |
| 7. Remote pane (should) | Done. Two-pane layout. The remote pane goes through vela-core's desktop `Client`/`Session` (system OpenSSH, SFTP) to `scripts/dev-sshd.sh` and lists `initial_remote_path` in about 145 ms. Remote drag-out follows Vela's Linux rule: the first drag stages the files through `Session::download`, then "Ready to drag" shows, and the next drag offers the staged copy, copy only. Verified with Dolphin: `remote-file 3.txt` arrived byte-identical. Folders are not staged, and the spike has no prompt UI, so every OpenSSH prompt is refused (the fixture's host key was pre-seeded into the dev `known_hosts`). |

**Terminal details (item 5)**

- Cells, 16, 256 and true colours, bold, italic, dim, inverse, underline (single, double, curly, dotted, dashed), strikethrough and wide cells are drawn.
- Cursor shapes: block (colours swapped), beam 1.5 px, underline 2 px, and hollow when unfocused.
- Selection: simple, semantic (double click) and lines (triple click). Shift bypasses mouse mode.
- Wheel: mouse reports, alternate-screen arrows or scrollback, in the same order as Vela.
- Mouse reports for SGR, UTF-8 and legacy modes.
- The local shell runs through vela-app's `pty.rs` and resizes with the window.
- Ctrl and Alt combinations go through vela-app's `keys.rs`. Ctrl+Shift+C, V and A copy, paste and select all.
- Copy-on-select comes from settings or the imported configuration.
- The font comes from the imported terminal configuration (here Kitty: "CaskaydiaCove Nerd Font Mono", resolved and installed). `VELA_DEV_TERMINAL_CONF` and `VELA_DEV_KITTY_CONF` override the file.
- Font size: Ctrl+Shift+`+`, `-` and 0, including the Spanish-layout encodings `ctrl-*`, `ctrl-_` and `ctrl-=`, plus `ctrl-+`. Unshifted Ctrl+`-` and Ctrl+0 stay unbound. Steps are 1 pt within 6–48, and reset returns to the imported size.
- Verified live: Ctrl+A/C via `hyprctl send_shortcut`, `wl-paste`, a zsh prompt, and `cat`/`seq` output.

### Skipped or partial

- **IME / preedit:** not wired up, so composed input (dead keys through an IME, CJK) is untested.
- **Terminal palette after a live appearance change:** the palette is set at load time, or by the scenes. `TermPane` would need a state hook on appearance change (see the limitations).
- **Bold and italic faces:** these use `weight`/`italic` on the same family rather than Vela's per-variant font families.
- **Settings, tabs, transfer queue and every other Vela view:** out of scope.
- **Platforms and inputs:** X11, macOS, Windows, accessibility and a physical pointer were not verified. Only the Wayland virtual pointer and `send_shortcut` were used.

## Measurements

Every run used release builds on the same machine and at the same 1100×700 logical window size (floating, Hyprland workspace 3, visible).

- **Builds:** Vela `main` code from this branch (the only change under `crates/` is the behaviour-neutral engine split below), built with `cargo build --release --features dev`.
- **Config:** each run had its own temporary `VELA_CONFIG_DIR` with one saved server pointing at the loopback fixture.
- **Runs:** three per cell; values are medians, with ranges in brackets.
- **Harness:** `measure.py` (copied next to the captures) launches each app, reads `/proc/<pid>/stat` and `/proc/<pid>/statm`, and drives the wheel with the virtual pointer.

**Files state:** local pane on the 10k directory, remote pane on the fixture.

**Terminal state:** one shell. Vela's terminal is SSH-only, so both apps ran the same `ssh` to the loopback fixture. The spike's local `$SHELL` result is listed separately.

| Metric | Vela `main` (GPUI) | Rune spike |
|---|---|---|
| First-frame startup, files (ms) | 107.2 [107.2–108.0] | 152.4 [149.8–155.5] |
| First-frame startup, terminal (ms) | 105.9 [67.0–108.4] | 177.8 [164.7–178.6] |
| Idle RSS after 10 s, files (MiB) | 137.0 [136.8–137.4] | 67.4 [66.5–67.7] |
| Idle RSS after 10 s, terminal (MiB) | 143.6 [143.6–143.7] | 109.1 [108.9–109.2] |
| Idle CPU over 10 s, files / terminal | 0.0 % / 0.0 % | 0.0 % / 0.0 % |
| CPU while scrolling the 10k list (400 notches in 10 s) | 15.9 % [15.3–16.2] | 14.4 % [14.3–14.4] |
| RSS while scrolling (MiB) | 137.3 [137.2–137.6] | 72.3 [71.6–72.7] |
| `cat` of a 50 MB text file over ssh (s) | 3.04 [2.44–3.80] | 3.13 [2.53–3.85] |
| `seq 1 3000000` over ssh (s) | 0.85 [0.68–0.87] | 0.80 [0.79–0.84] |
| Peak RSS during throughput (MiB) | 184.8 [184.4–190.4] | 132.3 [132.1–132.6] |
| App CPU during throughput (one core = 100 %) | 73.8 % [53.3–81.8] | 76.8 % [67.5–86.6] |
| Binary size (stripped, thin LTO) | 35.1 MB (35,077,808 B) | 45.3 MB (45,332,560 B) |
| Release build from an empty release dir | 4 min 47 s | 5 min 43 s |

The spike's local `$SHELL` (zsh) gave `cat` 50 MB in 2.85–3.36 s and `seq` in 0.59–0.63 s.

**Notes on the numbers**

- **Startup.** Vela times from `main` to GPUI's `on_next_frame` after the first render. The spike times from `run()`, called first thing in `main`, to Rune's first `on_frame_presented`, which can land up to one vsync later. Both only fire on a visible workspace, because the compositor withholds frame callbacks for hidden windows.
- **Scrolling distance.** The same 400 notches moved Vela's list to about row 870 and the spike's to about row 1,910. Rune scrolls roughly twice as far per notch, so the spike did more work in the same CPU budget.
- **Throughput.** It is dominated by ssh, zsh and back-pressure, and the ranges overlap: parity. Each `cat`/`seq` timing is taken by the shell itself with `date +%s.%N`, because this host has no `/usr/bin/time`.
- **RSS.** Resident memory of the app process only (ssh children excluded) from `/proc/<pid>/statm`, the same source as Vela's Statistics page.

## Visual comparison

Native `grim` captures from the exact-width floating Hyprland window (1100×700 logical, 1375×875 px). Both apps used the same imported Kitty font and size, the same sample, and light and dark themes.

| Capture | Path |
|---|---|
| Terminal, light | `/var/tmp/vela-rune-spike-captures/compare-terminal-light-{vela,spike}.png` |
| Terminal, dark | `/var/tmp/vela-rune-spike-captures/compare-terminal-dark-{vela,spike}.png` |
| Files, light | `/var/tmp/vela-rune-spike-captures/compare-files-light-{vela,spike}.png` |
| Files, dark | `/var/tmp/vela-rune-spike-captures/compare-files-dark-{vela,spike}.png` |
| Drag to Dolphin | `/var/tmp/vela-rune-spike-captures/drag-local-dolphin.png`, `drag-remote-dolphin.png` |
| Remote staging | `/var/tmp/vela-rune-spike-captures/remote-staged.png` |
| Headless Rune scenes | `/var/tmp/vela-rune-spike-captures/headless-{files,terminal}-{light,dark}.png` |
| Measurement end states | `/var/tmp/vela-rune-spike-captures/measure-*.png` |
| Raw results | `/var/tmp/vela-rune-spike-captures/measurements.jsonl` |

**Terminal.** The glyphs, column width (152 columns in both), palette, attributes and cursor are indistinguishable. Rows are one device pixel taller in the spike: it takes the line height from Rune's `FontMetrics` mode, while Vela uses fontconfig's native line height, which is ascent plus descent. That is a small, fixable measurement difference.

**Files.**
- The same: 25 px rows, column widths, order, size and date strings, and glass blur.
- Different on purpose: the spike has no toolbar, editable path bar, sort indicator, tree disclosure or status bar, because those were out of scope.
- Different: the UI sans differs (Rune's default family against Vela's), and so do some icons.

## Rune limitations and bugs found

1. **`drag_out` was not called for some gestures in the second (remote) pane.** It happened on two of the rightward or leftward gestures that started on a remote row. A downward gesture from another remote row worked every time, and local-pane drags always worked. I could not isolate it within the time box; the pointer-claim path is [`rune-runtime/src/runtime/input/pointer/claim.rs`](https://github.com/anomalyco/rune/blob/9b6e86b718f157ed6804d9178cb83da6e552cedc/crates/rune-runtime/src/runtime/input/pointer/claim.rs) and the threshold check is in `cursor.rs:241-248`. This needs a minimal repro before any port.
2. **`El::drag_out` receives only `&S`** ([`press_drag.rs:252`](https://github.com/anomalyco/rune/blob/9b6e86b718f157ed6804d9178cb83da6e552cedc/crates/rune-el/src/el/handlers/press_drag.rs#L252)). Lazy staging, where the first drag starts a download, has to go through interior mutability (`RefCell` plus a channel `Sender` in `remote.rs`). It works, but staging is a side effect of a read.
3. **`DragOutcome` reports `Copied` whenever the compositor sends `dnd_finished`.** That included a drop onto a Dolphin file icon, which copied nothing.
4. **No `autofocus` on `El`.** The spike focuses the list or terminal from the first `poll` (`lib.rs`).
5. **The wheel step is about twice GPUI's per notch** for the same `virtual_rows` list. Vela's feel would need a per-list multiplier.
6. **`Tx` has no `system_dark()`, and `view` receives `&S`.** Updating state-owned resources on an appearance change (the terminal palette) needs a mutation hook I did not find in the time box; the view can only read `cx.system_dark()`.
7. **There is no `border_bottom`/`border_right`**: use `border_sides([t, r, b, l], color)`. Rune's `uri_list` helper (`rune_transfer::clipboard`) is not re-exported, so the spike resolves `text/uri-list` from `ClipboardOffer::files` instead.
8. **A headless snapshot is a single frame.** Asynchronous content (a PTY) has to be produced synchronously in the scene first (`TermPane::demo`).
9. **The toolchain is newer than Vela's.** Rune needs Rust 1.99.1 against Vela's 1.98.1 MSRV, and it is pinned to a moving `dev` branch rev with no tagged release. The API surface is very large; this spike touched roughly 40 calls.
10. **Debug builds print a first-frame perf warning** (`RUNE_PERF_WARN=0` silences it). Release builds need the `tooling` feature for `--snap`.

Spike-side pitfalls rather than Rune bugs:

- `cargo fmt` follows `#[path]` modules, so formatting the spike also formats the vela-app files it includes. They were already formatted, so nothing changed.
- A glob `use TerminalConfigSource::*` shadows `None`.

## Reuse

These are compiled unchanged through `#[path]`:

| vela-app file | Lines |
|---|---|
| `terminal/engine.rs` | 543 |
| `terminal/pty.rs` | 128 |
| `terminal/keys.rs` | 478 |
| `terminal/mouse.rs` | 239 |
| `terminal/colors.rs` | 251 |
| `terminal/imported.rs` | 1,020 |
| `terminal/kitty.rs` | 298 |
| `file_metadata.rs` | 366 |

They total 3,323 lines including their tests, and all of those tests pass inside the spike. `keys.rs` and `mouse.rs` are adapted through a thin translation layer rather than rewritten: `gpui-shim` provides `Keystroke`, `Modifiers`, `MouseButton`, `OperatingSystem`, `SharedString` and `Global` (182 lines), and `terminal/input.rs` maps Rune's `KeyEvent` and `PointerButton` onto them (293 lines including tests).

| Category | Spike lines | Source |
|---|---|---|
| Unchanged (`#[path]`) | 3,323 (vela-app) | listed above |
| Adapted (copied helpers, marked `// copied from …`) | about 90 | `natural_cmp` from `tree.rs`; `family_key_eq` and `monospace` from `theme.rs`; `dim` from `terminal/element.rs`; `config_directory`, `logging`, `terminal_conf` and `terminal_font_size` from `dev.rs`, all unchanged |
| Rewritten for Rune | about 3,300 | `terminal/surface.rs` (926, replacing GPUI's `element.rs`, `view.rs`, `font_size.rs` and `copy_on_select.rs`, 2,604 lines), `files.rs` (596), `remote.rs` (331), `lib.rs` (573), `theme.rs` (181), `dev.rs` (80), `tests.rs` (190), shim and adapter |

No file was copied from `crates/vela-app/src/terminal/`, so there is no copied-file diff to list.

### Change under `crates/`

`crates/vela-app/src/terminal/mod.rs` is split. Its engine (the `Term` wrapper, `GridSize`, `Redraw`, `Listener`, `MouseSnapshot`, `Terminal` and their tests) moves verbatim into the new `crates/vela-app/src/terminal/engine.rs`. `mod.rs` keeps the module list and `use engine::{Grid, GridSize, Listener, Redraw, Terminal};`. The moved items are widened from private to `pub(super)` so the sibling modules still reach them; there is no behaviour change. The main workspace passes all four required checks:

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- the same clippy with `--features dev` on `vela-app`
- `cargo test --workspace`: 743 passed, 7 ignored. This needs `SSH_AUTH_SOCK` unset on this machine, because otherwise the updater tests' `ssh-keygen -Y sign` waits on the Bitwarden agent, as recorded in CONTINUITY.

### What a real `vela-terminal` crate needs

1. **Move the reusable modules:** `engine.rs`, `pty.rs`, `keys.rs`, `mouse.rs`, `colors.rs`, `imported.rs` and `kitty.rs` go into `crates/vela-terminal`. The engine split done here is the first step.
2. **Replace the GPUI input types with crate-owned ones.**
   - `keys.rs` uses `gpui::{Keystroke, Modifiers, OperatingSystem}`.
   - `mouse.rs` uses `gpui::{Modifiers, MouseButton}`.
   - The shim's types (about 120 lines) are a ready template; each UI then supplies a small adapter like `input.rs`.
3. **Keep GPUI glue in vela-app.** `imported.rs` implements `gpui::Global` for its configuration: move that impl to a vela-app newtype. `SharedString` uses become `Arc<str>`.
4. **Expose a redraw signal that isn't tied to either UI.** `Redraw::wait` is already an executor-agnostic future; the spike bridges it to Rune with a thread, and GPUI awaits it directly.
5. **Make visibility explicit.** Turn the `pub(super)` items into a deliberate `pub` API: `Terminal::spawn_with_env`, `send`, `paste`, `resize`, `set_palette`, `grid`, `mode`, `ended`, plus `GridSize`.
6. **Run its tests standalone.** The PTY tests need no display.

## How drag-out was verified

- **The pointer.** Hyprland 0.57.2 has no tool for injecting real pointer drags, and no `wtype`, `ydotool` or `dotool` is installed. So a 60-line C client of `zwlr_virtual_pointer_v1` was built in the session scratchpad from a hand-written protocol XML: `wayland-scanner` plus `libwayland-client`, no packages installed. It sends absolute motion in layout coordinates, button presses and wheel notches.
- **The protocol.** The spike ran with `WAYLAND_DEBUG=1`, which logged `create_data_source`, the `offer(...)` MIME types, `set_actions(1)`, `start_drag`, and Dolphin's `target`, `send`, `dnd_drop_performed` and `dnd_finished`.
- **The target.** Dolphin was opened on an empty folder, `/var/tmp/vela-rune-drop`. Its drop menu offered "Copy Here", "Link Here" and "Move Into New Folder", with no "Move Here". After "Copy Here", the files were compared with `cmp`.
- **Keys.** They were sent with `hl.dsp.send_shortcut({ mods, key, window = "class:^vela-rune$" })`.

## Verdict

**GO-LATER.**

What Rune proved:
- Every primitive Vela needs was there and worked on Wayland the first time it was used correctly: virtual rows over 10k entries, multi-format clipboard offers, copy-only file drag-out with the portal file-transfer type, system-material blur with reduced-transparency and reduced-motion hooks, and native app ids.
- The headless runtime and scene snapshots are a real testing upgrade: real layout and input on a virtual clock, plus PNG scenes from the same binary.
- The terminal is the decisive part, and it carried over with no engine changes. 3.3k lines compile untouched, the rendering is visually the same apart from a one-pixel line-height difference, throughput is at parity, and one adapter of about 300 lines covers keys and mouse.
- Memory is roughly halved: 67 against 137 MiB idle with 10k rows, 109 against 144 MiB for a terminal, and 132 against 185 MiB at peak during throughput.

Why not GO now:
- **A port means rewriting essentially all of vela-app's roughly 50k lines of view code**, for no user-visible feature Vela lacks today. The gains are memory and testability, not features.
- **Rune is a moving `dev` branch** with no release, a very large API, a toolchain above Vela's MSRV, and at least one unexplained input bug in exactly the area Vela depends on most (drag-out).
- **Startup is 45–70 ms slower** (about 150–180 ms against about 107 ms), and the binary is 29 % larger.
- **macOS (AppKit, Finder pasteboard and drag) and Windows** were not exercised, and Vela ships both.

Revisit when:
- Rune tags a release or offers a stability commitment.
- The `drag_out` second-pane issue is reproduced and fixed upstream.
- A one-week macOS and Windows check of the same prototype passes: Finder drag-out, pasteboard, glass and IME.

Meanwhile, extract `vela-terminal`. It is cheap (2–3 days), makes Vela's terminal independent of GPUI either way, and turns a later Rune port into a pure UI job.

**Effort estimate for a full port** (one engineer, at current Vela quality and behaviour, with both UIs never shipped side by side):

| Work | Estimate |
|---|---|
| `vela-terminal` extraction | 2–3 days |
| Terminal view parity: tabs, IME, palette on appearance change, line height | 1–1.5 weeks |
| File panes: tree, marquee, sort, resizable columns, path bar with suggestions, rename, menus, permissions, cut/paste, internal and external drag with spring-loading, staging, transfers strip | 4–5 weeks |
| Sidebar, server forms and prompts, connection states, drag reorder | 1.5–2 weeks |
| Settings modal: 8 sections, theme editor, colour picker, statistics graphs, updater | 2–3 weeks |
| MCP approvals, activity and edits UI | 1–1.5 weeks |
| macOS and Windows parity and verification, captures and docs | 2–3 weeks |
| **Total** | **about 12–17 weeks**, plus Rune upgrade churn while its API moves |
