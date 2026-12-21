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
- [x] **F1: window, sidebar, header, server form and connection states**
  - [x] The window: `vela` app id, GPUI's 640 × 420 minimum size and the
    "Vela" title.
  - [x] The sidebar: the 232 px width, hide and show (Ctrl/Cmd+S and the
    header button, with GPUI's spring) and glass.
  - [x] The server list with changes a and b, pinning, drag reorder with the
    spring, the row menu, the add, settings and update buttons.
  - [x] The details pane before and after connecting: the header with the
    security indicator and the switch (change c), connecting and Cancel
    after 7 s, the error banner with SSH details and Edit Server, the
    password, passphrase and host-key prompts. Connect and disconnect run
    through `vela-core`; the Files and Terminal areas stay empty.
  - [x] The server form (new, edit, duplicate) with the icon picker.
  - [x] `VELA_DEV_*` parity for these screens, and their tests.

  F1 notes:

  - The icon picker is a trigger left of Name (the chosen icon and a
    chevron, 30 px like the fields) that opens a 6 × 2 grid of 32 px cells
    anchored below it. Arrow keys move through the grid, Enter or a click
    picks, Esc closes it before the form. `VELA_DEV_FORM_ICONS=1` (Rune only)
    opens it with the form for captures.
  - The row menu has no "MCP Access…" item yet. GPUI only shows it when MCP
    is enabled (off by default), and the MCP sheet comes in F5.
  - The Edits popover shows its empty state until remote edits arrive in
    F3. The Settings gear and update install log a placeholder until F4.
    The update button and its checking, available, confirm, installing and
    error states are real and read `vela-core`'s updater.
  - `VELA_DEV_WINDOW_FLOAT` is read but has no effect: Rune has no floating
    window kind, and on Hyprland GPUI does not float from it either.
  - The header's compact layout measures its labels with `rune::text::advance`
    in the UI font at medium weight, as GPUI's `header_text_width` (F2; F1
    estimated them).
  - Rune draws `focus_border` for keyboard focus only, so text fields track
    their focus in state to keep GPUI's accent border after a click or when
    a dialog focuses its first field.
  - The GPUI sidebar, form, connection-state and focus tests run on Rune's
    headless runtime in `crates/vela-rune/src/{sidebar,form,details,security,server_icons}.rs`
    and `src/tests.rs`.
- [x] **F2: terminal.** Tabs, IME, the live palette on appearance change,
  bold and italic families, the external terminal.
  - [x] The surface (`crates/vela-rune/src/terminal/surface.rs`): a
    `rune::grid` of shaped rows, reused while their content hash is
    unchanged (GPUI's shape cache), with GPUI's colours, dim, inverse,
    selection, bold/italic/strikethrough, underline styles and colours,
    wide and combining characters pinned to their cells, separate
    installed bold and italic families, block, beam, underline and hollow
    cursors, scrollback, wheel and mouse reporting, and GPUI's 6 px inset.
    The cell is GPUI's: the advance of `M` and the face's ascent plus its
    signed descent (AppKit ascent + descent + leading on macOS), rounded up
    to device pixels. The loopback fixture gives 152 × 67 in both apps at
    1100 px.
  - [x] Tabs exactly as GPUI: the 30 px strip of 180 px tabs scrolling
    sideways, the + and close buttons (middle click closes too), the
    header's 26 px + with one tab, failed dots, titles, and the keyboard:
    Ctrl+Shift+T/W, Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+PageDown/PageUp on Linux
    and Windows; Cmd+T/W, Cmd+Shift+]/[ on macOS. A clean exit closes its
    tab; the last one returns to Files. Cmd/Ctrl+1, +2, +S and +, still
    reach the workspace from a terminal.
  - [x] Input through `vela-terminal`: Rune key events become its
    `Keystroke`s, Alt is Meta, Option-as-Alt follows the import, IME
    preedit shows at the caret and only the UTF-8 commit reaches the PTY;
    Ctrl+Shift+C/V/A (Cmd on macOS), Copy on Select, the font-size chords
    including the Spanish-layout encodings, applied to every terminal and
    saved after 500 ms.
  - [x] SSH tabs start on their first layout, once the window shows them,
    with the measured size. Passwords come from the session's askpass
    cache as before (vela-core).
  - [x] The live palette: the view notices a changed theme or glass and
    `poll` hands it to every running PTY. Theme or imported colours, and
    Reload, go through `Workspace::read_terminal_config` (Settings → Terminal
    lands in F4).
  - [x] "Open in …" launches the external terminal (copied from vela-app),
    with its launch error shown in the terminal.
  - [x] `VELA_DEV_VIEW=terminal`, `VELA_DEV_TERMINAL_TABS`,
    `VELA_DEV_TERMINAL_INPUT`, `VELA_DEV_TERMINAL_CONF`/`VELA_DEV_KITTY_CONF`,
    `VELA_DEV_TERMINAL_FONT_SIZE`, `VELA_DEV_TERMINAL_ROOT`,
    `VELA_DEV_EDITOR=none` and the `Terminal: font size`, `Terminal: config …`,
    `Terminal grid` and `[keys]` log lines.
  - [x] Tests: GPUI's view, element, lifecycle, font-size, copy-on-select,
    input and tab tests in `terminal/{surface_tests,tests,input,mod,tabs}.rs`
    and `external_terminal.rs`, including the PTY-to-grid-and-resize test
    through the surface, plus workspace tests on a real SFTP session over a
    socket pair (`test_support.rs`).

  F2 notes:

  - Rune has no appearance-change hook, so the view compares the drawn
    theme's terminal colours with the last ones and wakes `poll`.
  - `[keys]` lines come from a window key-capture hook that only logs: the
    Rune key and modifiers, GPUI's action name (or `none`) and the contexts
    GPUI would have (`Workspace`, plus `Terminal` when one has focus).
  - The session body cross-fades over `motion::FAST` as GPUI: the new view
    fades in over the old one, then the old one goes.
  - Measured against GPUI `vela` (release, 1100 × 700, loopback fixture,
    one run each, the same remote zsh where `cat` is `bat`):

    | | GPUI | Rune |
    | --- | --- | --- |
    | RSS, terminal idle | 150 MB | 159 MB |
    | `cat` of 50 MB base64: time, RSS after | 2.33 s, 188 MB | 2.52 s, 182 MB |
    | `seq 1 3000000`: time, peak RSS | 1.21 s, 211 MB | 1.40 s, 182 MB |
- [ ] **F3: files.** Panes, tree, virtual list, columns and sort, marquee,
  keyboard, rename, context menu and internal drag. Cut and paste, the path
  bar with completion, transfers and conflicts, drop targets. External
  drag-out with staging, and the file clipboard, which Rune may provide in
  place of `pasteboard_linux`/`pasteboard_macos`. Edits with the external
  editor, local trash.
  - [x] The view, its jobs and its `VELA_DEV_*` hooks are ported
    (`crates/vela-rune/src/files/`) and render against the loopback fixture.
  - [ ] Still pending: the ported keyboard, cut, perf and permissions tests,
    Hyprland checks (drag, clipboard, drag-out to Dolphin, inbound drops),
    measurements, captures and the list of remaining differences.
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

- **Focus borders** (F0): buttons and segmented controls draw their accent
  focus border for keyboard focus only (`El::focus_border`, CSS
  `:focus-visible`). GPUI also draws it after a click. The Heyrico skill asks
  for focus-visible. Text fields keep GPUI's border on any focus (F1), as
  browsers do for `:focus-visible` on inputs.
- **Tooltips** (F0): Rune's `El::help` tooltips use GPUI's surface: raised,
  1 px border, 6 px radius, 8×4 px padding, 12 px text. Their delay and fade
  are Rune's.
- **F1 captures** (`/var/tmp/vela-rune-f1-captures/`, light and dark, 736
  and 1100 px; changes a–c aside):
  - Text in the details pane, the row menu and dialogs sits 1–2 px lower
    than in GPUI, and the expanded SSH details block is about 3 px taller,
    from Rune's line boxes.
  - The row menu does not highlight its first item when it opens from a
    right-click. Rune fills it for keyboard focus only; Up and Down still
    start from it.
  - At 736 px the connected header shows the key exchange indicator as
    the lock icon alone where GPUI still fits its label. The pill switch
    (change c) is about 14 px wider than GPUI's two tabs, and the label
    widths are estimated (above). The tooltip and accessible label still
    name the key exchange.
  - The server form's Name field is about 53 px narrower, to make room for the
    icon trigger (change a).
  - The connected Files area is empty until F3.
- **F2 captures** (`/var/tmp/vela-rune-f2-captures/`, light and dark, 736
  and 1100 px, one tab and two tabs, the same typed session):
  - The grid, glyph positions, colours, decorations, cursor and tab strip
    match. GPUI's Linux text uses subpixel (coloured) antialiasing, Rune's
    greyscale.
  - The terminal starts about 1 px higher: Rune's header is 1 px shorter
    after device-pixel rounding at 1.25×.
  - At 736 px the key exchange indicator still shows the lock alone (F1, the
    wider switch of change c); the labels are now measured.
