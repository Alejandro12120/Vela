# Path autocomplete captures

Captured 2026-11-30 on Arch Linux / Hyprland using an isolated loopback SSH fixture and the release build with `--features dev`. The floating window is 736 × 700 logical pixels (920 × 875 output pixels at 1.25 scale), with the sidebar hidden.

- `light.png`: remote directory suggestions with no initial highlight.
- `wide-light.png`: unhighlighted suggestions at 1100 × 700 logical pixels.
- `dark.png`: the same suggestions after Down highlights the first row.

The local and remote panes share the completion UI and listing flow. Local keyboard regression tests cover accepting with Tab, highlighted Enter navigation, common-prefix completion, Escape and blur cleanup. Native `[keys]` traces confirm Down, Tab and Enter resolve under `PathBar > TextInput`.

Physical mouse interaction, IME input, macOS and Windows desktop behavior remain unverified.
