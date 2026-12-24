# Vela CI and releases

## 1. Continuous integration (`.github/workflows/ci.yml`)

CI runs on every push to any branch and on every pull request:

- **Format** (`ubuntu-latest`): `cargo fmt --all --check`.
- **Build and Test** (`ubuntu-latest`, `macos-15`, and `windows-latest`):
  - `python3 scripts/rune-source.py` prepares the pinned Rune commit with Vela's patches (see [Bumping Rune](RUNE_MIGRATION.md#bumping-rune)). The release workflow runs it too.
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo clippy --workspace --all-targets --features dev --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `sh scripts/test-installer.sh` on Linux and macOS, and `pwsh -NoProfile -File scripts/test-installer.ps1` on Windows.
- **Release cache** (`main` only, the same three systems): compiles the release build when its Cargo cache is missing or out of date, so that a release from any branch starts with Rune and the other dependencies compiled.

Only `main` saves Cargo caches. Every branch can read the caches of `main`. If each branch saved its own, together they would exceed GitHub's 10 GB limit and evict each other. A branch that changes dependencies, the toolchain or the Rune pin compiles what changed on each run until it is merged.

## 2. Signing key (Ed25519)

`scripts/sign-release.py` signs releases with an Ed25519 key through OpenSSL. That signature verifies both manual downloads and in-app updates.

### Generate the key pair (once, locally)

```sh
openssl genpkey -algorithm ED25519 -out vela-release-private.pem
openssl pkey -in vela-release-private.pem -pubout -out vela-release-public.pem
```

Store `vela-release-private.pem` in a password manager such as Bitwarden and never commit it to the repository. Keep `vela-release-public.pem` as well. The updater embeds the public key as `DEFAULT_PUBKEY` in `crates/vela-core/src/updater.rs`, which must match `packaging/vela-release.pub`.

### GitHub secret

In the repository, open **Settings > Secrets and variables > Actions > New repository secret**:

- **Name:** `VELA_SIGNING_KEY`
- **Value:** the unencrypted Ed25519 private key in PEM PKCS#8 format (`-----BEGIN PRIVATE KEY-----`) or OpenSSH format (`-----BEGIN OPENSSH PRIVATE KEY-----`). Base64-encoded input also works.

## 3. Publish a release (`.github/workflows/release.yml`)

Open **Actions > Release > Run workflow** and pick the branch to publish.

- **`prerelease`** is the default mode. Enter a full version such as `0.2.0-rc.3` or a base version such as `0.2.0` to use the next available `rc.N`. Leave the field empty to use the Cargo base version and bump the patch number if the stable tag already exists. The workflow applies the version while building the artifacts. The tag points to the selected commit, and the branch keeps its existing history.
- **`release`** publishes a stable version. Enter `X.Y.Z` or leave the field empty to use the Cargo base version. The tag must be unused. If the version changes, the workflow updates both manifests and `Cargo.lock`, pushes the commit to the selected branch, and creates the release from that commit. The Actions bot needs push permission on that branch.
- **`draft`** is off by default. Turn it on to review the release before the installer or updater sees it.

The workspace tests and the release build run side by side on each system. The workflow signs and publishes only if all of them pass.

### Publish with a tag

1. Update the version in `crates/vela-app/Cargo.toml` and `crates/vela-core/Cargo.toml` so both match, and update `Cargo.lock` if needed.
2. Commit the change and push the `v<version>` tag:
   ```sh
   git tag v0.1.0
   git push origin main v0.1.0
   ```
   If the version has a suffix such as `v0.1.0-rc.1`, the workflow marks the release as a prerelease.

### Generated artifacts

- `Vela-<version>-macos-aarch64.tar.gz` (`Vela.app` with `Info.plist`, `Vela.icns` icon, `LICENSE` and `licenses/` in `Contents/Resources`, and ad-hoc signature), plus `.sig` and `.sshsig`.
- `vela-<version>-linux-x86_64.tar.gz` (`vela`, `LICENSE`, `licenses/`, `vela.desktop` with `Icon=vela`, and `hicolor` SVG and PNG icons), plus `.sig` and `.sshsig`.
- `vela-<version>-windows-x86_64.zip` (`vela-<version>-windows-x86_64/` containing `vela.exe`, `LICENSE` and `licenses/`), plus `.sig` and `.sshsig`. The `prepare` job generates `vela.ico` (16 to 256 px) from `packaging/icons/vela.svg`, and `crates/vela-app/build.rs` embeds both the icon (via `VELA_WINDOWS_ICON`) and the version into `vela.exe`.
- `SHA256SUMS.txt`, `SHA256SUMS.txt.sig`, and `SHA256SUMS.txt.sshsig`.
- `manifest.json`, `manifest.json.sig`, and `manifest.json.sshsig` (schema `1` for `install.sh`, `install.ps1`, and Vela, served at `.../releases/latest/download/manifest.json`).

`licenses/` holds the licenses of the fonts and icons built into the binary: Inter and Lucide in every package, and IBM Plex on Linux.

`scripts/sign-release.py --notes-file <file.md>` embeds Markdown release notes in the optional `notes` field of the signed manifest. The standard workflow generates notes on GitHub. If the manifest omits notes, the stable channel fetches the release body by tag with a three-second timeout. With **Include Prereleases** enabled, Vela reads notes from the GitHub releases list. Mirror repositories configured with a custom URL read notes from the manifest.

Both `.sig` (raw 64-byte Ed25519) and `.sshsig` (OpenSSH SSHSIG, namespace `vela-release`) come from `VELA_SIGNING_KEY`. The public keys live in [packaging/vela-release.pub](../packaging/vela-release.pub) and [packaging/vela-release-public.pem](../packaging/vela-release-public.pem).

The stable channel installs stable versions. When you turn off **Include Prereleases**, Vela can downgrade from a prerelease to an earlier stable release in the same major version, down to `0.1.4`. Versions up to `0.2.3` can't read a `servers.toml` with servers added from `~/.ssh/config` (`kind = "ssh_config"`). They show an error and leave the file alone. Delete those servers before you downgrade.

Vela extracts the signed archive with limits of 4096 entries and 512 MiB of unpacked data. On Windows, Vela validates `.zip` entries before extracting with system `tar.exe`, and replaces the running `vela.exe` by renaming it to `vela.exe.old`, which the next launch deletes. Archives contain only regular files and directories with relative paths, and extraction strips special permission bits. GitHub artifact URLs use two path segments, the tag and the file name. When you pass a version to the installer, the tag in the signed manifest must match it.

### Verify a download manually

With OpenSSH on macOS, Linux, and Windows (the same method `install.sh` and `install.ps1` use):

```sh
printf 'vela@release %s\n' "$(cat packaging/vela-release.pub)" > allowed_signers
ssh-keygen -Y verify -f allowed_signers -I vela@release -n vela-release \
  -s manifest.json.sshsig < manifest.json
```

With OpenSSL 3 or newer on Linux:

```sh
openssl pkeyutl -verify -pubin -inkey packaging/vela-release-public.pem \
  -rawin -in manifest.json -sigfile manifest.json.sig
```

Vela checks for updates once at launch after loading the selected release channel. It does not report a failed check. An available release appears in the sidebar. Update previews skip the launch check.
