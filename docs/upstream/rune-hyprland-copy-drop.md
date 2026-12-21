# Rune: copy-only drops are refused on Hyprland

Draft issue for `anomalyco/rune`, with a patch in
[rune-hyprland-copy-drop.patch](rune-hyprland-copy-drop.patch). Neither has
been sent. Vela still uses the unpatched revision
(`9b6e86b718f157ed6804d9178cb83da6e552cedc`), so files dragged from Dolphin
onto a remote pane are refused on Hyprland until Rune or Hyprland changes.

To try the patch, apply it to a checkout of that revision and build with:

```sh
cargo build -p vela-rune --features dev --config \
  "patch.'https://github.com/anomalyco/rune'.rune.path='<rune>/crates/rune'"
```

Do that from a copy of this repository: it rewrites `Cargo.lock`. Vela needs
no change of its own.

Checked that way on Hyprland 0.57.2 with Dolphin 26.08.3: a file dropped on
the remote pane and on a folder row uploaded byte-identical, and the original
stayed. The repro below gets the drop with the patch and nothing without it.
The patch's test fails without the change and passes with it. Rune's other
Wayland drop tests ran in a small harness, because its full test crate needs
more memory than the machine had: 50 pass either way, and two that need the
whole `rune` crate fail there with and without the patch. Run the full suite
before sending this.

## Issue text

**Title:** Wayland: a drop target that asks for Copy only never gets the drop
on Hyprland

**Summary**

On Hyprland, a target that calls `tx.set_drop_operation(Some(Copy))` never
gets `on_drop_files` when the source also offers Move, as Dolphin does. The
hover works, but on release the drop is discarded.

**Environment**

Rune `9b6e86b7`, Hyprland 0.57.2, Dolphin 26.08.3, `wl_data_device` v3 or
later.

**Reproduction**

Run this, then drag a file from Dolphin onto the window.

```rust
use std::path::PathBuf;

use rune::{AppSpec, Cx, DragOperation, El, Tx, el, text};

#[derive(Default)]
struct App {
    dropped: Vec<PathBuf>,
}

fn view(s: &App, _: &mut Cx<App>) -> El {
    el().key("target")
        .w_full()
        .h_full()
        .center()
        .child(text(format!("dropped: {:?}", s.dropped)))
        .on_drop_hover(|_: &mut App, over, tx: &mut Tx| {
            if over {
                tx.set_drop_operation(Some(DragOperation::Copy));
            }
        })
        .on_drop_files(|s: &mut App, paths: &[PathBuf], tx: &mut Tx| {
            eprintln!("DROPPED {paths:?} {:?}", tx.drop_operation());
            s.dropped = paths.to_vec();
        })
}

fn main() {
    rune::App::new(AppSpec::without_init("drop-repro", (700., 600.), view))
        .with_state(App::default())
        .run();
}
```

Expected: `DROPPED [...] Some(Copy)`. Actual: nothing.

**Protocol trace** (`WAYLAND_DEBUG=1`, trimmed)

```text
wl_data_offer#81.source_actions(3)
wl_data_offer#81.action(2)                       # move, before enter
wl_data_device#45.enter(..., wl_data_offer#81)
 -> wl_data_offer#81.accept(..., "text/uri-list")
 -> wl_data_offer#81.set_actions(1, 1)           # copy only
                                                 # no action event follows
wl_data_device#45.drop()
wl_data_device#45.leave()                        # no finish(): refused
```

**Cause**

- `CWLDataOfferResource` in Hyprland's `src/protocols/core/DataDevice.cpp`
  does not handle `set_actions`. `sendData()` sends one fixed `action` before
  `enter`: `move` whenever the source offers it, otherwise `copy`. The
  protocol asks the compositor to answer `set_actions` with a new `action`, so
  this is a Hyprland defect.
- `can_deliver_drop` (`drop/types.rs`) requires the last `action` to be one of
  those we sent. The only one received is the `move` that predates our
  request, so a copy-only target can never match.

By that check a target that also asks for Move would get the drop, as a Move.
That is not an option for an app that must not claim the originals.

GPUI accepts the same drag. It sends `set_actions(copy, copy)`, never reads
`action`, and calls `finish()` on drop.

**Proposal**

Treat an `action` received before our first `set_actions` as no answer to it.
If none arrives by the time of the drop, we asked for `copy` alone and the
source offers `copy`, deliver the drop as Copy. The patch:

- never resolves to Move, and does nothing when the source does not offer
  Copy;
- changes nothing on compositors that answer `set_actions`: any later
  `action`, including a repeated `move`, is still decisive;
- adds one test for the three cases.

**Risk to weigh**

`finish()` completes the drag for the source. Hyprland 0.57.2 never sends
`wl_data_source.action`, so the source is not told the drag was a move, and
Dolphin keeps its files. A source that assumed Move without that event would
be wrong by the protocol.

Fixing `set_actions` in Hyprland would remove the need for this.
