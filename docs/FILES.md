# Files view layout and sorting

Drag the divider between file panes to resize them. Double-click it to restore an equal split. Each pane keeps at least 200 logical pixels when the window has room; smaller workspaces divide evenly. The saved ratio is retained when the window temporarily narrows.

Click Name, Size, Modified or Permissions to sort a pane. Clicking its active header reverses the order; the chevron shows the direction. Directories, including resolved directory symlinks, always precede files. Metadata ties use natural, case-insensitive names, then exact filesystem names. Missing metadata precedes known values in ascending order and follows them in descending order. Permissions compare permission/special bits, excluding the file-type bits.

Drag the left edge of a metadata header to resize its column: dragging left widens it, and dragging right narrows it. Double-click that handle to reset the column. Name fills the remaining space. Permissions, Modified and Size hide in that order as space runs out, preserving their saved widths. Name reserves 120 pixels of filename space plus its icon/indent area. Deeply nested names still truncate normally.

`settings.toml` stores these preferences under `[files]` (`split_ratio`, default `0.5`), `[files.left]` and `[files.right]`. Each pane has a `sort` table (`column`, default `"name"`; `descending`, default `false`) and a `widths` table (`size = 65`, `modified = 122`, `permissions = 79`). Widths use logical pixels. Allowed ranges are 48–240, 80–300 and 72–240 respectively; the saved split ratio is limited to 0.15–0.85. Non-finite values fall back to defaults. Existing settings without these tables retain defaults.

Preferences belong to the left/right positions across server views. Changes save after a header click, handle double-click or pointer release. Sorting cached roots and subdirectories does not contact the server. Incoming listings use the current sort, including when a request completes after a header click. Sort comparisons use raw metadata and prepared name keys, with in-place unstable sorting and deterministic name ties.
