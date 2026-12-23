# Workbench: shared brief

Temporary file. It is deleted from the branch before the pull request.

We are building the **Workbench** redesign the user chose. The design is on `origin/spike/ui-revamp` in `docs/mockups/revamp/`: `PROPUESTAS.md` (section 1, Workbench), `LOG.md`, `workbench.html` and `img/workbench/*.png`. Read it with `git show origin/spike/ui-revamp:<path>`; copy the HTML and images to your own temporary directory to look at them. The mockup decides layout and flow; the running app decides sizes, fonts, tokens and components. Ignore Two sides.

## User decisions that override the mockup

1. **Server rows are configurable.** Setting "Server list": **Detailed** (default; today's two lines: icon and name, then status dot and `user@host`) or **Compact** (the mockup's one line).
2. **The MCP mode in the header is configurable.** Setting "MCP access in the header": **Always**, **Only When Active** (default) or **Never**.
   - Always: shown even when MCP is turned off in Settings, as "MCP: Off".
   - Only When Active: shown only when this server really has a usable profile (`McpHeaderStatus::Profile`).
   - Never: not shown. This never hides the Agents button, pending approvals or activity.
3. Everything in ground rules a to i of `docs/RUNE_MIGRATION.md` still holds unless the Workbench design explicitly changes it (filled pill buttons without coloured borders, one-colour file icons, right click doesn't select a server, lively reorder spring, no "Vela" title in the sidebar, the title bar's "Vela" stays, glass optional).

## Fixed

- MCP approvals keep their texts, order, focus and 700 ms guard. Destructive actions keep their confirmations. Drag and drop between apps offers Copy only.
- No existing feature disappears. About 70 MB idle, first launch under 0.1 s, nothing animates while idle, Reduce Motion respected. No new Rune patch and no new dependency without asking.
- Six built-in themes and user themes: tokens only, no hard-coded colours. UI text in English, in the app's tone. Linux, macOS and Windows.
- Old `settings.toml` and `servers.toml` files keep loading.

## Several agents, one checkout

Up to four agents work at the same time in `/home/alejandro/projects/vSCP`, all on branch `feat/workbench`. The repo forbids worktrees, and extra clones are not wanted either.

- Start: `flock /var/tmp/vela-workbench.git.lock sh -c 'git fetch && { [ "$(git branch --show-current)" = feat/workbench ] || git switch feat/workbench; }'`. If someone else's uncommitted changes from before this task block the switch, stop and report.
- **Never** run `git stash`, `reset`, `checkout`/`switch` (after the start), `restore`, `clean`, `rebase`, `commit --amend`, `add -A`, `add .` or `commit -a`. They destroy or capture other agents' work. To undo something, edit your own file.
- Each agent owns files, listed in its task. Edit only those. Elsewhere you may make **hook edits**: a few lines (a `mod` line, a call, a field, a match arm, a key binding), re-reading the file right before each one, and touching nothing around them. If you need more in a file you don't own, write it as a function in your own file.
- Uncommitted changes in files you don't own belong to another agent. Leave them, and don't "fix" or format them.
- Make multi-file changes quickly, so that the shared tree compiles most of the time. If a build fails only in files you don't own, wait a couple of minutes and try again, or keep working on something else. Don't repair it.
- Commit often, in small commits with your own paths only: `flock /var/tmp/vela-workbench.git.lock git commit -m "…" -- <paths>` (first `git add -- <new files>` under the same lock). Commit a hook edit straight away. If a hook file also holds someone else's uncommitted lines, committing it would take them too: check `git diff -- <file>` first and wait until they have committed. Follow the repo's commit style.
- Push with `flock /var/tmp/vela-workbench.git.lock git push origin feat/workbench` (plain, never forced). No pull request, no merge.
- **One Cargo command at a time on the machine**, always through the lock, with this shared target directory:
  `flock /var/tmp/vela-workbench.build.lock env CARGO_TARGET_DIR=/var/tmp/vela-target-rune-spike cargo …`
  Prefer `cargo check -p vela-app` and filtered tests while iterating. Run `python3 scripts/rune-source.py` under the same lock if the build asks for it. Never delete the target directory.
- Format only your own files with `rustfmt` (not `cargo fmt --all`, which rewrites everyone's; `--check` is fine).
- To run the app, first copy the built binary into your own temporary directory, since the next build replaces it. Take captures through `flock /var/tmp/vela-workbench.screen.lock`, and find your window by the PID you started, not by class: other agents and the user may have Vela open.
- Shared documents (`AGENTS.md`, `docs/*`, `README.md`): edit only your part, in one go, and commit at once. Don't touch `.agent/CONTINUITY.md`.
- Do the work yourself, without subagents.

## Running the app

It is the user's laptop. Always isolate: temporary `VELA_CONFIG_DIR`, `VELA_MCP_HARNESS_HOME`, `VELA_MCP_SOCK` in a private 0700 directory, `VELA_DEV_EDITOR=none`, tests with `SSH_AUTH_SOCK` unset, and `scripts/dev-sshd.sh` as the server. Never use the user's real servers, keys, agent, `~/.ssh` or Vela configuration. Use a silent Hyprland workspace as `AGENTS.md` says, don't capture other windows, return to the user's workspace, and stop only processes you started. Install nothing on the system.

## Quality

- Read `AGENTS.md`, `.agent/skills/heyrico-ui/SKILL.md` and the code around what you change. Follow its style; make the smallest change that does the job well.
- Look at your own captures: light and dark, 1100 and 736 px, plus 640 where space is tight; long names; glass on; Reduce Motion. Compare with the mockup and fix what looks off.
- Tests for behaviour that can break (headless Rune tests, `settle(...)`, never fixed frame counts). Few and meaningful; the user recently had redundant tests removed.
- Add `VELA_DEV_*` hooks where a state can't be reached otherwise, and document them in `AGENTS.md`.
- Before finishing: `rustfmt` on your files, clippy `--workspace --all-targets -- -D warnings` with and without `--features dev` for your crates, your crates' tests, and everything pushed. CI runs on each push; look at what fails because of you if you can see it (`gh` is not installed there).
- If you hit a usage limit or a blocker, commit and push what compiles and say exactly what is missing.

Final report, short: commits, what changed for the user, differences from the mockup and why, checks run and their result, what is not verified, and what the next agents need to know (functions to call, state added).
