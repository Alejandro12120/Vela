# Migrating the desktop UI from GPUI to Rune

Vela's desktop UI moved from GPUI (`gpui-pre =0.3.11`) to
[Rune](https://github.com/anomalyco/rune) in one pull request on
`feat/rune-ui`, built phase by phase. All phases are done: `crates/vela-app` is
the Rune app and GPUI is gone from the tree. This document keeps the decisions,
the [Rune pin](#rune-pin) and how to bump it, what
[still differs](#visual-differences-that-remain) from the GPUI app, the
[final measurements](#final-measurements) and the
[manual checklist for macOS and Windows](#manual-checklist-for-macos-and-windows).

Until F6 the tree had both apps: GPUI in `crates/vela-app` (binary
`vela`) and Rune in `crates/vela-rune` (binary `vela-rune`). The phase notes
name the binaries as they were then. Paths are today's. The last commit with
the GPUI app is `15fb4c4`. The go/no-go spike is on `spike/rune-ui`.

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
    enforces at least 3:1. Change e later brings the other buttons and
    segmented controls to this look.
  - **d. File-list icons stay exactly as in GPUI** (F3): the same Lucide
    icons in one colour, as GPUI draws them, with no blue folders like the
    spike.

  - **e. Filled pill buttons** (R1, user request 2026-12-21): every other
    button follows the Files/Terminal switch. No button draws a coloured or
    accent border in any state. Bordered GPUI buttons (Secondary, the
    sidebar's settings and update squares, the header's Edits, Disconnect
    and "Open in …", dialog Cancel, the Files source picker and the form's
    icon trigger) are pills filled with the text colour at 6 % at rest, 10 %
    on hover and 16 % pressed, over a transparent 1 px border so sizes stay
    GPUI's. Selected or open buttons (Settings while open, Edits with its
    popover, the open icon picker, the chosen icon cell) are raised like the
    selected switch pill: the `raised` fill, a 1 px `control_border` edge
    and the same soft shadow. Primary keeps its accent fill and the
    destructive confirmations their danger fill or label. Borderless GPUI
    controls (toolbar and tab icons, pin buttons, disclosures, text actions)
    stay unfilled at rest with the same neutral hover and press tints. The
    segmented controls (the form's SSH Key | Password) take the switch's
    look: a borderless `hover` track and a raised selected segment.
    A server row no longer draws an accent outline while its menu is open or
    while it is dragged. The dragged card keeps its raised fill and shadow.
    Disabled buttons keep GPUI's dimming. Text fields, checkboxes, radio
    dots, switches, list and menu rows and terminal tabs are unchanged.
    Keyboard focus draws a 2 px accent ring 1 px outside the pill, after
    Tab only (`El::focus_ring`, CSS `:focus-visible` with an outline
    offset). It stays visible on neutral, raised, primary and danger fills,
    and the gap keeps it from reading as a border colour. The switch's
    pills use the same ring. The headless test
    `pill_buttons_contrast_in_every_state` checks every built-in theme on
    the panel, sidebar and background surfaces. Labels stay at least
    10.03:1 on the neutral fills. The raised pill's edge stays at least
    3.31:1 on the surface and 3.15:1 on the segmented track. The focus ring
    stays at least 4.95:1. In Vela light the edge measures 3.45:1 on the
    panel and 3.31:1 on the sidebar, and the ring 5.17:1. Vela dark gives
    3.65:1, 3.49:1 and 6.70:1. Primary labels keep 4.5:1. The themes' own
    primary hover, unchanged from GPUI, goes down to 4.30:1 (Amber light).
  - **f. Livelier server drag** (user request 2026-12-22). GPUI slides the
    cards with the nearly critically damped spring everything shares (520/44). Cards
    making room for a dragged one, the divider and the dropped card now use
    their own `motion::reorder_spring` (520/26): they pass their place by
    about 11 % (5 to 6 px for one row) and rest within 0.3 s. We also tried
    these in the app: 520/30 and 420/26 (3 px, hardly visible), 300/19 (the
    same bounce, slower to respond) and 420/20 (8 px, it wobbles). The dragged card stays
    exactly under the pointer. It keeps its slot until its centre is 4 px past
    the edge (`SLOT_HOLD`), so resting on a boundary doesn't flicker. Every
    move of the drag calls `tx.animated()`: Rune applies a drag's moves at
    once otherwise, and a single move that doesn't ask makes its whole frame
    instant, which is why no card moved smoothly before with a real pointer.
  - **g. Header labels stay in their buttons** (user request 2026-12-22). GPUI
    changes the header at once. Rune springs a button to its new width but
    lays its label out at the final width, so the label ran over the next
    button when switching to a server with a longer MCP label. The width still
    springs, and `button::header` cuts the content at the button's edge. The
    server's name and address and the group that brings in "Open in …" are cut
    the same way. The icon stays in place.
  - **h. Room for the pin button** (user request 2026-12-22). A server card's
    two lines always end before the pin button, which used to cover the end of
    a long address. Long names and addresses are cut 28 px sooner even while
    the button is hidden, so that nothing moves when it appears.
  - **i. A right click on a server only opens its menu** (user request
    2026-12-22). GPUI also selects the server, which replaces the page and
    takes the keyboard from the terminal.
    - While the menu is open its row has the hover fill and the 1 px
      `control_border` edge of an open button. The fill alone looks too much
      like the selected row, which has no edge. The menu always acts on its
      own server.
    - "Connect" selects the server, because its progress and prompts appear
      on its page. The other actions leave the selection alone, and so do
      saving an edited server and deleting one that is not selected. Saving a
      new or duplicated server still selects it.
    - Closing the menu gives the focus back to what had it before (Rune's
      modal does this). A file being renamed stays open while the menu is up,
      and an action that leaves it commits the name, like any other click.
    - `VELA_DEV_ROW_MENU` still selects the server.
  - **j. Workbench** (user decision 2026-12-23) redesigns the window and
    replaces these rules where they differ:
    - The connected header is one row at every width, and no longer has
      Edits, "Open in …" or Disconnect (e, g). Edits are in Activity. The
      other two are in the server's menu, which the header's ⋯ button and a
      right click open alike. See [Server header](SERVERS.md#server-header).
    - The name, the sidebar button and ⋯ are unfilled at rest, as toolbar
      icons are (e). The open ⋯ is raised.
    - The switch has Both between Files and Terminal (c).
    - "New Terminal" in a server's menu selects the server, as "Connect"
      does, because the terminal shows on its page (i).
    - "MCP Access…" is in the menu while MCP is off too.
    - Compact server rows have one line (a), and no pin button (h).

  Anything the spike added that GPUI does not have is out: no "This
  Computer" sidebar card, no "This Computer / Local shell · 142×64" header,
  no extra toolbar items.
- **`main` is feature-frozen** until the pull request merges (user decision,
  2026-12-21). Only bug fixes land on `main`, and each one is re-applied on
  `feat/rune-ui`.
- **Captures for every ported screen** compared both apps side by side on
  Hyprland, in the same `VELA_DEV_*` state, light and dark, at 736 and 1100 px
  wide.
- **Tests moved with their screens** to Rune's headless runtime. The GPUI tests
  that were dropped are listed in the F6 notes.
- **Vela always builds against Rune's latest commit with our patches
  applied** (user decision, 2026-12-22), pinned by its exact SHA. Move the pin
  as described under "Rune pin", record each bump there, and check at every
  bump whether upstream made the patch unnecessary.

## Rune pin

| Date | Rev | Why |
|---|---|---|
| 2026-12-21 | `9b6e86b718f157ed6804d9178cb83da6e552cedc` (`dev`, 2026-12-20) | The spike's rev. Nothing needed a newer one. |
| 2026-12-22 | `0951b59a20b3854b6524756eb75f7ff0229d651c` (`dev` head) | Latest commit, plus our drop patch. 325 commits; Vela needed no source change. Upstream has not fixed the Hyprland drop: its drop code is unchanged. |

### How the patched source is built

The `rev` in `crates/vela-app/Cargo.toml` is the only place the SHA is
written by hand (`Cargo.lock` follows it). `docs/upstream/*.patch` is applied
on top by one script, which needs only Python 3 and Git:

```sh
python3 scripts/rune-source.py          # prepare; does nothing when up to date
python3 scripts/rune-source.py --check  # verify only
```

It fetches exactly that commit into `.rune/` (about 310 MB, gitignored), checks the
SHA, applies the patches in name order and writes `.cargo/config.toml`
(gitignored), which makes Cargo read that checkout in place of Rune's
repository. This is Cargo's source replacement, as used by `cargo vendor`, so
`Cargo.lock` keeps naming the upstream commit and `--locked` works with or
without the patches. The checkout's path contains a hash of the patches, so
editing one rebuilds Rune.

- `crates/vela-app/build.rs` stops the build with the command to run when
  the source is missing, unpatched or older than the pin or the patches.
- The script fails, naming the patch, when it no longer applies, when the
  commit cannot be fetched, and when `.cargo/config.toml` exists and is not
  its own. A checkout that was changed by hand is prepared again.
- `vela-core`, `vela-terminal`, `vela-mcp` and `vela-mcp-host` build without
  it, and so does CI's Android core job.
- `ci.yml` and `release.yml` run it on Linux, macOS and Windows before their
  cache step. They keep the checkout outside the workspace (`--dir`), so
  rust-cache stores Rune like any other dependency.
- The root `Cargo.toml` excludes `.rune`, because otherwise Cargo resolves the
  checkout's `workspace = true` keys against Vela's manifest.

### Bumping Rune

1. `python3 scripts/rune-source.py --bump` moves the pin to the head of `dev`
   (or `--bump <SHA>`), prepares it and updates `Cargo.lock`. If a patch no
   longer applies, first look at what upstream changed there.
2. **Test the drop without the patch, every time.** Prepare with
   `python3 scripts/rune-source.py --unpatched`, build `vela` with `dev`
   and, on Hyprland, drop a file from Dolphin onto a remote pane (or run the
   repro in [docs/upstream](upstream/rune-hyprland-copy-drop.md)). If it
   uploads, upstream or Hyprland has fixed it. Delete the patch and its document.
   Otherwise run the script again without options. Never commit or release
   the unpatched state. Its build prints a warning.
3. Run the workspace checks. On Hyprland, check drops from Dolphin (pane and
   folder row), remote drag-out, an internal drag, idle memory in Files and
   Terminal (see Memory) and a sample of the captures.
4. Add a row to the table above. If the new head breaks Vela unreasonably, pin
   the newest commit that works and say why in that row.

Rune requires Rust 1.99.1, which `rust-toolchain.toml` and every CI toolchain
pin name.

## Crates

- `crates/vela-terminal`: the terminal engine, without a UI toolkit (alacritty grid,
  PTY, colours, Kitty/Ghostty/Alacritty/foot/WezTerm configuration import,
  and key and mouse escape encoding). It defines its own small input types
  (`input::{Keystroke, Modifiers, MouseButton}`) and `hooks::install` for
  what used to come from the app (monospace fallback, family comparison,
  dev log, terminal configuration override). `vela-app` converts Rune's
  events to these types in `terminal/input.rs`.
- `crates/vela-mcp-host`: the MCP broker, its models and their text.
- `crates/vela-app`: the app.
  - `theme` covers tokens, appearance, glass, reduced transparency and the
    type scale. The UI font is GPUI's `.SystemUIFont`: IBM Plex Sans on
    Linux, embedded in the binary, the system font on macOS and Segoe UI on
    Windows. See [Fonts](#fonts). Text is 13 px
    on an 18 px line.
  - `icons` embeds the Lucide SVGs from `crates/vela-app/assets/icons`.
  - `components` has the controls.
  - `dev` holds the `VELA_DEV_*` hooks.

## Phase plan

- [x] **F0: foundations**
  - [x] Rust 1.99.1 everywhere.
  - [x] Extract `crates/vela-terminal`. GPUI behaviour is unchanged, and the
    tests moved with the code.
  - [x] The Rune crate in the main workspace, pinned to the Rune rev above.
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
  - The row menu's "MCP Access…" item, which GPUI only shows when MCP is
    enabled (off by default), came with the MCP sheet in F5.
  - The Edits popover shows its empty state until remote edits arrive in
    F3. The Settings gear and the update install arrive in F4. The update
    button and its checking, available, confirm, installing and error states
    are real and read `vela-core`'s updater.
  - `VELA_DEV_WINDOW_FLOAT` asks Rune to float the window (F6). Hyprland
    ignores it, as it did with GPUI.
  - The header's compact layout measures its labels with `rune::text::advance`
    in the UI font at medium weight, as GPUI's `header_text_width` (F2; F1
    estimated them).
  - Rune draws `focus_border` for keyboard focus only, so text fields track
    their focus in state to keep GPUI's accent border after a click or when
    a dialog focuses its first field.
  - The GPUI sidebar, form, connection-state and focus tests run on Rune's
    headless runtime in `crates/vela-app/src/{sidebar,form,details,security,server_icons}.rs`
    and `src/tests.rs`.
- [x] **F2: terminal.** Tabs, IME, the live palette on appearance change,
  bold and italic families, the external terminal.
  - [x] The surface (`crates/vela-app/src/terminal/surface.rs`): a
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
    Reload, go through `Workspace::read_terminal_config`, called from
    Settings → Terminal (F4).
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
  - A change between Files, Both and Terminal is one edge moving: the top of
    the dock. The files keep their place and are clipped above it, the
    terminal goes with it, and what it covers stays whole until it has passed
    (`motion::covered`), so no frame shows both views, not even on glass, nor
    a gap. Everything runs on `motion::spring`, which `Workspace::move_dock`
    sets for that commit (`Tx::motion`). Rune reports a layout's final size
    once, not one per frame, so `TermPane::move_to` announces it to the
    program right away: a larger grid is taken at once and a smaller one after
    `motion::MOVE`, one resize per change. A resize moves rows between the grid
    and its history, so the grid is drawn that much higher on a sheet that
    moves with the pane, and the text does not jump.
  - Views don't read a clock while building; Rune's transitions end on their
    own. What a view holds has Rune's default fade too, so an instant entrance
    also needs `El::mount_whole`.
  - A file row's drop highlight and its contents have keys. Rune matches
    children without one by position, so inserting the highlight ahead of the
    name made every column look new, and the old ones faded out where they no
    longer belonged.
  - The same holds for the whole details page when the server or its state
    changes: `motion::replace` gives the page a keyed place, the old page goes
    in that frame and the new one fades in, or is whole with glass on. Two
    connected servers share the page and its header, whose width still
    springs; only what is below it changes, at once.
  - Keys and exits. Every child that comes and goes, and every sibling after
    it, has a key. A parent whose parts must go at once has
    `child_exit(Transition::none())`, which applies to its direct children. An
    element that leaves at once by itself uses `motion::only_in`:
    `Transition::asymmetric(x, none())` keeps the springs of `x` for the exit
    and still fades. What belongs to one item hangs from a key with that
    item's id, so that a part of it that is already fading goes with it.
    `tests::frames` fails on any of Rune's warnings about keys.
  - An MCP approval is one panel for every request. Everything in it that
    shows data of a request has a key with its id, and a request that replaces
    another is whole and in place from its first frame. The controls that every
    request shares keep constant keys, and with them the focus.
  - Measured against GPUI `vela` (release, 1100 × 700, loopback fixture,
    one run each, the same remote zsh where `cat` is `bat`):

    | | GPUI | Rune |
    | --- | --- | --- |
    | RSS, terminal idle | 150 MB | 159 MB |
    | `cat` of 50 MB base64: time, RSS after | 2.33 s, 188 MB | 2.52 s, 182 MB |
    | `seq 1 3000000`: time, peak RSS | 1.21 s, 211 MB | 1.40 s, 182 MB |
- [x] **F3: files.** Panes, tree, virtual list, columns and sort, marquee,
  keyboard, rename, context menu and internal drag. Cut and paste, the path
  bar with completion, transfers and conflicts, drop targets. External
  drag-out with staging, and the file clipboard, which Rune may provide in
  place of `pasteboard_linux`/`pasteboard_macos`. Edits with the external
  editor, local trash.
  - [x] The view (`crates/vela-app/src/files/`): two panes with the
    draggable split, the source picker, the tree and virtual list, the
    resizable metadata columns and per-pane header sort (saved under
    `[files]`), the marquee, GPUI's keyboard model, inline rename and new
    items, delete and local trash, the context menu, and the path bar with
    its suggestions and its tail shown while blurred. File icons follow
    change d.
  - [x] Internal drag moves within a pane and copies to the other pane
    through the transfer queue, with GPUI's folder and root targets and
    spring-loading. Ctrl/Cmd+X, C and V follow GPUI's cut rules.
  - [x] The file clipboard: Rune's `ClipboardOffer` carries GPUI's forms
    (`text/uri-list`, `x-special/gnome-copied-files`,
    `application/x-kde-cutselection`, text and Vela's marker), and its
    `on_lost` notice replaces the change count that `pasteboard_linux.rs`
    and `pasteboard_macos.rs` kept. A lost offer only counts once Vela's
    marker is gone, so clipboard managers that re-serve it (wl-clip-persist)
    do not drop a cut. Staging keeps GPUI's 2 GB limit and its messages.
  - [x] The transfer strip, history (content height, GPUI's spring),
    conflicts, Edits with the external editor and the Permissions dialog
    (its body scrolls with GPUI's indicator when the window is short).
  - [x] The `VELA_DEV_*` file variables: `PATH_INPUT`, `LOCAL_ROOT`,
    `REMOTE_DELAY_MS`, `EXPAND`, `TRANSFER`, `TRANSFER_DELAY_MS`,
    `TRANSFER_EXPANDED`, `COPY`, `PASTE`, `STAGING_ROOT`, `DROP_HIGHLIGHT`,
    `MARQUEE`, `FILE_DRAG`, `FILE_STATE`, `EDIT`, `EDIT_VIEW`,
    `EMPTY_CONFIRM` and the `Finder …`, transfer and edit log lines.
  - [x] Tests: GPUI's pane tests (menu and scrolling, rename and new items,
    path completion, sorting, quiet column resize, marquee, clicks and
    double clicks, cut and paste, Permissions, the large-listing perf
    check) in `files/pane_tests.rs`, plus the module tests of tree,
    staging, finder, drop targets, moves, rename, layout, metadata,
    transfers and edits (96 `files::` tests).
  - [x] A mouse-wheel notch scrolls GPUI's 54 pt (three 18 pt lines) on
    Linux, and three rows in the terminal; Rune's default was 120 pt.

  F3 notes:

  - Verified on Hyprland with the loopback fixture and the virtual pointer
    and keyboard: internal drags in both directions, cut and paste, Copy
    (the clipboard offers GPUI's six forms and the staged copy is
    byte-identical), pasting a file clipboard set the way Dolphin sets it
    (uploaded content identical), "Ready to drag" after the first remote
    drag, and editing the path field.
  - **Remote drag-out works on Wayland** (`files/native_drag.rs`). The first
    version combined `drag_payload` with `drag_out`, expecting Rune to hand
    the payload drag over when it left the window. On Wayland that cannot
    happen: Rune runs every payload drag as a native drag with a private
    type, which uses up the button press and stops the pointer events the
    hand-off waits for, and Hyprland's keyboard leave then cancels it. The
    spike's rows used `drag_out` alone, so they worked. On Linux a selection
    that is already staged now starts as the file drag itself, and the panes
    recognise their own staged copies coming back over them, so moving within
    a pane, copying to the other, spring-loading, edge scrolling, the chip
    and the highlights behave as in a payload drag. Unstaged selections still
    use the payload drag, which stages them: as in GPUI, wait for "Ready to
    drag" and repeat. The "Preparing…" and 2 GB messages show when such a
    drag leaves the window.
  - The Linux drag offers Copy only, where GPUI offered Copy and Move, so
    Dolphin's menu has no "Move Here". Local drag-out on Linux stays
    disabled, as in GPUI.
  - Verified on Hyprland with Dolphin and the virtual pointer: a file, a
    folder, and four items at once (names with spaces, `#` and `ñ`, a 3 MB
    binary and a folder) copied byte-identical, with the originals and the
    staged copies intact. A staged row also copied to the local pane, and
    left the window, came back and moved into a folder that sprang open.
    X11 and other compositors are unverified; macOS and Windows keep the
    previous path, also unverified natively.
  - **Drops from Dolphin on Hyprland need our Rune patch** (P, applied since
    2026-12-22). Hyprland 0.57.2 ignores `wl_data_offer.set_actions` and
    reports Move before the drag enters. Rune only delivers a drop whose
    reported action was asked for, so it refuses Vela's Copy-only target;
    GPUI never reads the action. Vela must not accept Move. The repro, the patch
    and the issue text are in
    [docs/upstream](upstream/rune-hyprland-copy-drop.md). We have sent nothing.
    With the patch, a 3 MB binary dropped on the pane and a file with a
    space, `ñ` and `#` dropped on a folder row uploaded byte-identical, and
    the originals stayed.
  - A wheel outside the file menu closes it and scrolls the list, as GPUI
    (`modal_wheel_outside`). Rune measures the real offset change where
    GPUI summed event deltas.
  - "Clear edit copies?" opens from Settings → Editor (F4). Quit cleanup of
    edit copies and staging runs from the window's close hook.
  - Tree rows carry no `aria-selected`, and the `[keys]` trace has no
    `FileList` actions yet.
  - The wheel step is set for Linux only; macOS and Windows keep Rune's
    platform deltas, unverified.
  - Measured against GPUI `vela` (release, 1100 × 700, dark, a local pane of
    10 000 files, loopback fixture, two runs each; scrolling is 60 bursts of
    25 notches down, then back):

    | | GPUI | Rune |
    | --- | --- | --- |
    | RSS idle | 140.5 MB | 127.3–127.8 MB |
    | RSS scrolled down | 140.9 MB | 138.9–139.4 MB |
    | RSS scrolled back | 140.8–140.9 MB | 140.2–140.8 MB |
    | RSS 5 s later | 140.8–140.9 MB | 132.2–132.7 MB |
    | First frame (`VELA_TRACE_STARTUP`) | 104.5–108.3 ms | 106.5–117.8 ms |

    The Rune first-frame times are when the GPU took over; its first frame was
    on screen earlier (see [Startup time](#startup-time)).

    Both apps stop on the same row after the same wheel run (GPUI 3267, Rune
    3241: GPUI's rows are 24.8 pt, below).
- [x] **R1: filled pill buttons (change e).** The shared styles live in
  `components/button.rs` (`pill`, `raised`, `ghost`, `focus` and
  `ButtonStyle`). The segmented control and the switch use them, and so do
  the sidebar, header, form, dialog, Files, transfer and Permissions
  buttons. The F1 states are recaptured in
  `/var/tmp/vela-rune-r1-captures/` against F1's GPUI images.
- [x] **P: the latest Rune with our patch.** See "Rune pin". Checked again
  after the bump: drops from Dolphin, remote drag-out to Dolphin, a copy
  between panes, a move into a folder, idle memory, and the F1 captures of
  the empty list and the failed sign-in (light and dark, 736 and 1100 px),
  which match the earlier ones.
- [x] **F4: settings modal.**
  - [x] The modal: opening and closing motion, Reduce Motion, the remembered
    section, focus on the search field, Esc by layers (dropdown, colour
    picker, theme editor, search text, modal), the backdrop, Cmd/Ctrl+`,` and
    the sidebar gear; the nav with search and "No matching settings".
  - [x] Appearance (colour scheme, theme cards and orbs, create, edit, export
    and delete user themes, the theme editor with contrast warnings, the
    terminal group and the colour picker) and Interface (glass).
  - [x] SSH Agent, Editor (with "Clear edit copies?") and Terminal, applied
    live to open panes and terminals and saved in the same `settings.toml`
    format through `vela-core`.
  - [x] Statistics on `vela_core::usage`, and Updates with the real check,
    confirmation, download, replacement and restart.
  - [x] `VELA_DEV_SETTINGS` and the other Settings variables with GPUI's
    values, and the GPUI tests of these modules on Rune's headless harness.

  F4 notes:

  - The code is in `crates/vela-app/src/settings/`: `mod.rs` (state, modal
    and keys), `nav.rs`, `pages.rs`, `glass.rs`, `menu.rs`, `field.rs`,
    `theme_editor.rs`, `color_picker.rs` and `statistics.rs`.
  - The MCP page's contents came in F5.
  - A hidden terminal can't hold the keyboard behind a Rune modal, so with
    `VELA_DEV_SETTINGS` and `VELA_DEV_VIEW=terminal` Esc closes Settings. In
    GPUI it reaches the terminal.
  - A press outside an open dropdown or colour picker only closes it. GPUI
    also passes it to the control below.
  - Dropdowns always rise 4 px into place. In GPUI the direction depends on
    the side they open on.
  - Focus accents show for the keyboard only, except in text fields.
  - Rune rounds what GPUI's rectangular clipping leaves square: the colour
    scheme miniatures and the ends of the hue bar. The alpha checkerboard has
    4 px squares in logical pixels, not device pixels.
  - Return presses the focused button window-wide (`Cx::press_on_return`), as
    in GPUI. F1 to F3 only reacted to Space, and their dialogs confirmed on
    Return even with Cancel focused. F4 fixed both.
  - The text caret is the accent colour everywhere, as in GPUI.
  - In a narrow window GPUI breaks the "Socket" label letter by letter beside
    the open socket field. Rune keeps the label and narrows the field.
  - The remaining offsets are GPUI's rounding: it truncates sizes to device
    pixels, so at scale 1.25 its rows are up to 1 px shorter than Rune's and
    the lower rows of a page drift by a few pixels. A description can also
    fit one more word per line in Rune.
  - The updater was run end to end with the `VELA_DEV_UPDATE_*` overrides
    against a loopback server and a scratch copy of the binary: the archive
    was verified, the copy replaced (checked by hash) and restarted. A
    tampered archive showed the checksum error and left the copy alone.
  - 30 states, light and dark, 736 and 1100 px, both apps side by side, are
    in `/var/tmp/vela-rune-f4-captures/final/`.
- [x] **F5: MCP UI.**
  - [x] `crates/vela-mcp-host`: the broker, the approval, harness and
    permission models, their text, the notification and the sample data of
    `VELA_DEV_MCP_LIVE`, without a UI toolkit. Both apps use it, and the
    policy, the IPC permissions and the peer checks are the same code.
  - [x] Settings → MCP, applied live to the broker and saved to `mcp.toml`.
  - [x] The global switch: the header's Agents and MCP buttons and "MCP
    Access…" exist only while MCP is on, and follow it without a restart.
  - [x] The access sheet, the profile editor, the floating menus and Connect
    Agents.
  - [x] Approvals, temporary approvals, the Edits conflict and agent activity
    with Restore.
  - [x] `vela-rune mcp` (stdio server, `status`, `install`, `uninstall`),
    dispatched as in `vela`.
  - [x] `VELA_DEV_MCP_*` and `VELA_DEV_SETTINGS=mcp` with GPUI's values, and the
    GPUI tests of these modules on Rune's headless harness.

  F5 notes:

  - The code is in `crates/vela-app/src/mcp/`: `mod.rs` (dialogs, fields and
    menus), `settings.rs`, `permissions.rs`, `harnesses.rs` and `live.rs`.
  - **The 700 ms guard** starts when a request is first drawn, not when it
    arrives, and again when Previous, Next or an answer shows another one. The
    grant handler checks it as well as the button. A grant button's key holds
    the request's id and whether it is armed, so a press, a held Space or a
    focus that began on one request, or during the guard, ends there. Rune
    moves focus to a neighbour when the focused control disappears
    (`Cx::no_focus_rescue` turns that off); without that, Return after an
    answer could have landed on the next request's buttons.
  - Closing the window denies what is pending, as in GPUI. The agent may read
    "The connection to Vela was lost." instead of a denial, because the app
    waits at most one second for the replies to leave.
  - An approval shows every warning. GPUI stops at eight without saying so.
  - With Settings open, the mouse reaches the approval and Tab stays inside
    Settings, as in GPUI.
  - A Settings row centres its segmented control. In F4 it sat about 4 px
    high beside a description.
  - Checked end to end on Hyprland against the loopback fixture, with
    `vela-rune mcp` as the client and the virtual pointer and keyboard: free
    reads, grant, deny, a 15-minute grant, a patch and its Restore, clicks
    during the guard, repeated Return and Space over a new request, a triple
    click on a queue of two, the timeout with the window on a hidden workspace,
    and closing the window with a request pending. Each result was checked in
    the client's reply and on disk.
  - Not checked: a macOS or Windows runtime (CI builds and tests both).
- [x] **F6: switch-over.** `vela-rune` became `crates/vela-app` and the
  `vela` binary, and GPUI is gone.
  - [x] Parity audit against the GPUI app, before deleting it (below).
  - [x] The move with `git mv`, one `build.rs` (Windows resources plus the
    Rune source check), and the deletion of GPUI. `Cargo.lock` went from 798
    to 269 packages, all of which it already had at the same versions.
  - [x] The Spanish text that the port had inherited is now in English. `mcp.toml`
    exceptions for a recursive delete saved as `recursivo` still apply, and
    copied profiles keep their `-copia-N` ids. `edits.toml` keeps its stored
    state words, so that working copies survive in both directions.
  - [x] Packaging: no `-dev` package is left in CI, because the binary links
    only libc. Archive layout, asset names and manifest are unchanged.
  - [x] Docs, screenshots, measurements and the manual checklist.

  F6 notes:

  - **What the audit found missing, now ported:** quitting closes agents,
    terminals and every `ssh` before the process ends and shows "Closing
    connections…"; a server with open edits keeps its destination and can't be
    removed; the vSCP configuration and servers that stored the default agent
    socket migrate; Ctrl+Q quits on Linux and Windows; ⌘W outside a terminal
    does not close the window on macOS; the macOS title bar; double click in a
    path field selects between slashes; scrolling the server list closes its
    row menu; `VELA_DEV_WINDOW_FLOAT`.
  - **What remains missing:** on macOS, application keypad mode. GPUI sent
    `ESC O …` for the numeric keypad by reading AppKit's current event. Rune's
    key events don't say that a key came from the keypad, so programs that ask
    for that mode get plain digits. The `[keys]` trace prints `none` for the
    keys a file list handles.
  - **Fonts.** With two installed versions of a Nerd Font, the terminal used the
    one whose path sorted first, and its icons drew as boxes. The newest wins
    now, as in fontconfig.
  - **Updating from the GPUI app** was run end to end on Linux: the GPUI build
    found a signed manifest on a loopback server, downloaded the packaged
    archive, replaced a scratch copy of itself, refreshed the desktop file and
    icons of a scratch data directory and restarted as the Rune app, which
    loaded the same configuration.
  - **Configuration.** A directory written by the GPUI app (servers, settings,
    a user theme, `[files]`, MCP profiles, rules and exceptions) kept every
    value after saves in the new app, and again after saves in the GPUI app.
    Only the switched values changed. Published versions (up to 0.2.2-rc.1)
    don't know `icon` in `servers.toml` and drop it when they save.
  - **GPUI tests dropped** because what they tested went with GPUI: its asset
    loader, `pasteboard_linux`/`pasteboard_macos` (Rune owns the clipboard),
    the input-field conversion, the identity of history rows, the rendered
    theme cache, the helper around the launch update check and the side a
    dropdown opens on.
  - Without a Vulkan driver the window stays on Rune's CPU renderer and draws
    the same. GPUI fell back to EGL.
  - **Never run natively:** macOS and Windows. CI builds the app and runs its
    tests there. Also unverified: X11, and Wayland compositors other than
    Hyprland.

## Fonts

On a Linux system without IBM Plex Sans, the interface drew every digit and
space with Noto Color Emoji: pale, wide digits and wide gaps, with the letters
in Inter.

- **Cause.** The interface named IBM Plex Sans alone, and it was not embedded.
  When no family of a list is installed, Rune loads its symbol families
  (DejaVu Sans, Noto Sans, …, Noto Color Emoji) and tries them before the
  generic families, where its bundled Inter is. A colour emoji font has glyphs
  for the digits, the space, `#` and `*`, so without DejaVu or Noto Sans it
  drew those. The missing family alone loads the emoji font, even with no emoji
  on screen.
- **The terminal had it too.** Noto Color Emoji is fixed-width for fontconfig,
  so with no other monospace font `fc-match` chose it. Without any font the
  terminal was drawn in Inter, which is proportional.
- **Fix.** `crates/vela-app/src/fonts.rs` embeds IBM Plex Sans (400, 500 and
  600) and IBM Plex Mono on Linux and registers them with `add_static_font`
  before the first frame. Every monospace list ends in a font that is always
  there: IBM Plex Mono on Linux, Menlo on macOS, and Consolas and Inter on
  Windows. The default monospace family needs all of ASCII and no colours,
  which also excludes icon fonts such as Symbols Nerd Font Mono.
- **Rune embeds IBM Plex Mono only on the web.** Naming it on Linux did
  nothing until Vela embedded it. Rune embeds Inter on every platform.
- **An installed IBM Plex** is not used for the interface, so versions never
  mix. The embedded Sans files are those of `@ibm/plex-sans@1.1.0`.
- **macOS** keeps `system-ui` alone. Rune has no family for it and loads the
  system font as the first symbol family, before Apple Color Emoji. Naming
  Inter after it would stop that and draw the interface in Inter.
- **Cost.** The binary grows by 0.8 MiB. Registering a font reads all of it,
  so its pages are released afterwards, as for the mapped fonts. Idle PSS on
  a later launch stays at about 62 MiB, and the first frame comes about 10 ms
  sooner without the `fc-list` lookup of the interface font.
- **Tests.** `font_tests.rs` runs the app with a fontconfig setup that holds
  only a small emoji font, and checks the family of each character. On macOS
  and Windows it uses the system's fonts.

## Memory

F2 and F3 idled almost as high as GPUI, although the spike had idled at about
half. The extra memory was font files copied onto the heap, in every view.

- **Cause.** Rune maps a font file only under `/usr/share/fonts` and
  `/usr/local/share/fonts`. It reads any other file onto the heap, and naming
  a family loads every face of it. The app names IBM Plex Sans and the
  monospace family, and the terminal names its own. On the test machine all
  three are in `~/.local/share/fonts`. The large anonymous blocks, dumped
  from the running process, held whole TTF files (18 of about 2.4 MiB for the
  monospace family) and the IBM Plex OTFs. The spike's Files view named no
  such family.
- **Not the cause.** CPU frame buffers (`RUNE_CPU_FIRST=off` left the blocks
  in place), glass, the `dev` feature or growth over time (RSS was flat from
  5 to 26 s).
- **Fix.** `crates/vela-app/src/fonts.rs` maps the installed faces Vela draws
  and registers them with Rune's zero-copy `add_static_font` before Rune looks
  the family up. Vela has embedded the interface font since then. If a face is
  missing, Vela leaves the whole family to Rune. It does nothing on macOS and
  Windows, which we have not measured.

Median of three runs per cell (1100 × 700 at scale 1.25, dark, connected to
the loopback fixture, a local pane of 10 000 files, one terminal tab, release
builds with `dev`, 8 s after launch). The spike binary is the one built for
the spike, which has no `dev` feature. Values are RSS / PSS in MiB:

| | Files | Terminal |
| --- | --- | --- |
| GPUI | 138.0 / 82.2 | 149.8 / 91.9 |
| Spike | 66.0 / 59.8 | 108.3 / 102.1 |
| Rune before | 123.7 / 116.9 | 162.6 / 155.6 |
| Rune now | 75.4 / 69.9 | 75.6 / 69.4 |

Before the fix Rune's PSS was above GPUI's. The Files view is still 9.4 MiB
of RSS above the spike: 5.7 MiB is more resident program code (39.3 against
33.6 MiB, for the features added since), and about 4 MiB is anonymous memory
and heap that was not attributed further. The Files capture is
pixel-identical before and after the fix. The RSS tables in the F2 and F3
notes predate it.

After the bump to Rune `0951b59a` (P), the same measurement gives 71.9 / 66.4
MiB in Files and 72.3 / 66.2 MiB in Terminal.

F4 gives 74.3 / 68.7 MiB in Files (one run), and 64.3 / 58.7 MiB with no
connection. Opening and closing Settings 30 times keeps RSS within 0.3 MiB of
the first time, and 11 visits to Statistics leave no sampler thread, file or
CPU use behind (17 threads and 45 files before, 16 and 45 after; 0–1 ticks in
3 s).

F5 gives 76.0 / 70.5 MiB in Files with MCP off and 77.5 / 72.1 with it on (one
run each), and 66.0 / 60.5 and 66.5 / 61.1 MiB with no connection. Idle CPU is
0–1 ticks in 10 s in both. MCP adds one thread and five files.

### First launch

With an empty `XDG_CACHE_HOME`, the app used to stay at about 150 MiB PSS
until it restarted. The app had freed the memory, but glibc kept it:

- **When.** Only when both Rune's pipeline cache (`rune/pipeline-cache`) and
  Mesa's shader cache are empty, so every pipeline is compiled. With either
  one filled, PSS is 56–60 MiB. The font index plays no part.
- **What.** glibc reported 4–5 MiB in use against 115–135 MiB free. Dumping the
  process showed one run of 21–23 MiB at the end of each of three thread
  arenas: the free end of the heaps that the compiler threads had used.
- **Why it stays.** glibc raises its trim threshold up to 64 MiB as large
  blocks are freed, so those arenas never reach it. `malloc_trim`, which Rune
  runs at rest, gives back the end of the main arena only.
- **Fix.** `crates/vela-app/src/heap.rs` fixes the trim threshold at 2 MiB and
  the mmap threshold at 1 MiB, on Linux with glibc only.

| PSS, MiB, no connection | Before | After | GPUI |
| --- | --- | --- | --- |
| First launch | 151.4, 149.5 | 69.3, 67.4, 67.6 | 100.6 |
| Later launches | 55.9, 57.4 | 56.7, 56.8 | 94.9 |

"Later launches" compares one binary with the thresholds set through
`GLIBC_TUNABLES`. The rest of the first launch's extra memory is mostly the
driver's compiler code (5.7 MiB). The SFTP benchmark on loopback (512 MiB,
three alternating runs) shows no difference beyond its noise. A smaller mmap
threshold (128 KiB) saved 2 MiB more and slowed uploads.

## `drag_out` in the second pane (spike limitation 1)

In the spike, some sideways drags that started on a remote row never became
a drag-out. A headless test rebuilt the spike's layout: two side-by-side
panes, each a focusable vertical scroll viewport over `virtual_rows`. The
rows carried the spike's `on_press` (which focuses the list), `drag_out`,
`on_drag_start` and `on_drag_end`. That test is gone. The pane test
`a_staged_file_can_be_dragged_out_in_every_direction` now checks Vela's own
remote rows on Linux.

- Drags to the right, left, down, up and diagonally, from rows of both
  panes, always reach `drag_out` exactly once and start a host drag. None of
  them falls back to a press.
- Rune asks for the payload once per press. When `drag_out` returns `None`,
  that gesture starts no drag, even if the payload becomes available before
  the pointer stops.

**The spike code caused it, not Rune.** The spike's remote
`drag_item` returns `None` on the first drag of a selection, while it starts
staging, and for folder rows. The left pane never staged, so local drags
always worked. Those gestures look exactly like the reported misses, so there
is no issue to report upstream. F3 shows the "Ready to drag" state, as GPUI
does. Its notes list the drags checked on Hyprland.

## Visual differences that remain

Each phase lists here what still differs from GPUI and why.

- **Focus indicators** (F0, change e): buttons and segmented controls show
  keyboard focus only (CSS `:focus-visible`), as the accent ring of change
  e. GPUI also draws its accent border after a click. The Heyrico skill
  asks for focus-visible. Text fields keep GPUI's border on any focus (F1), as
  browsers do for `:focus-visible` on inputs.
- **Tooltips** (F0): Rune's `El::help` tooltips use GPUI's surface: raised,
  1 px border, 6 px radius, 8×4 px padding, 12 px text. Their delay is Rune's.
  They later got a small shadow (see [Intended differences](#intended-differences-after-the-migration)).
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
- **F3 captures** (`/var/tmp/vela-rune-f3-captures/`, light and dark, 736
  and 1100 px; the Files view, menu, Permissions, transfers, path bar,
  drop highlight, rename, delete, marquee, internal drags, Edits, the empty
  folder and the conflict):
  - Rows are 25 pt in Rune; GPUI snaps them to 31 device pixels (24.8 pt at
    1.25×), so the list drifts by about 5 px at the bottom of a tall window.
  - The pane header and toolbar sit 1 px higher (the 1 px shorter header of
    F2).
  - The file menu does not highlight its first item when it opens (F1).
  - At 736 px the header shows the key exchange lock alone (F1).
  - The left source picker is about 3 px narrower, and the disabled Apply
    text in Permissions is a slightly different tint.
  - Selected rows in the dark menu can differ by a shade.
  - GPUI's subpixel antialiasing against Rune's greyscale (F2).
- **F5 captures** (`/var/tmp/vela-rune-f5-captures/`, light and dark, 736 and
  1100 px, 16 states: the Settings page and its search, Connect Agents and its
  diff, the access sheet, its Advanced Settings, a profile, the row menu, the
  seven `VELA_DEV_MCP_LIVE` states and an approval over Settings; at 736 px
  also the scrolled sheet, a menu, "Discard changes?" and a profile's Advanced,
  reached with the virtual pointer):
  - Rows are up to 1 px taller in Rune (F4), so the lower rows of a page or
    of the activity popover sit up to 8 px lower, and approvals start 2–5 px
    higher.
  - A disabled button keeps its pill (change e), such as Save and Delete
    Profile…. GPUI shows only the text.
  - The Agents button and the chosen activity filter show their open or
    selected state with change e's neutral border instead of the accent.

## Intended differences after the migration

A review of every screen after the switch-over (`feat/ui-polish`, 2026-12-22)
changed these on purpose. They replace "1:1 with GPUI" where the two differ.
Places, controls and flows are the same but for the menu, Updates, agent and
search changes below, which were proposed and approved first. The MCP approvals'
texts, order, focus rules and guard are the same.

- **Colours.** In the built-in Vela theme, `selection` and `hover` step further
  from the surfaces (light `#ebebeb` and `#f4f4f4`, dark `#343434` and
  `#2b2b2b`), hover less than selection. The dark `border` is `#303030`. The
  other built-in themes derive these from their own colours and user themes keep
  the values in their files. There are no new tokens.
- **Frosted glass.** Rune's `WindowBackdrop::Blur` exists only on Wayland. On
  macOS a layer under the whole window (`glass` in `lib.rs`) asks for the
  system's blur through `SystemMaterial::Backdrop`, untinted like GPUI's; it
  needs Rune's `macos-backdrop` feature, which uses private QuartzCore classes
  and falls back to the popover material. `macos.rs` gives the window an almost
  clear background, as GPUI did: with a clear one macOS draws the window's
  shadow inside the glass. On Windows 11 the window has Acrylic,
  which Windows draws flat while the window is not in front.
- **Dimming.** On macOS, Settings and dialogs dim the title bar with the rest of
  the window. It still drags the window, and AppKit keeps the traffic lights
  bright.
- **Status dots** are 8 px, so they are round at 125 % and 150 %.
- **Motion.** Menus and popovers take 0.12 s both ways (`motion::pop`), dialogs
  0.18 s in and 0.12 s out. A menu opened at the pointer comes from below, so
  that none of its items is under the pointer while it moves. A dialog's panel
  only moves, since the layer behind it already fades.
- **Reduce Motion.** Rune drops movement but still fades. `Theme::still` carries
  the setting to the motion helpers, which then show the end state at once. That
  includes MCP approvals; their grant buttons still wait the full 700 ms.
- **Menus over the window.** The file menu and the source menu are layers of the
  window (`files::view::menus`), because Rune clips an anchored overlay to its
  clipping ancestors. Settings menus end where their button ends.
- **File menu.** Its items are in groups: new items, the selection, running and
  Open Terminal Here, Refresh and, last and alone, Delete. The arrow keys step
  over the lines and disabled items.
- **Destructive actions.** What cannot be undone has one red button
  (`button::danger`): Delete in remote panes, Delete Server and clearing edit
  copies. Move to Trash has the ordinary primary button. Delete questions name
  the item.
- **File panes.** The item count waits for the first listing, a folder that
  can't be read says so with the server's reason, long names end in an ellipsis,
  dates start 6 px after sizes, and a path field shows an ellipsis when the start
  of its path is out of view. The permissions, in the system's monospace font,
  stand on the baseline of the other columns.
- **Hidden characters.** Control characters, line breaks and the marks that set
  the text direction are written out as their code, such as `\u{202e}`, in names
  and server messages (`vela_core::text::visible`). Operations, the clipboard and
  the field of an inline rename keep the original.
- **Transfers.** The closed strip shows why a transfer failed. Errors carry the
  server's message instead of the library's debug text. Conflicts have Cancel
  Job on the left and the three answers on the right, in one row.
- **Header.** In a narrow or crowded header the labels go before the server's
  name shrinks, in the order that `SessionHeaderLayout` sets.
- **Terminal tabs.** The active tab stays in view, the last one together with
  the + button, and tabs beyond an edge fade.
- **Terminal colours.** The built-in themes no longer leave the terminal black:
  what a theme does not set for it comes from the theme (`Colors::terminal_colors`),
  in light and in dark, with one set of ANSI colours for each. See
  [Terminal colors](TERMINALS.md#terminal-colors).
- **Updates.** Settings → Updates says how the last check ended, or what is under
  way, and has Check Now. It is the check of the sidebar, never a second one.
- **SSH Agent.** The socket editor has Cancel before Save, as dialogs do.
- **Settings search.** Typing opens the first section that matches, with the
  focus still in the field. Deleting text keeps the section that is open, and so
  does a search without matches.
- **Settings.** The glass sliders say "How opaque …", the scroll bar keeps clear
  of the rounded corner, and the theme editor uses the segmented control, the
  field icon and the plain close button of the other pages.
- **Surfaces.** Tooltips, the connection security card and the MCP conflict
  notice have an edge and a shadow. The dragged server card shows its whole
  shadow.

Measured against the commit before (`57ab5d7`), both `dev` release builds,
alternating on the same machine: startup 50.5 against 51.4 ms (median of 12),
private memory with a connection 15.7–16.0 against 15.6–17.2 MiB (three runs),
0 ticks of idle CPU in 10 s after animations, in Files and in Terminal, and 126
against 137 ticks for the same eight seconds of opening and closing Settings and
menus.

Verified on Linux only. macOS and Windows share all of this code; check the
menus near the window's edge and under the macOS title bar, Reduce Motion and
the tooltips there.

## Final measurements

Measured on 2026-12-22 with the last GPUI build (`15fb4c4`) and the finished
Rune app, both release builds, on the same machine (Intel i5-1155G7, Arch
Linux, Hyprland 0.57.2) in the same session, alternating the two. The window was
1100 × 700 at scale 1.25, dark. Memory was read 8 s after launch. The rows with
a connection need `dev` builds to connect by themselves; the others have no
`dev` feature. Ranges are the lowest and highest of three runs.

| | GPUI | Rune |
| --- | --- | --- |
| Binary | 35,573,080 B | 54,237,736 B |
| Linux archive | 13.7 MB | 24.6 MB |
| First visible frame, first launch | 187–312 ms | 43–80 ms |
| First visible frame, later launches | 83–137 ms | 43–74 ms |
| The same with glass on, first launch | 195–330 ms | 753–1237 ms |
| The same with glass on, later launches | 82–153 ms | 56–94 ms |
| First launch, no connection | 151.6 / 110.7–110.8 | 76.3–77.6 / 69.4–70.8 |
| Later launches, no connection | 145.0–145.2 / 104.2–104.4 | 68.5–69.0 / 61.7–62.1 |
| The same with MCP on | 146.3–146.6 / 105.6–105.8 | 69.1–71.2 / 62.3–64.4 |
| Files, connected, 10,000 local files | 156.2–156.5 / 115.4–115.7 | 77.8–79.1 / 71.0–72.3 |
| Terminal, connected, one tab | 170.4–171.0 / 124.1–124.6 | 81.0–81.5 / 72.2–72.6 |
| Idle CPU, one 10 s sample with no connection, in Files and in Terminal | 0 ticks | 0 ticks |
| Idle CPU with MCP on, one 10 s sample | 0 ticks | 1 tick |

Memory is RSS / PSS in MiB. A tick is 10 ms. "First launch" means empty shader caches (Rune's
and Mesa's). The first visible frame is when Hyprland maps the window, over
five runs for GPUI and twenty for Rune; see [Startup time](#startup-time).

- **Memory** is about half of GPUI's in RSS and 58–63 % of it in PSS.
- **The binary grew by 52 %** and the archive by 79 %.
- **Vela opens sooner than the GPUI app, except on a first launch with glass
  on.** This table used to give 907–1073 ms for the first launch and 94–127 ms
  for later ones. Those were the times when the GPU took over, not the first
  frame. With glass on, which is not the default, the first launch does wait for the
  shaders. That happens again when the driver's or Rune's cache is cleared or
  goes stale, for example after a Mesa update.
- The terminal used 72.3 MiB of RSS after the bump (P). The Rune build from
  before F6 gives 80.4 / 72.9 in this setup, so F6 did not change it; the
  remote shell and the session differ from that measurement.

## Startup time

Measured on 2026-12-22 on the machine above, in a floating 1100 × 700 window at
scale 1.25. "First launch" starts with empty Rune and Mesa shader caches and
keeps fontconfig's index, as on a real system. The first visible frame is
Hyprland's `openwindow` event, which it sends once the window has content.
`WAYLAND_DEBUG` showed which kind of buffer that was, and timed captures showed
the real interface in it.

| | First visible frame | GPU takes over | First key handled |
| --- | --- | --- | --- |
| Glass off, first launch | 43–80 ms, CPU | 640–1020 ms | 45–76 ms |
| Glass off, later launches | 43–74 ms, CPU | 57–95 ms | 45–49 ms |
| Glass on, first launch | 753–1237 ms, GPU | the same frame | 765–792 ms |
| Glass on, later launches | 56–94 ms, GPU | the same frame | 66–99 ms |

The first two columns are twenty runs per cell, ten before and ten after the
trace was corrected, alternating; that change does not affect startup. The keys
are five runs of a `dev` build. The CPU's clock explains the spread: runs fall
into a fast and a slow group. One run of each case in light and in dark agrees.

Memory in the same setup with no connection, five runs per cell and build,
as PSS / RSS in MiB. Readings at 8 s and 30 s agree within 0.1 MiB, and idle CPU
was 0–1 ticks over those 22 s in every run.

| | Before | After | Peak RSS |
| --- | --- | --- | --- |
| Glass off, first launch | 64.5–67.7 / 71.3–74.6 | 65.2–70.1 / 72.1–76.9 | 167–171 |
| Glass off, later launches | 59.3–60.7 / 66.1–67.5 | 59.4–61.3 / 66.3–68.1 | 71–73 |
| Glass on, first launch | 67.3–69.6 / 74.1–76.4 | 66.5–69.0 / 73.4–75.9 | 128–129 |
| Glass on, later launches | 57.4–58.6 / 64.2–65.4 | 57.6–58.4 / 64.3–65.3 | 66–67 |

- **Glass off.** Rune paints the first frame on the CPU and builds the GPU
  renderer on another thread. Keys sent every few milliseconds meanwhile were
  all handled, at most 22 ms late. The handover is not visible. With
  `RUNE_CPU_BOOT_DRIFT=1`, 0 of 1,203,125 pixels differ, in light and in dark.
- **The trace was wrong.** `VELA_TRACE_STARTUP` used Rune's
  `on_frame_presented`, which does not report frames painted on the CPU, so it
  printed the handover. It now uses `on_frame_encoded`. The earlier 907–1073 ms
  came from glass off. An empty `XDG_CACHE_HOME` that also lacks fontconfig's
  index gives 892–965 ms in the old trace, with the window visible at 276–284 ms.
- **Glass on.** A transparent window opens on the GPU. In a fast run it waits
  585 ms for the driver to compile Rune's main shader, on one thread, and
  another 150 ms in the first frame for the pipeline that fills glyphs, which
  any text needs. Nothing in Vela's view causes either wait.
- **What Vela cannot do about glass.** Opening opaque and turning transparent
  later is a visible jump, because the blurred desktop appears behind the
  interface. Starting the GPU before the settings and fonts load could save at
  most about 25 ms.
- **A test** (`the_first_frame_does_not_wait_for_the_gpu`) fails if something in
  the first view needs the GPU, such as `El::blur`, which would bring the wait
  back with glass off.

**A fix for glass belongs in Rune.** With no Vulkan driver, Rune already paints
a transparent window on the CPU, and Vela's glass window was visible at
40–70 ms. That path is used only after the GPU has failed. It would take:

1. `CpuFirst::opens_on_cpu` (`rune-host/src/window/cpu_first.rs`) returns false
   for every transparent window. On Wayland it would allow one when the CPU
   frames have alpha, starting with `GpuJob::Waiting` as opaque windows do
   (`open_on_cpu`, `window/linux/cpu_frame.rs`).
2. `host_supports_blur` (`platform/wayland/backdrop/policy.rs`) refuses blur
   while the CPU paints, and `wayland_backdrop_ready`
   (`window/host/stepping.rs`) does not bind the protocol. Both would allow it.
   Without this the glass has another tint: about (52, 51, 52) against
   (31, 27, 28) in the dark content area, which would show at the handover.
3. The handover of a transparent window needs the same pixel check.

We read the code and measured, but built none of this. We did not measure macOS
or Windows.

## Manual checklist for macOS and Windows

Nobody has run the Rune app on macOS or Windows yet. CI only builds it and runs
its headless tests there, so **every step below is a first run on that system**.
Steps marked **in GPUI** are features the GPUI app shipped on macOS, so a failure
is a regression. The MCP named pipe was never run natively on Windows in either
app.

Build and start with everything isolated. On macOS:

```sh
python3 scripts/rune-source.py
export CARGO_TARGET_DIR=/tmp/vela-target-check
cargo build --release --features dev -p vela-app
t=$(mktemp -d /tmp/vela-check.XXXXXX); mkdir "$t/config" "$t/home" "$t/staging"
VELA_CONFIG_DIR=$t/config VELA_MCP_HARNESS_HOME=$t/home VELA_MCP_SOCK=$t/mcp.sock \
  VELA_DEV_STAGING_ROOT=$t/staging VELA_DEV_UPDATE_URL=http://127.0.0.1:9 \
  VELA_DEV_LOG=1 "$CARGO_TARGET_DIR/release/vela" 2>&1 | tee "$t/log"
```

On Windows, in PowerShell with the MSVC toolchain, Git and Python 3:

```powershell
python scripts/rune-source.py
$env:CARGO_TARGET_DIR = "$env:TEMP\vela-target-check"
cargo build --release --features dev -p vela-app
$t = "$env:TEMP\vela-check"
New-Item -ItemType Directory -Force "$t\config", "$t\home", "$t\staging" | Out-Null
$env:VELA_CONFIG_DIR = "$t\config"; $env:VELA_MCP_HARNESS_HOME = "$t\home"
$env:VELA_MCP_SOCK = "\\.\pipe\vela-check"
$env:VELA_DEV_STAGING_ROOT = "$t\staging"; $env:VELA_DEV_UPDATE_URL = "http://127.0.0.1:9"
$env:VELA_DEV_LOG = "1"
& "$env:CARGO_TARGET_DIR\release\vela.exe" 2>&1 | Tee-Object "$t\log"
```

Use a test server with files you can lose. In order of risk:

1. **First launch.** The window appears within a couple of seconds and is not
   blank, black or blurred. The text is sharp, also on a second display with
   another scale. On macOS the traffic lights sit inside the 32 pt title bar,
   which drags the window and disappears in full screen. On Windows it draws
   through DirectX 12; try a machine without a real GPU (a VM or Remote
   Desktop) if you can.
2. **Connect** with a password and then with an agent key: the host-key prompt,
   the password prompt, a wrong password, and Cancel. On Windows `vela.exe` is
   its own askpass helper, and a console window must not flash.
3. **Terminal typing.** Letters, accents and dead keys, an IME, Option as Alt
   (macOS), AltGr (Windows), Ctrl+C, arrow keys in `vim`, the numeric keypad
   (known gap on macOS, see F6), copy, paste and select all, the font-size
   keys, new, close and switch tab, and resizing with `htop` open.
4. **Keyboard shortcuts and menus.** On macOS: ⌘Q asks nothing and closes
   everything, ⌘W closes only a terminal tab, ⌘H and ⌘M (they come from Rune's
   default menu), ⌘, and ⌘S. On Windows: Ctrl+Q and Alt+F4.
5. **Quit with a connection open**, by the window's close button and by
   shortcut. No `ssh` process of Vela stays behind, and a pending MCP approval
   ends as denied.
6. **Drag and drop.** macOS (**in GPUI**): a remote file to Finder (first drag
   prepares, second one drops), a local file to Finder, and a file from Finder
   onto a remote pane and onto a folder row. The originals must stay. On both:
   move within a pane and copy to the other. Windows has no drags to or from
   Explorer; check that trying does nothing.
7. **Clipboard.** Copy a remote file and paste it in Finder, the reverse, and
   Cut then Paste inside Vela (**in GPUI**, on macOS). Copy text from the
   terminal into another app.
8. **File listing and transfers.** A folder with thousands of entries, wheel and
   trackpad scrolling (the wheel step was only tuned on Linux), an upload, a
   download, a conflict and a cancel, then rename, New Folder and Delete (it goes
   to the Trash or the Recycle Bin). On Windows, check that remote paths keep `/`.
9. **Remote edit.** Double-click a text file, save it in the editor and see it
   upload.
10. **Sleep and wake, and changing display.** Sleep with a connection and a
    terminal open. After waking, the window redraws and a dead connection is
    reported. Move the window between displays, unplug one, switch light and dark
    while it runs, and on Windows lock the screen or update the graphics driver.
11. **MCP approval.** In Settings → MCP turn it on, allow it for the test server
    and use `vela mcp` from an agent or an MCP inspector with the same
    variables. A read passes. A write asks: the buttons stay dimmed for the first
    700 ms, and both Deny and Allow reach the agent. On Windows this is the first
    run of the named pipe.
12. **Settings.** Each page, a theme change, glass (what is behind the window is
    blurred, also under the title bar, while resizing and, on macOS, with
    another window in front, with the system's reduced transparency on and
    off), reduced motion, Statistics, and that they persist after a restart.
13. **Update.** On a copy of an installed release, not on your own: with a
    prerelease published, update from the GPUI version, which replaces
    `Vela.app` or `vela.exe` and restarts. Only Linux has run this.
14. **Workbench.** Its layout was only used on Linux:
    - Without saved servers the window offers the hosts of `~/.ssh/config`
      (`%USERPROFILE%\.ssh\config` on Windows). These steps set
      `VELA_CONFIG_DIR`, so point `VELA_DEV_SSH_CONFIG` at a test file. Connect
      and Add All work, and a host with a `ProxyJump` or its own key connects.
    - Go to opens with ⌘K on macOS, also from the terminal. On Windows it is
      Ctrl+K, and Ctrl+Shift+K in the terminal, where Ctrl+K reaches the shell.
    - Files, Terminal and Both with ⌘1 to ⌘3 or Ctrl+1 to Ctrl+3, and F6
      between the files and the terminal in Both. Drag the edge above the
      terminal with `htop` open: it redraws once, and the keys stay in it.
    - Type over a file list to filter it: accents by dead key, Option characters
      on macOS and AltGr ones on Windows. Escape clears the filter.
    - Drag servers in both row styles (Settings → Interface). On macOS the
      search and its button are below the traffic lights, and dragging a server
      does not move the window.
    - ⋯ and a right click on a server open the same menu, which also works with
      the arrows, Return and Escape.
    - Lose the network during an upload. Activity keeps it as failed, on every
      server's page, and Retry works after connecting again.

Remove the `vela-check` directory and the target directory afterwards.
