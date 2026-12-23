# Log

How the proposals in [PROPUESTAS.md](PROPUESTAS.md) were reached.

## Rubric

Written before any mockup was scored and not changed since. Each criterion goes from 1 to 5, where 3 is the current app's level unless measuring it said otherwise. The total is the weighted average.

| | Criterion | Weight |
|---|---|---|
| a | Steps and time for the nine tasks | 3 |
| b | Hierarchy and legibility | 2 |
| c | Learnability for someone used to Finder or Dolphin and a terminal | 2 |
| d | Density, 736 px, long names, 30+ servers | 2 |
| e | Keyboard and accessibility, contrast included | 2 |
| f | Identity: recognisably Vela | 1 |
| g | Feasibility in Rune; memory, startup and idle CPU | 2 |

Tasks: T1 connect to `logs` among 36 servers. T2 find `nginx.conf`. T3 copy local to web-1. T4 copy web-1 to web-2. T5 edit a file and confirm the upload. T6 open a terminal in a folder while seeing the files. T7 notice a failed upload from another server and retry it. T8 go to web-2 and back. T9 first run with the host already in `~/.ssh/config`.

## Directions

- **Current app**: the control.
- **A Workbench**: a server is one bench; its files and its shell are on screen together.
- **B Sessions**: what is open lives in tabs; the server list is a page you visit.
- **C Two sides**: each side shows any place: this computer, a server's files or its shell.
- **D Console**: say where to go in one bar, watch everything happen in one column.

## Scores

The scores are one designer's judgement. Only the step counts behind (a) and the contrast check behind (e) are measured.

| | a steps ×3 | b hierarchy ×2 | c learnability ×2 | d density ×2 | e keyboard ×2 | f identity ×1 | g feasibility ×2 | total |
|---|---|---|---|---|---|---|---|---|
| Current app | 2.5 | 3 | 4 | 2.5 | 2 | 4 | 5 | 3.18 |
| A Workbench v0 | 3.5 | 3 | 4.5 | 3 | 2.5 | 4 | 4 | 3.46 |
| B Sessions v0 | 3 | 3 | 3.5 | 3.5 | 3 | 3 | 3.5 | 3.21 |
| C Two sides v0 | 3 | 2.5 | 2.5 | 3 | 3.5 | 3 | 3 | 2.93 |
| D Console v0 | 3.5 | 2.5 | 3 | 2.5 | 4 | 3 | 3 | 3.11 |
| A after 5 rounds | 4 | 3.5 | 4.5 | 3.5 | 2.5 | 4 | 4 | 3.71 |
| B after 5 rounds | 3.5 | 3.5 | 3.5 | 4 | 3 | 3 | 3.5 | 3.46 |
| C after 5 rounds | 4 | 3.5 | 3 | 4 | 3.5 | 3.5 | 3 | 3.54 |
| D after 5 rounds | 4 | 3 | 3 | 3.5 | 4 | 3 | 3 | 3.43 |
| **A Workbench, final** | 4.5 | 4 | 4.5 | 4 | 4 | 4 | 4 | **4.18** |
| **C Two sides, final** | 4.5 | 3.5 | 3 | 4 | 4 | 3.5 | 2.5 | **3.64** |

## Iterations

One change at a time per direction, captured before and after and compared side by side. A change stayed only if the result was better and no other criterion clearly worse. 31 kept, 16 reverted. A and C ended with three reverted attempts in a row, and then each was offered the other's best idea (X1 and X2).

| | Change | Result | Why (criteria) |
|---|---|---|---|
| A1 | terminal tabs named by folder or command, not user@host | kept | three tabs read "deploy@web-1: /srv…"; now shop, tail -f error.log, config (b) |
| B1 | view switch into the tab row, session row removed | reverted | +40 px of files, but the switch sits beside window-wide buttons and the address and key-exchange lock lose their place (b, c) |
| C1 | each side keeps its places as tabs | kept | open servers were invisible behind a chip; web-2 is now one click (a, c) |
| D1 | activity column hides while nothing happens | kept | 276 px back; names stop truncating at 1100 (d) |
| A2 | dock under the remote pane only | reverted | says whose shell it is, but 434 px is 54 columns and `ls -l` wraps on every line (b, d) |
| B2 | the place of each pane moves from the footer to the path row | kept | the source selector was the furthest thing from the path it decides (b, c) |
| C2 | centre gutter replaced by "Copy to This computer F5" under the selection | kept | 38 px back; the button names its destination and appears only with a selection (a, b, d) |
| D2 | names under the rail icons, 48 → 72 px | kept | web-1 and web-2 were the same globe (c); costs 24 px |
| A3 | no Files/Both/Terminal switch: the dock strip opens, closes and fills | reverted | cleaner header, but filling the window with the terminal hides behind a 14 px icon and the switch is what people know (c) |
| B3 | a tab shows progress, failure or unuploaded changes of its server | kept | a transfer on web-1 stays visible from web-2 (a, b) |
| C3 | shell and files stack when a side has under 80 columns | kept | at 736 px the shell went from 45 to 90 columns and the list got its metadata back (d) |
| D3 | the Activity button counts what waits | kept | at 736 px a failure was one red dot in the rail (a, e) |
| A4 | the dock strip stays when the panel is closed, switch untouched | kept | shells and activity stay one click away in Files (a); 30 px |
| B4 | Files / Both / Terminal in a session | kept | same friction as today without it: a shell hid the files (a) |
| C4 | a shell is a tab of its side; no nested strip, no per-side switch | kept | two levels of tabs became one, and shells mix with places in any order (b, d) |
| D4 | route of a transfer on its own line in the column | kept | "This compute…" hid the destination (b) |
| A5 | the dock strip's free middle shows the running or failed transfer with Retry | kept | a failure on web-1 is read and retried from web-2 without opening anything (a: 5+ steps to 1) |
| B5 | "+" opens a list over the session instead of the start page | reverted | 14 of 36 servers in view instead of 31, same number of steps, covers the session (a, d) |
| C5 | the server's name in each shell tab | kept | two shells in "shop" could not be told apart (b); long commands truncate sooner |
| D5 | breadcrumb row instead of the path toolbar | reverted | 11 px gained, but back, refresh, copy and the editable path were lost (a, c) |
| — | B Sessions and D Console dropped B 3.46 and D 3.43 against A 3.71 and C 3.54. B kept turning into A with tabs, and opening a server means leaving the session; D depends on a bar people must learn, and its rail hides servers that are not open or pinned. Saved for later: B's place chip and start page, D's go-to bar | | |
| A6 | the server's name in the header opens D's go-to bar (Ctrl+K) | kept | at 736 px there was no server to see or switch to; T1 by keyboard goes from impossible to 3 (a, d, e) |
| C6 | "+" opens a page inside its side (from B) instead of a popover | kept | 22 of 36 servers in view instead of 11 at 1100 px, same steps, covers nothing; equal at 736 (a, d) |
| A7 | place chip in the path row (B2); any open server can take either pane | kept | server to server copy stays at 4 steps, but the choice sits beside the path it decides instead of in the footer (b, c); the path field loses 60 px at 736 |
| C7 | the shell opens under the files of its side instead of taking the other side | reverted | keeps This computer in view, but gives shells two homes, is still 54 columns wide and leaves 12 rows of files (c, d) |
| A8 | "Copy to web-2 F5" under the selection (C2) instead of a bare arrow in the toolbar | kept | names the destination, shows the key and gives the path field back what A7 took; footer 25 to 30 px (a, b, d, e) |
| C8 | one ⋯ menu per side with everything a server can do | kept | Disconnect, Open in Kitty, MCP Access and Edit had no place; same list on right-click (c) |
| A9 | Disconnect moves into the ⋯ menu; key-exchange lock next to the address | kept | it no longer sits beside the view switch, and the lock, Open in Kitty, MCP Access, Edit get a place at every width (b, d); Disconnect costs one more click, or right-click as today |
| C9 | a side can fill the window | kept | a shell goes from 54 to 110 columns in one click (d); one more icon per side |
| A10 | a new connection opens in Files; the shell starts when asked, and the choice is remembered per server | kept | 22 rows of files instead of 14, and no SSH channel, PTY or memory for a shell nobody asked for (d, g) |
| C10 | the activity strip disappears when idle; Settings moves to the tab row | reverted | 36 px gained, but at 736 px the tabs became "w… w…", and content jumps when a transfer starts (b, d) |
| A11 | no "Open" group: rows keep the user's order | reverted | nothing moves on connecting, but with 36 servers an open one can be 20 rows out of sight (a, d) |
| A12 | no hollow ring on servers that are not open | kept | 34 rings said what the "Open" group already says; long names gain 16 px (b, d). Errors and connecting keep their dot |
| C11 | "Fill the Window" moves from a button to double click on the tab and the ⋯ menu | kept | with three tabs the names truncated to "web-1 s…"; double click is what editors do (b, d); less discoverable, so the menu lists it with its key |
| A13 | first run lists the hosts of ~/.ssh/config with Connect and Add All | kept | T9 goes from about 7 steps to 1 for anyone who already uses ssh (a, c) |
| C12 | same first run, in the right side, with This computer already on the left | kept | same reason, and the empty window already shows what the app is (a, c) |
| A14 | an unconnected server keeps Local on the left and its page on the right (from C) | kept | connecting, failing and disconnecting stop replacing the whole window; local work goes on meanwhile (a, b) |
| A15 | an unconnected server keeps the path row of its pane, without a second title | kept | the server was named three times in 300 px; the pane no longer jumps when it connects (b) |
| C13 | counts and Copy move into the activity strip, no pane footers | reverted | two rows of files gained, but the count of the other side is lost and Copy leaves the selection it acts on and lands beside Retry (b, c) |
| A16 | no session header: lock, switch and menu in the remote pane's path row | reverted | two rows of files gained, but the path field drops to 45 px at 1100 and disappears at 736 (b, d) |
| A17 | activity as a column on the right (from D) instead of a dock tab | reverted | shows shell and transfers at once, but dates leave both lists, `ls -l` wraps and the path truncates (d) |
| C14 | shell tabs read "shop web-1" instead of "web-1 shop" | reverted | more of the command fits, but what truncates now is the server, the thing C5 was added for (b) |
| C15 | the server's own icon in its shell tabs | reverted | web-1 and web-2 share the globe, and the terminal icon was the only sign of a shell (b) |
| — | C stops: 3 attempts in a row without improvement (C13, C14, C15) | | |
| A18 | two-line server rows with the address while there are fewer than 9 servers | reverted | `deploy@web-1.exa…` truncates where it matters, the header already shows it, and the 9th server would change every row (b, d) |
| — | A stops: 3 attempts in a row without improvement (A16, A17, A18) | | |
| X1 | crossover: A's dock shows the shells of every open server, as C's tabs do | reverted | the server's name returns to every tab, and a tab of web-2 under web-1's files is exactly the confusion A avoids (b, c) |
| X2 | crossover: A's server list as a sidebar in C | reverted | more learnable, but tabs became "w…" at 736 px, the shell fell to 44 columns, and every open server was listed twice (b, d) |
| X3 | crossover: D's go-to bar (Ctrl+K) in C as well | kept | reaches servers, listed files and actions from the keyboard; the "+" page stays for browsing (a, e) |
| X4 | crossover: B's tab states (percentage, failure, unuploaded changes) in C | kept | with web-2 in front, web-1's transfer shows on its own tab (a, b) |

After the iterations, both finalists were completed with every feature of the current app (forward, hidden files, agents, updates) and a few defects found by the checks below were fixed: a double click lost when the first click redrew the list, secondary text on selected rows below 4.5:1 in five of the twelve theme variants, view buttons without a name at narrow widths, and A's bottom strip pushed out of a 640×420 window.

## Checks on the final mockups

- **Tasks**: the nine tasks played with real mouse and key events in headless Chromium, at 1100 and 736 px, in both finalists: 36 of 36 pass. Steps: T1 3, T2 3, T3 2, T4 4, T5 1, T6 2, T7 1, T8 2, T9 1, the same in both.
- **Contrast, names and overflow**: 20 screens, six themes in light and dark at 1100 px, and the Vela theme at 736 px: 560 pages without text under 4.5:1, unnamed buttons or controls off the window. The same at 640×420 and 820×420, Vela theme: 160 pages, no findings. Disabled controls are excluded.
- **Baseline**: the app built from `main` with the `dev` feature, run in a nested compositor against a loopback SSH fixture with invented servers.

## Not checked

Memory, startup, idle CPU, frosted glass, file drags with other apps, screen readers, and anything on macOS or Windows. No one other than the author has used the mockups.
