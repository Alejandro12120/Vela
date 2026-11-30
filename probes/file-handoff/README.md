# File handoff probe

This probe tests whether the OS file manager accepts a local file already downloaded to a cache. It uses GTK 4 on Linux and AppKit on macOS. SFTP transport and the main UI are validated separately.

## Run in a graphical session

Linux needs a C compiler, `pkg-config`, and GTK 4 with its headers. macOS needs `swiftc` with the macOS SDK.

```bash
bash probes/file-handoff/run.sh
```

1. Focus the window and press **Copy file**, **Ctrl+C** on Linux, or **Cmd+C** on macOS.
2. Paste into an empty folder in Dolphin or Finder. Check that `Prueba vSCP #1.txt` appears and contains `Prueba de transferencia de archivos vSCP`.
3. Drag the text from the window into another empty folder. Check the copied file name and contents.
4. Keep the probe open until you finish. Closing it deletes the binary and the sample file.

You can pass an existing file as an argument. The script removes only its own temporary directory. In a HyDE session, set `GDK_BACKEND=wayland` to test Wayland and `GDK_BACKEND=x11` to test X11 or XWayland if available. Record the backend and the result of each gesture.

## Verify the Linux build in Docker

From the repository root, with Docker and package registry access:

```bash
docker run --rm --memory=512m --cpus=1 \
  --mount "type=bind,src=$PWD/probes/file-handoff,dst=/src,readonly" \
  -e DEBIAN_FRONTEND=noninteractive python:3.12-slim sh -ec '
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends gcc libc6-dev pkg-config libgtk-4-dev
    cc -std=c17 -Wall -Wextra -Werror -O2 $(pkg-config --cflags gtk4) \
      /src/linux.c -o /tmp/file-handoff $(pkg-config --libs gtk4)
    /tmp/file-handoff && exit 1
    test "$?" -eq 2
  '
```

The container removes the packages and binary on exit. This check covers compilation and argument handling.
