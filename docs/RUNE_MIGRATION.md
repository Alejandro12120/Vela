# Migrating the desktop UI from GPUI to Rune

Vela's desktop UI moves from GPUI (`gpui-pre =0.3.11`, `crates/vela-app`) to
[Rune](https://github.com/anomalyco/rune) (`crates/vela-rune`) in one pull
request on `feat/rune-ui`, built phase by phase. The go/no-go spike on
`spike/rune-ui` (`spikes/vela-rune/README.md` there) measured the approach.
Its code is reused here, but the `spikes/` directory is not part of this branch.

## Ground rules

- **Visual target: 1:1 with the GPUI app.** Keep the same layout, the same
  placement of every button, sizes, spacing, typography (GPUI's UI font, not
  the spike's), colours, icons, states and behaviour. Only these
  user-requested changes are allowed:
  - **a. Server icons.** Each sidebar server row shows an icon the user can
    choose. Line 1 holds the icon and the display name. Line 2 holds the
    connection status dot (today's `status_dot`, same colours and connecting
    pulse), placed directly under the icon, then `user@host`. The icon is
    chosen in the server form (new, edit, duplicate) from a curated set of
    Lucide icons. The SVGs live in `crates/vela-app/assets/icons` and keep
    their ISC license. The default icon is `server`. It is stored as an
    optional `icon` field in `servers.toml`, with a serde default so older
    files load and the GPUI app keeps round-tripping it.
  - **b. No "Vela" title** at the top of the sidebar.
  - **c. The Files/Terminal switch** uses icon + label pill segments (folder
    and square-terminal icons, the selected segment raised with a border)
    instead of GPUI's two buttons. The selected segment has to contrast
    clearly in light mode as well. It sits on the `hover` track, raised on
    `raised` with a 1 px `control_border`. That border measures 3.15–3.91:1
    against the track across all built-in themes: Vela light 3.25:1, Vela
    dark 3.15:1. The headless test `selected_session_pill_contrasts_with_its_track`
    enforces at least 3:1. Only this switch changes; every other segmented
    control keeps GPUI's look.
  - **d. File-list icons stay exactly as in GPUI** (F3): the same Lucide
    icons in one colour, as GPUI draws them, with no blue folders like the
    spike.

  Anything the spike added that GPUI does not have is out: no "This
  Computer" sidebar card, no "This Computer / Local shell · 142×64" header,
  no extra toolbar items.
- **`main` is feature-frozen** during the migration (user decision,
  2026-12-21). Only bug fixes land on `main`, and each one is re-applied on
  `feat/rune-ui`.
- **Both apps build** until the switch-over. The GPUI `vela` binary comes
  from `crates/vela-app` and the Rune `vela-rune` binary from
  `crates/vela-rune`. Both use the `vela` app id.
- **Captures for every ported screen.** Compare native Hyprland captures of
  both apps side by side, in the same `VELA_DEV_*` state, light and dark, at
  736 and 1100 px wide (`scripts/capture-pair.sh`). The Rune app honours the
  same `VELA_DEV_*` variables for every screen it has.
- **Tests move with their screens.** Each phase ports the GPUI tests of its
  modules to Rune's headless runtime with equivalent coverage, and keeps all
  workspace checks green.
- **Rune is pinned by an exact git `rev`.** Bump it only deliberately, and
  record each bump below.

## Rune pin

| Date | Rev | Why |
|---|---|---|
| 2026-12-21 | `9b6e86b718f157ed6804d9178cb83da6e552cedc` (`dev`, 2026-12-20) | The spike's rev. Nothing needed a newer one. |

Rune requires Rust 1.99.1. The workspace, `rust-toolchain.toml` and every CI
toolchain pin move to 1.99.1 in F0.

## One workspace, one lockfile

GPUI and Rune coexist in the main workspace and its single `Cargo.lock`.
Adding `vela-rune` only added 58 packages (Rune's own crates plus a few
small dependencies) and changed no existing lock entry. `cargo check`,
`clippy`, `test` and `build --release` run over both apps together. A
separate workspace like the spike's is not needed.

## Crates

- `crates/vela-terminal`: the GPUI-free terminal engine (alacritty grid,
  PTY, colours, Kitty/Ghostty/Alacritty/foot/WezTerm configuration import,
  and key and mouse escape encoding). It defines its own small input types
  (`input::{Keystroke, Modifiers, MouseButton}`) and `hooks::install` for
  what used to come from the app (monospace fallback, family comparison,
  dev log, terminal configuration override). `vela-app` converts GPUI
  events to these types in `terminal/input.rs`.
- `crates/vela-rune`: the Rune app.
  - `theme` covers tokens, appearance, glass, reduced transparency and the
    type scale. The UI font is GPUI's `.SystemUIFont`: IBM Plex Sans on
    Linux, the system font on macOS and Segoe UI on Windows. Text is 13 px
    on an 18 px line.
  - `icons` embeds the Lucide SVGs from `crates/vela-app/assets/icons`.
  - `components` has the same controls as GPUI.
  - `dev` holds the `VELA_DEV_*` hooks.

## Phase plan

- [x] **F0: foundations**
  - [x] Rust 1.99.1 everywhere.
  - [x] Extract `crates/vela-terminal`. GPUI behaviour is unchanged, and the
    tests moved with the code.
  - [x] `crates/vela-rune` in the main workspace, pinned to the Rune rev above.
  - [x] Theme, appearance, icons and typography.
  - [x] Shared components with headless tests: button and icon buttons, text
    input, dropdown, segmented (GPUI style) and the new Files/Terminal
    switch, switch, slider, modal, menu and context menu, tooltip, status
    dot (with pulse) and motion helpers.
  - [x] `VELA_DEV_*` plumbing.
  - [x] `scripts/capture-pair.sh`.
  - [x] `drag_out` repro (below).
- [ ] **F1: window, sidebar, header, server form and connection states**
  - [ ] The window: `vela` app id, minimum size, title bar.
  - [ ] The sidebar: width, hide and show, glass.
  - [ ] The server list with changes a and b, pinning, drag reorder with the
    spring, the row menu, the add, settings and update buttons.
  - [ ] The details pane before and after connecting: the header with the
    security indicator and the switch (change c), connecting and Cancel,
    the error banner with SSH details, the password and host-key prompts.
  - [ ] The server form (new, edit, duplicate) with the icon picker.
  - [ ] `VELA_DEV_*` parity for these screens, and their tests.
- [ ] **F2: terminal.** Tabs, IME, the live palette on appearance change,
  bold and italic families, the external terminal.
- [ ] **F3: files.** Panes, tree, virtual list, columns and sort, marquee,
  keyboard, rename, context menu and internal drag. Cut and paste, the path
  bar with completion, transfers and conflicts, drop targets. External
  drag-out with staging, and the file clipboard, which Rune may provide in
  place of `pasteboard_linux`/`pasteboard_macos`. Edits with the external
  editor, local trash.
- [ ] **F4: settings modal.** Nav and search; Appearance (theme picker,
  editor, colour pickers, glass); Interface, Agent, Editor and Terminal;
  Statistics; Updates.
- [ ] **F5: MCP UI.**
- [ ] **F6: switch-over.** `vela-rune` becomes `crates/vela-app` and the
  `vela` binary. Delete GPUI, then update packaging and docs and take the
  final measurements. Run a macOS runtime check on the MacBook and Windows
  CI before the pull request leaves draft.

## `drag_out` in the second pane (spike limitation 1)

The spike saw some sideways drags that started on a remote row never start
a drag-out. `crates/vela-rune/tests/drag_out_repro.rs` rebuilds the spike's
layout: two side-by-side panes, each a focusable vertical scroll viewport
over `virtual_rows`. The rows carry the spike's `on_press` (which focuses
the list), `drag_out`, `on_drag_start` and `on_drag_end`.

- Drags to the right, left, down, up and diagonally, from rows of both
  panes, always reach `drag_out` exactly once and start a host drag. None of
  them falls back to a press.
- Rune asks for the payload once per press. When `drag_out` returns `None`,
  that gesture starts no drag, even if the payload becomes available before
  the pointer stops.

Conclusion: **the spike code caused it, not Rune.** The spike's remote
`drag_item` returns `None` on the first drag of a selection, while it starts
staging, and for folder rows. The left pane never staged, so local drags
always worked. Those gestures look exactly like the reported misses. No
upstream issue is needed. F3 has to show the "Ready to drag" state (as GPUI
does) and re-check native drags on Hyprland with the virtual pointer.

## Visual differences that remain

Each phase lists here what still differs from GPUI and why.

- **Focus borders** (F0): buttons, segmented controls and fields draw their
  accent focus border for keyboard focus only (`El::focus_border`, CSS
  `:focus-visible`). GPUI also draws it after a click. The Heyrico skill asks
  for focus-visible.
- **Tooltips** (F0): Rune's `El::help` tooltips use GPUI's surface: raised,
  1 px border, 6 px radius, 8×4 px padding, 12 px text. Their delay and fade
  are Rune's.
